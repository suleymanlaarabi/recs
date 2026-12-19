//! Split a preprocessed translation unit into units that GCC compiles in
//! parallel.
//!
//! Each unit holds its share of the large functions and only the
//! declarations, small functions and constants that this share reaches.
//! Small functions that are only called, and constants that are only read
//! by value, are copied into every unit that uses them, so GCC inlines and
//! folds them as before. Everything whose identity can be observed has one
//! definition: mutable state, functions whose address is taken, functions
//! with mutable static locals, and constants whose address escapes. Those
//! definitions become hidden globals and the other units declare them.
//! A smaller unit also keeps more of GCC's per-unit inlining budget.
use std::collections::HashMap;

/// Functions larger than this have one definition, in one unit.
const SMALL_FUNCTION: usize = 1536;
/// A unit holds at least this much of the large functions.
const UNIT_WORK: usize = 24 * 1024;
const HIDDEN: &str = "__attribute__((visibility(\"hidden\"))) ";

/// How many units a source should be compiled as. Small programs stay whole.
pub(super) fn count(source: &str, parallelism: usize) -> usize {
    (source.len() / (4 * UNIT_WORK)).clamp(1, parallelism)
}

/// Split a unit preprocessed with `gcc -E -P` into at most `units` units.
pub(super) fn split(source: &str, units: usize) -> Vec<String> {
    let items = items(source);
    let (parsed, symbols) = parse_all(&items, units);
    let escapes = escapes(&items, &parsed, &symbols, units);
    let mut plans: Vec<Plan> = parsed
        .iter()
        .map(|item| plan(item, &escapes))
        .collect();
    // Declarations of a function with one definition lose internal linkage.
    let mut owned_symbols = vec![false; symbols.len()];
    for (i, item) in parsed.iter().enumerate() {
        if matches!(plans[i], Plan::Owned { .. }) {
            for &symbol in &item.defines {
                owned_symbols[symbol as usize] = true;
            }
        }
    }
    for (i, item) in parsed.iter().enumerate() {
        if matches!(plans[i], Plan::Declaration)
            && item.defines.iter().any(|&s| owned_symbols[s as usize])
        {
            plans[i] = Plan::Linked;
        }
    }

    // Items that define each symbol.
    let mut definers: Vec<Vec<usize>> = vec![Vec::new(); symbols.len()];
    for (i, item) in parsed.iter().enumerate() {
        for &symbol in &item.defines {
            definers[symbol as usize].push(i);
        }
    }

    // A single definition costs its own code and the copied functions it
    // reaches. Bin-pack the definitions, heaviest first.
    let mut owned: Vec<(usize, usize)> = (0..plans.len())
        .filter_map(|i| match plans[i] {
            Plan::Owned { .. } => Some((i, weight(i, &items, &parsed, &plans, &definers))),
            // Data parses faster than code compiles.
            Plan::Single { .. } => Some((i, items[i].len() / 4)),
            _ => None,
        })
        .collect();
    owned.sort_by_key(|&(_, weight)| std::cmp::Reverse(weight));
    let total: usize = owned.iter().map(|&(_, weight)| weight).sum();
    let units = units.min(total / UNIT_WORK + 1).max(1);
    let mut load = vec![0usize; units];
    // Repeated tentative definitions of a variable stay in one unit.
    let mut placed: HashMap<u32, usize> = HashMap::new();
    for &(i, weight) in &owned {
        let unit = parsed[i]
            .defines
            .iter()
            .find_map(|symbol| placed.get(symbol).copied())
            .unwrap_or_else(|| (0..units).min_by_key(|&u| load[u]).unwrap());
        for &symbol in &parsed[i].defines {
            placed.insert(symbol, unit);
        }
        load[unit] += weight;
        if let Plan::Owned { unit: slot } | Plan::Single { unit: slot } = &mut plans[i] {
            *slot = unit;
        }
    }
    let (items, parsed, plans, definers) = (&items, &parsed, &plans, &definers);
    let symbols = symbols.len();
    std::thread::scope(|scope| {
        let units: Vec<_> = (0..units)
            .map(|unit| scope.spawn(move || emit(unit, items, parsed, plans, definers, symbols)))
            .collect();
        units.into_iter().map(|unit| unit.join().unwrap()).collect()
    })
}

/// Parse the items on `threads` threads, each with its own symbols, then
/// number the symbols of all threads in one table.
fn parse_all<'a>(items: &[&'a str], threads: usize) -> (Vec<Parsed>, Symbols<'a>) {
    let chunk = items.len().div_ceil(threads).max(1);
    let parts: Vec<(Symbols<'a>, Vec<Parsed>)> = std::thread::scope(|scope| {
        let parts: Vec<_> = items
            .chunks(chunk)
            .map(|chunk| {
                scope.spawn(move || {
                    let mut symbols = Symbols::default();
                    let parsed = chunk.iter().map(|item| parse(item, &mut symbols)).collect();
                    (symbols, parsed)
                })
            })
            .collect();
        parts.into_iter().map(|part| part.join().unwrap()).collect()
    });
    let mut symbols = Symbols::default();
    let mut parsed = Vec::with_capacity(items.len());
    for (local, mut part) in parts {
        let ids: Vec<u32> = local
            .names
            .iter()
            .zip(&local.watched)
            .map(|(&name, &watched)| {
                let id = symbols.id(name);
                symbols.watched[id as usize] |= watched;
                id
            })
            .collect();
        for item in &mut part {
            for list in [&mut item.defines, &mut item.uses, &mut item.head_uses] {
                for id in list.iter_mut() {
                    *id = ids[*id as usize];
                }
            }
            item.uses.sort_unstable();
            item.head_uses.sort_unstable();
        }
        parsed.append(&mut part);
    }
    (parsed, symbols)
}

/// The size of a function and of the copied functions it reaches.
fn weight(
    root: usize,
    items: &[&str],
    parsed: &[Parsed],
    plans: &[Plan],
    definers: &[Vec<usize>],
) -> usize {
    let mut seen = std::collections::HashSet::from([root]);
    let mut work = vec![root];
    let mut weight = 0;
    while let Some(i) = work.pop() {
        weight += items[i].len();
        for &symbol in &parsed[i].uses {
            for &definer in &definers[symbol as usize] {
                if parsed[definer].shape == Shape::Function
                    && matches!(plans[definer], Plan::Copied)
                    && seen.insert(definer)
                {
                    work.push(definer);
                }
            }
        }
    }
    weight
}

fn emit(
    unit: usize,
    items: &[&str],
    parsed: &[Parsed],
    plans: &[Plan],
    definers: &[Vec<usize>],
    symbols: usize,
) -> String {
    // Reach every item that the unit's own definitions use.
    let mut needed = vec![false; items.len()];
    let mut reached = vec![false; symbols];
    let mut work: Vec<usize> = (0..items.len())
        .filter(|&i| match plans[i] {
            Plan::Owned { unit: owner } | Plan::Single { unit: owner } => owner == unit,
            Plan::First => unit == 0,
            Plan::Everywhere => true,
            Plan::Copied | Plan::Declaration | Plan::Linked => false,
        })
        .collect();
    for &i in &work {
        needed[i] = true;
    }
    while let Some(i) = work.pop() {
        // Another unit's definition contributes only its declaration.
        let uses = match plans[i] {
            Plan::Owned { unit: owner } | Plan::Single { unit: owner } if owner != unit => {
                &parsed[i].head_uses
            }
            _ => &parsed[i].uses,
        };
        for &symbol in uses {
            if std::mem::replace(&mut reached[symbol as usize], true) {
                continue;
            }
            for &definer in &definers[symbol as usize] {
                if !needed[definer] {
                    needed[definer] = true;
                    work.push(definer);
                }
            }
        }
    }

    let mut out = String::with_capacity(items.iter().map(|i| i.len() + 1).sum::<usize>() / 4);
    for (i, &text) in items.iter().enumerate() {
        let item = &parsed[i];
        match plans[i] {
            Plan::Everywhere => out.push_str(text),
            _ if !needed[i] => continue,
            Plan::Copied | Plan::Declaration => out.push_str(text),
            Plan::First if unit == 0 => out.push_str(text),
            Plan::First => continue,
            Plan::Linked => {
                out.push_str(HIDDEN);
                out.push_str(&strip_always_inline(&without_keywords(
                    text,
                    &["static", "inline", "__inline", "__inline__"],
                    text.len(),
                )));
            }
            Plan::Owned { unit: owner } | Plan::Single { unit: owner } if owner == unit => {
                out.push_str(HIDDEN);
                out.push_str(&item.external(text));
            }
            Plan::Owned { .. } => {
                out.push_str(HIDDEN);
                out.push_str(&item.prototype(text));
            }
            Plan::Single { .. } => {
                out.push_str("extern ");
                out.push_str(HIDDEN);
                out.push_str(&item.prototype(text));
            }
        }
        out.push('\n');
    }
    out
}

/// Where an item goes.
#[derive(Clone, Copy)]
enum Plan {
    /// A directive or a declaration that names nothing.
    Everywhere,
    /// Types, prototypes and external declarations, where they are used.
    Declaration,
    /// Small functions and constants that keep internal linkage.
    Copied,
    /// A large function with one definition. Other units declare it.
    Owned { unit: usize },
    /// A declaration of a function with one definition.
    Linked,
    /// A variable with one definition. Other units declare it.
    Single { unit: usize },
    /// A static assertion or a definition kept for its side effects.
    First,
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Directive,
    Function,
    Variable,
    /// A function definition or variable whose name cannot be read.
    Opaque,
    Other,
}

struct Parsed {
    shape: Shape,
    defines: Vec<u32>,
    uses: Vec<u32>,
    /// Symbols that a declaration of this definition needs.
    head_uses: Vec<u32>,
    /// The byte offset of the body or of the first initializer.
    split: usize,
    is_static: bool,
    inline: bool,
    constant: bool,
    /// A mutable static local or an attribute that needs one definition.
    pinned: bool,
    /// A `void f(void)` function: a phase of the program, not a helper.
    entry: bool,
}

impl Parsed {
    /// The definition with external linkage.
    fn external(&self, text: &str) -> String {
        match self.shape {
            Shape::Function => strip_always_inline(&without_keywords(
                text,
                &["static", "inline", "__inline", "__inline__"],
                self.split,
            )),
            _ => without_keywords(text, &["static"], self.split),
        }
    }

    /// A declaration of the definition, without its body or initializers.
    fn prototype(&self, text: &str) -> String {
        match self.shape {
            Shape::Function => {
                let head = &text[..self.split];
                let mut head =
                    without_keywords(head, &["static", "inline", "__inline", "__inline__"], head.len());
                head = strip_always_inline(&head);
                head.truncate(head.trim_end().len());
                head.push(';');
                head
            }
            _ => {
                let declaration = without_keywords(text, &["static"], self.split);
                declarators_without_initializers(&declaration)
            }
        }
    }
}

fn plan(item: &Parsed, escapes: &[bool]) -> Plan {
    match item.shape {
        Shape::Directive => Plan::Everywhere,
        Shape::Opaque => Plan::First,
        Shape::Function => {
            let escaped = item.defines.iter().any(|&s| escapes[s as usize]);
            let small = item.inline || item.split < SMALL_FUNCTION && !item.entry;
            if item.is_static && small && !escaped && !item.pinned {
                Plan::Copied
            } else if item.inline && !item.is_static && !item.pinned {
                // An inline definition from a header: it emits no symbol.
                Plan::Copied
            } else {
                Plan::Owned { unit: 0 }
            }
        }
        Shape::Variable => {
            let escaped = item.defines.iter().any(|&s| escapes[s as usize]);
            if item.is_static && item.constant && !escaped && !item.pinned {
                Plan::Copied
            } else {
                Plan::Single { unit: 0 }
            }
        }
        Shape::Other if item.defines.is_empty() => {
            if item.pinned {
                Plan::First
            } else {
                Plan::Everywhere
            }
        }
        Shape::Other => Plan::Declaration,
    }
}

#[derive(Default)]
struct Symbols<'a> {
    ids: HashMap<&'a str, u32>,
    names: Vec<&'a str>,
    /// Function and constant definitions, whose uses decide their plan.
    watched: Vec<bool>,
}

impl<'a> Symbols<'a> {
    fn id(&mut self, name: &'a str) -> u32 {
        *self.ids.entry(name).or_insert_with(|| {
            self.names.push(name);
            self.watched.push(false);
            (self.names.len() - 1) as u32
        })
    }

    fn len(&self) -> usize {
        self.names.len()
    }
}

/// Mark the watched symbols that are used other than by a call (functions)
/// or by an index or member access (constants). The declarator of a
/// definition is not a use.
fn escapes(items: &[&str], parsed: &[Parsed], symbols: &Symbols<'_>, threads: usize) -> Vec<bool> {
    let chunk = items.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let parts: Vec<_> = items
            .chunks(chunk)
            .zip(parsed.chunks(chunk))
            .map(|(items, parsed)| scope.spawn(move || escapes_in(items, parsed, symbols)))
            .collect();
        let mut escaped = vec![false; symbols.len()];
        for part in parts {
            for (all, part) in escaped.iter_mut().zip(part.join().unwrap()) {
                *all |= part;
            }
        }
        escaped
    })
}

fn escapes_in(items: &[&str], parsed: &[Parsed], symbols: &Symbols<'_>) -> Vec<bool> {
    let mut escaped = vec![false; symbols.len()];
    for (text, item) in items.iter().zip(parsed) {
        if item.shape == Shape::Directive {
            continue;
        }
        let bytes = text.as_bytes();
        for (start, name) in identifiers(text) {
            let Some(&id) = symbols.ids.get(name) else {
                continue;
            };
            if !symbols.watched[id as usize]
                || escaped[id as usize]
                || item.shape == Shape::Variable && start < item.split && item.defines.contains(&id)
            {
                continue;
            }
            let next = bytes[start + name.len()..]
                .iter()
                .copied()
                .find(|b| !b.is_ascii_whitespace());
            let mut before = bytes[..start]
                .iter()
                .rev()
                .copied()
                .filter(|b| !b.is_ascii_whitespace());
            // `&name[i]` takes an address; `a && name[i]` does not.
            let address = before.next() == Some(b'&') && before.next() != Some(b'&');
            let escape = match next {
                Some(b'(') => false,
                Some(b'[' | b'.') => address,
                _ => true,
            };
            if escape {
                escaped[id as usize] = true;
            }
        }
    }
    escaped
}

/// Split the source into top-level items: directives, declarations and
/// function definitions.
fn items(source: &str) -> Vec<&str> {
    let bytes = source.as_bytes();
    let mut items = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if bytes[i] == b'#' {
            i = line_end(bytes, i);
            items.push(&source[start..i]);
            continue;
        }
        let mut depth = 0usize;
        let mut function = false;
        while i < bytes.len() {
            match bytes[i] {
                b'"' | b'\'' => {
                    i = literal_end(bytes, i);
                    continue;
                }
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b'{' => {
                    if depth == 0 && is_function_head(&source[start..i]) {
                        function = true;
                    }
                    depth += 1;
                }
                b'}' => {
                    depth -= 1;
                    if depth == 0 && function {
                        i += 1;
                        break;
                    }
                }
                b';' if depth == 0 => {
                    i += 1;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        items.push(&source[start..i]);
    }
    items
}

fn line_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn literal_end(bytes: &[u8], mut i: usize) -> usize {
    let quote = bytes[i];
    i += 1;
    while i < bytes.len() && bytes[i] != quote {
        if bytes[i] == b'\\' {
            i += 1;
        }
        i += 1;
    }
    i + 1
}

/// Whether the text before a top-level `{` is the head of a function
/// definition: it ends with a parameter list, optionally followed by
/// attributes, and it is not an aggregate or an initializer.
fn is_function_head(head: &str) -> bool {
    let head = strip_trailing_attributes(head.trim_end());
    head.ends_with(')') && !has_top_level(head, b'=') && {
        let first = identifiers(head).next().map(|(_, word)| word);
        !matches!(first, Some("typedef" | "struct" | "union" | "enum"))
    }
}

fn has_top_level(text: &str, wanted: u8) -> bool {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = literal_end(bytes, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            byte if byte == wanted && depth == 0 => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Remove `__attribute__((...))` and `__asm__(...)` groups at the end.
fn strip_trailing_attributes(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim_end();
        if !trimmed.ends_with(')') {
            return trimmed;
        }
        let open = matching_open(trimmed);
        let before = trimmed[..open].trim_end();
        let keyword = ["__attribute__", "__asm__", "__asm", "asm"]
            .into_iter()
            .find(|k| before.ends_with(k) && !is_word(before.as_bytes(), before.len() - k.len()));
        match keyword {
            Some(keyword) => text = &before[..before.len() - keyword.len()],
            None => return trimmed,
        }
    }
}

/// Whether the byte before `at` continues an identifier.
fn is_word(bytes: &[u8], at: usize) -> bool {
    at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || bytes[at - 1] == b'_')
}

/// The offset of the `(` that matches the final `)`.
fn matching_open(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    for i in (0..bytes.len()).rev() {
        match bytes[i] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    0
}

/// Identifiers outside literals, with their offsets.
fn identifiers(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < bytes.len() {
            let byte = bytes[i];
            if byte == b'"' || byte == b'\'' {
                i = literal_end(bytes, i);
                continue;
            }
            if byte.is_ascii_alphabetic() || byte == b'_' {
                let start = i;
                let word = !is_word(bytes, i);
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if word {
                    return Some((start, &text[start..i]));
                }
                continue;
            }
            if byte.is_ascii_digit() {
                // Skip numbers with their suffixes, such as 0x1fULL.
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.') {
                    i += 1;
                }
                continue;
            }
            i += 1;
        }
        None
    })
}

const KEYWORDS: &[&str] = &[
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else",
    "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register",
    "restrict", "return", "short", "signed", "sizeof", "static", "struct", "switch",
    "typedef", "union", "unsigned", "void", "volatile", "while", "_Bool", "_Complex",
    "_Noreturn", "_Alignas", "_Alignof", "_Atomic", "_Thread_local", "_Static_assert",
    "__inline", "__inline__", "__attribute__", "__extension__", "__restrict",
    "__restrict__", "__const", "__volatile__", "__signed__", "__asm__", "__asm", "asm",
    "__typeof__", "typeof", "__alignof__", "__thread", "__int128", "__builtin_va_list",
];

fn parse<'a>(text: &'a str, symbols: &mut Symbols<'a>) -> Parsed {
    let mut parsed = Parsed {
        shape: Shape::Other,
        defines: Vec::new(),
        uses: Vec::new(),
        head_uses: Vec::new(),
        split: text.len(),
        is_static: false,
        inline: false,
        constant: false,
        pinned: false,
        entry: false,
    };
    if text.starts_with('#') {
        parsed.shape = Shape::Directive;
        return parsed;
    }
    let words: Vec<(usize, &str)> = identifiers(text).collect();
    let first = words.first().map_or("", |&(_, w)| w);
    parsed.pinned = has_attribute(text, &["constructor", "destructor", "used", "section", "alias", "ifunc", "weak"]);
    let body = text.ends_with('}') && is_function_head(&text[..text.find('{').unwrap_or(0)]);
    if body {
        let brace = text.find('{').unwrap();
        parsed.split = brace;
        let head = strip_trailing_attributes(text[..brace].trim_end());
        let open = matching_open(head);
        let name = identifiers(&head[..open])
            .last()
            .filter(|&(start, word)| head[start + word.len()..open].trim().is_empty())
            .map(|(_, word)| word);
        let specifiers = &head[..open];
        parsed.is_static = has_word(specifiers, "static");
        parsed.inline = ["inline", "__inline", "__inline__"].iter().any(|k| has_word(specifiers, k));
        parsed.pinned |= mutable_static_local(&text[brace..]);
        let parameters = head[open + 1..head.len() - 1].trim();
        let result: Vec<&str> = identifiers(specifiers).map(|(_, w)| w).collect();
        parsed.entry = parameters == "void"
            && result.iter().rev().nth(1) == Some(&"void")
            && !head[..open].contains('*');
        match name {
            Some(name) => {
                parsed.shape = Shape::Function;
                let id = symbols.id(name);
                symbols.watched[id as usize] = true;
                parsed.defines.push(id);
            }
            None => parsed.shape = Shape::Opaque,
        }
    } else if first == "typedef" || first == "_Static_assert" || first == "__extension__" && text.contains("typedef") {
        if first == "_Static_assert" {
            parsed.pinned = true;
        }
        type_names(text, symbols, &mut parsed.defines);
    } else if matches!(first, "struct" | "union" | "enum") && !declares_objects(text) {
        type_names(text, symbols, &mut parsed.defines);
    } else {
        let blank = blank_attributes(text);
        let declarators = declarators(&blank);
        let functions = declarators.iter().all(|d| d.function);
        // The names are read from the blanked copy: take them from the text.
        let names: Vec<&'a str> = declarators
            .iter()
            .filter_map(|d| d.name.map(|(at, len)| &text[at..at + len]))
            .collect();
        if names.len() != declarators.len() || declarators.is_empty() {
            parsed.shape = if has_word(text, "extern") || functions { Shape::Other } else { Shape::Opaque };
        } else if functions || has_word(&text[..declarators[0].start], "extern") || has_word(&text[..declarators[0].start], "typedef") {
            parsed.shape = Shape::Other;
        } else {
            parsed.shape = Shape::Variable;
            let specifiers = &text[..declarators[0].start];
            parsed.is_static = has_word(specifiers, "static");
            parsed.constant = has_word(specifiers, "const") && declarators.iter().all(|d| !d.pointer);
            parsed.split = declarators.iter().find_map(|d| d.initializer).unwrap_or(text.len());
        }
        for name in names {
            let id = symbols.id(name);
            if parsed.shape == Shape::Variable {
                symbols.watched[id as usize] = true;
            }
            parsed.defines.push(id);
        }
        if matches!(first, "struct" | "union" | "enum") {
            let end = declarators.first().map_or(text.len(), |d| d.start);
            type_names(&text[..end], symbols, &mut parsed.defines);
        }
    }
    let defined: Vec<u32> = parsed.defines.clone();
    for &(start, word) in &words {
        if KEYWORDS.contains(&word) {
            continue;
        }
        let id = symbols.id(word);
        if defined.contains(&id) {
            continue;
        }
        parsed.uses.push(id);
        if start < parsed.split {
            parsed.head_uses.push(id);
        }
    }
    parsed.uses.sort_unstable();
    parsed.uses.dedup();
    parsed.head_uses.sort_unstable();
    parsed.head_uses.dedup();
    parsed
}

fn has_word(text: &str, word: &str) -> bool {
    identifiers(text).any(|(_, w)| w == word)
}

/// Whether an attribute list in the text names one of the attributes.
fn has_attribute(text: &str, names: &[&str]) -> bool {
    attribute_groups(text).any(|(open, close)| {
        identifiers(&text[open..close]).any(|(_, word)| {
            let bare = word.trim_start_matches("__").trim_end_matches("__");
            names.contains(&bare)
        })
    })
}

/// The argument ranges of `__attribute__((...))` and `__asm__(...)` groups.
fn attribute_groups(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let bytes = text.as_bytes();
    identifiers(text).filter_map(move |(start, word)| {
        if !matches!(word, "__attribute__" | "__asm__" | "__asm" | "asm") {
            return None;
        }
        let mut i = start + word.len();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'(') {
            return None;
        }
        let open = i;
        let mut depth = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'"' | b'\'' => {
                    i = literal_end(bytes, i);
                    continue;
                }
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((open, i + 1));
                    }
                }
                _ => {}
            }
            i += 1;
        }
        None
    })
}

/// The text with attribute and asm label groups replaced by spaces, so
/// offsets still match.
fn blank_attributes(text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    let bytes_ref = text.as_bytes();
    for (start, word) in identifiers(text) {
        if !matches!(word, "__attribute__" | "__asm__" | "__asm" | "asm" | "__extension__") {
            continue;
        }
        let mut end = start + word.len();
        if word != "__extension__" {
            let mut i = end;
            while i < bytes_ref.len() && bytes_ref[i].is_ascii_whitespace() {
                i += 1;
            }
            if bytes_ref.get(i) == Some(&b'(') {
                let mut depth = 0usize;
                while i < bytes_ref.len() {
                    match bytes_ref[i] {
                        b'"' | b'\'' => {
                            i = literal_end(bytes_ref, i);
                            continue;
                        }
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                i += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
                end = i;
            }
        }
        for byte in &mut bytes[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    String::from_utf8(bytes).expect("ASCII replacements keep UTF-8")
}

/// Whether a function body declares a static local that can change.
fn mutable_static_local(body: &str) -> bool {
    let words: Vec<(usize, &str)> = identifiers(body).collect();
    words.iter().enumerate().any(|(i, &(start, word))| {
        if word != "static" {
            return false;
        }
        let constant = words.get(i + 1).is_some_and(|&(_, next)| next == "const");
        let end = body[start..].find([';', '=']).map_or(body.len(), |e| start + e);
        !(constant && !body[start..end].contains('*'))
    })
}

/// Names defined by a type declaration: typedef names, tags and enumerators.
fn type_names<'a>(text: &'a str, symbols: &mut Symbols<'a>, defines: &mut Vec<u32>) {
    let words: Vec<(usize, &str)> = identifiers(text).collect();
    for (i, &(start, word)) in words.iter().enumerate() {
        if matches!(word, "struct" | "union" | "enum")
            && let Some(&(next, tag)) = words.get(i + 1)
            && text[start + word.len()..next].trim().is_empty()
            && !KEYWORDS.contains(&tag)
            && {
                // A tag is defined by a body or a forward declaration;
                // elsewhere it is a use.
                let rest = text[next + tag.len()..].trim_start();
                rest.starts_with('{') || rest == ";"
            }
        {
            defines.push(symbols.id(tag));
        }
    }
    // Enumerators: names at the start of each element of an enum body.
    if let Some(open) = text.find("enum").and_then(|e| text[e..].find('{').map(|o| e + o)) {
        let close = text.rfind('}').unwrap_or(text.len());
        let mut depth = 0usize;
        let mut element = open + 1;
        let bytes = text.as_bytes();
        for i in open + 1..=close {
            let end = i == close;
            match bytes.get(i) {
                Some(b'(' | b'[' | b'{') => depth += 1,
                Some(b')' | b']') => depth -= 1,
                _ => {}
            }
            if end || (bytes[i] == b',' && depth == 0) {
                if let Some((_, name)) = identifiers(&text[element..i]).next() {
                    defines.push(symbols.id(name));
                }
                element = i + 1;
            }
        }
    }
    if words.first().is_some_and(|&(_, w)| w == "typedef" || w == "__extension__") {
        let body_end = text.rfind('}').map_or(0, |e| e + 1);
        let blank = blank_attributes(text);
        for declarator in declarators_from(&blank, body_end) {
            if let Some((at, len)) = declarator.name {
                defines.push(symbols.id(&text[at..at + len]));
            }
        }
    }
}

/// Whether an aggregate declaration also declares objects after its body.
fn declares_objects(text: &str) -> bool {
    match text.rfind('}') {
        Some(close) => text[close + 1..].trim_end_matches(';').trim().len() > 0,
        None => text.trim_end().trim_end_matches(';').split_whitespace().count() > 2,
    }
}

struct Declarator {
    start: usize,
    /// The offset and length of the name.
    name: Option<(usize, usize)>,
    function: bool,
    pointer: bool,
    initializer: Option<usize>,
}

/// The declarators of a declaration, after its specifiers.
fn declarators(text: &str) -> Vec<Declarator> {
    // The specifiers end before the first declarator: find the first name
    // that is not a keyword, a type specifier or inside an aggregate body.
    let body_end = if matches!(identifiers(text).next().map(|(_, w)| w), Some("struct" | "union" | "enum"))
        && let Some(close) = text.rfind('}')
    {
        close + 1
    } else {
        0
    };
    declarators_from(text, body_end)
}

fn declarators_from(text: &str, from: usize) -> Vec<Declarator> {
    let bytes = text.as_bytes();
    // Split at top-level commas, before the final semicolon.
    let end = text.trim_end().trim_end_matches(';').len();
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = from;
    let mut i = from;
    while i < end {
        match bytes[i] {
            b'"' | b'\'' => {
                i = literal_end(bytes, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                parts.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push((start, end));
    let mut result = Vec::new();
    for (index, (start, end)) in parts.into_iter().enumerate() {
        let part = &text[start..end];
        let initializer = top_level_find(part, b'=').map(|e| start + e);
        let declarator = &text[start..initializer.unwrap_or(end)];
        // Array bounds are not names.
        let names: Vec<(usize, &str)> = identifiers(declarator)
            .filter(|&(s, w)| !KEYWORDS.contains(&w) && bracket_depth(declarator, s) == 0)
            .collect();
        let candidate = if index == 0 {
            // The first part also holds the specifiers: the declarator name
            // is the last identifier outside any parameter list.
            names.iter().rev().find(|&&(s, _)| paren_depth(declarator, s) == leading_parens(declarator, s))
        } else {
            names.iter().find(|&&(s, _)| paren_depth(declarator, s) == leading_parens(declarator, s))
        };
        let name = candidate.map(|&(s, w)| (start + s, w.len()));
        let after = candidate.map_or("", |&(s, w)| declarator[s + w.len()..].trim_start());
        let function = after.starts_with('(');
        let before = candidate.map_or("", |&(s, _)| &declarator[..s]);
        let pointer = before.contains('*');
        let start = if index == 0 {
            candidate.map_or(start, |&(s, _)| start + declarator_start(declarator, s))
        } else {
            start
        };
        result.push(Declarator {
            start,
            name,
            function,
            pointer,
            initializer,
        });
    }
    result
}

/// The offset where the declarator containing the name at `at` begins:
/// its pointers and opening parentheses.
fn declarator_start(text: &str, at: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = at;
    while i > 0 && matches!(bytes[i - 1], b'*' | b'(' | b' ' | b'\t' | b'\n') {
        i -= 1;
    }
    while i < at && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    // Keep qualifiers such as `* const` with the declarator.
    i
}

fn bracket_depth(text: &str, at: usize) -> usize {
    let mut depth = 0usize;
    for &byte in &text.as_bytes()[..at] {
        match byte {
            b'[' => depth += 1,
            b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

fn paren_depth(text: &str, at: usize) -> usize {
    let mut depth = 0usize;
    for &byte in &text.as_bytes()[..at] {
        match byte {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

/// The number of `(` that open a grouped declarator directly before the
/// name, as in `(*name)`.
fn leading_parens(text: &str, at: usize) -> usize {
    let run: Vec<u8> = text.as_bytes()[..at]
        .iter()
        .rev()
        .copied()
        .take_while(|b| matches!(b, b'(' | b'*' | b' ' | b'\t' | b'\n'))
        .collect();
    // A parameter list opens with `(` too: a grouped declarator has a `*`.
    if !run.contains(&b'*') {
        return 0;
    }
    run.iter()
        .filter(|&&b| b == b'(')
        .count()
        .min(paren_depth(text, at))
}

fn top_level_find(text: &str, wanted: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                i = literal_end(bytes, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            byte if byte == wanted && depth == 0 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// Drop the initializers of a declaration. An unsized array keeps the
/// length of its initializer list, so `sizeof` still works.
fn declarators_without_initializers(text: &str) -> String {
    let end = text.trim_end().trim_end_matches(';').len();
    let mut out = String::with_capacity(end);
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    let mut part = 0;
    let mut initializer: Option<usize> = None;
    let finish = |out: &mut String, part: usize, initializer: Option<usize>, stop: usize| {
        match initializer {
            Some(eq) => {
                let declarator = text[part..eq].trim_end();
                match declarator.strip_suffix("[]").or_else(|| open_bound(declarator)) {
                    Some(prefix) => {
                        out.push_str(prefix);
                        match initializer_length(&text[eq + 1..stop]) {
                            Some(length) => out.push_str(&format!("[{length}]")),
                            None => out.push_str("[]"),
                        }
                    }
                    None => out.push_str(declarator),
                }
            }
            None => out.push_str(&text[part..stop]),
        }
    };
    while i < end {
        match bytes[i] {
            b'"' | b'\'' => {
                i = literal_end(bytes, i);
                continue;
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'=' if depth == 0 && initializer.is_none() => initializer = Some(i),
            b',' if depth == 0 => {
                finish(&mut out, part, initializer, i);
                out.push(',');
                part = i + 1;
                initializer = None;
            }
            _ => {}
        }
        i += 1;
    }
    finish(&mut out, part, initializer, end);
    out.push(';');
    out
}

/// A declarator ending in `[ ]` with spaces.
fn open_bound(declarator: &str) -> Option<&str> {
    let trimmed = declarator.strip_suffix(']')?.trim_end();
    trimmed.strip_suffix('[')
}

/// The number of elements in a brace initializer without designators, or
/// the length of a string literal initializer.
fn initializer_length(initializer: &str) -> Option<usize> {
    let initializer = initializer.trim();
    if initializer.starts_with('"') {
        return None;
    }
    let inner = initializer.strip_prefix('{')?.strip_suffix('}')?;
    let bytes = inner.as_bytes();
    let mut depth = 0usize;
    let mut count = 0;
    let mut element = true;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                if element {
                    count += 1;
                    element = false;
                }
                i = literal_end(bytes, i);
                continue;
            }
            b'[' | b'.' if depth == 0 && element => return None,
            b'(' | b'[' | b'{' => {
                if element && depth == 0 {
                    count += 1;
                    element = false;
                }
                depth += 1;
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => element = true,
            byte if !byte.is_ascii_whitespace() && element => {
                count += 1;
                element = false;
            }
            _ => {}
        }
        i += 1;
    }
    Some(count)
}

/// Remove the first occurrence of each keyword from the declaration
/// specifiers.
fn without_keywords(text: &str, keywords: &[&str], limit: usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut removed = vec![false; keywords.len()];
    for (start, word) in identifiers(&text[..limit]) {
        if let Some(k) = keywords.iter().position(|&k| k == word)
            && !removed[k]
        {
            removed[k] = true;
            out.push_str(&text[last..start]);
            last = start + word.len();
        }
    }
    out.push_str(&text[last..]);
    out
}

/// Remove `always_inline` attributes, which need a body in the unit.
fn strip_always_inline(head: &str) -> String {
    let mut out = head.to_owned();
    for spelling in [
        "__attribute__((always_inline))",
        "__attribute__((__always_inline__))",
        "__attribute__ ((always_inline))",
        "__attribute__ ((__always_inline__))",
    ] {
        out = out.replace(spelling, "");
    }
    out
}
