//! The names of a library and those of the game.
//!
//! A library is a file imported with `use kit;` and the files that it imports.
//! A declaration of the game goes before that of a library with the same name,
//! which keeps its own: `kit.Health` always reaches it. When two libraries
//! declare one name, only the qualified forms are left.
//!
//! A declaration with parameters, `struct Tween<F>(to: F.Type)`, is written
//! again for each list of arguments that the program gives it. An argument is a
//! type, `Stat<Speed>`, or a field of a component, `Tween<Transform3d.scale>`.
//! A system or a handler has no user to name its arguments: it exists for each
//! list with which the program uses a type that it names with its parameters.
use super::*;
use std::ops::Range;

/// A declaration, before the files are parsed.
pub(super) struct Item {
    /// The keyword, or none for an entity.
    pub(super) kind: Option<Kind>,
    pub(super) word: Range<usize>,
    pub(super) name: Option<Range<usize>>,
    /// `A` and `B` in `Link<A, B>`.
    parameters: Vec<Range<usize>>,
    pub(super) whole: Range<usize>,
}

impl Item {
    /// A component or another type can be the key of an entry, a value cannot.
    fn value(&self, text: &str) -> bool {
        match self.kind {
            None => true,
            Some(
                Kind::Const
                | Kind::Mut
                | Kind::Fn
                | Kind::Inline
                | Kind::System
                | Kind::Phase
                | Kind::On,
            ) => true,
            Some(Kind::Name) => matches!(&text[self.word.clone()], "bind" | "track"),
            _ => false,
        }
    }
}

const MAX_INSTANCES: usize = 10_000;

struct Generic {
    parameters: Vec<Range<usize>>,
    whole: Range<usize>,
}

/// A field of a component, given as an argument.
struct FieldPath {
    /// What stands for it where a name is expected.
    symbol: Symbol,
    component: Name,
    fields: Vec<Name>,
}

/// `F.Type`, resolved once every declaration is known.
struct FieldType {
    alias: Name,
    component: Name,
    fields: Vec<Name>,
}

#[derive(Default)]
pub(super) struct Names<'a> {
    libraries: Vec<&'a str>,
    /// The public names of each library.
    pub(super) public: HashMap<(&'a str, &'a str), Symbol>,
    /// The names that two libraries declare.
    twice: HashMap<&'a str, [&'a str; 2]>,
    /// What a word stands for at a place, when it is not its own symbol.
    chosen: HashMap<u32, Symbol>,
    /// The declarations of each generic name: functions can share one.
    generics: HashMap<Symbol, Vec<usize>>,
    declared: Vec<Generic>,
    /// The systems and handlers that exist for each list of arguments of a
    /// type, and the place of each of their own arguments in that list.
    wakes: HashMap<Symbol, Vec<(usize, Vec<usize>)>>,
    instances: HashMap<(Symbol, Vec<Symbol>), Symbol>,
    /// Each declaration and its arguments, in the order they were asked for.
    asked: Vec<(usize, Vec<Symbol>)>,
    known: std::collections::HashSet<(usize, Vec<Symbol>)>,
    /// The parameters and what they stand for while a declaration is written.
    bound: Vec<(&'a str, Symbol)>,
    paths: Vec<FieldPath>,
    types: Vec<FieldType>,
}

/// The declarations of one file. Errors are left to the parser.
pub(super) fn items(source: &Source<'_>, range: Range<usize>) -> Vec<Item> {
    let mut lexer = Lexer::range(source, range.start, range.end);
    let mut ignored = Diagnostics::default();
    let mut tokens = Vec::new();
    loop {
        let token = lexer.next(&mut ignored);
        if token.kind == Kind::Eof {
            break;
        }
        tokens.push(token);
    }
    let text = source.text();
    let span = |token: Token| token.start as usize..token.end as usize;
    let word = |at: usize| {
        tokens
            .get(at)
            .map_or("", |&token| text.get(span(token)).unwrap_or(""))
    };
    let kind = |at: usize| tokens.get(at).map_or(Kind::Eof, |token| token.kind);
    // The place after the group that opens here.
    let after_group = |mut at: usize| {
        let mut depth = 0usize;
        loop {
            match kind(at) {
                Kind::Eof => return at,
                Kind::LParen | Kind::LBrace | Kind::LBracket | Kind::Interpolate => depth += 1,
                Kind::RParen | Kind::RBrace | Kind::RBracket | Kind::InterpolationEnd => {
                    depth = depth.saturating_sub(1)
                }
                _ => {}
            }
            at += 1;
            if depth == 0 {
                return at;
            }
        }
    };
    let mut found = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        let first = at;
        if word(at) == "private" {
            at += 1;
        }
        let start = at;
        let entity = kind(at) == Kind::Name && matches!(kind(at + 1), Kind::LBrace | Kind::Colon);
        let contextual = matches!(
            word(at),
            "bind"
                | "resource"
                | "mesh"
                | "surface"
                | "track"
                | "save"
                | "settings"
                | "profile"
                | "use"
        );
        if entity
            || !(contextual
                || declaration_keyword(kind(at))
                || matches!(
                    kind(at),
                    Kind::Mut | Kind::Enum | Kind::Operator | Kind::After | Kind::For
                ))
        {
            if !entity {
                at += 1;
                continue;
            }
        } else {
            at += 1;
            while matches!(kind(at), Kind::Const | Kind::Fn | Kind::Operator) {
                at += 1;
            }
        }
        // `;` ends these, a group ends the others.
        let line = !entity
            && (kind(start) == Kind::Mut
                || word(start) == "use"
                || kind(start) == Kind::Const
                    && !matches!(kind(start + 1), Kind::Fn | Kind::Operator)
                || word(start) == "bind" && kind(at + 1) == Kind::Equal);
        let fields = !entity
            && matches!(
                kind(start),
                Kind::Struct | Kind::Tag | Kind::Event | Kind::Relation | Kind::Query
            );
        // `resource Match(...)` and `resource enum Game { ... }`.
        let fields = fields || word(start) == "resource" && kind(at) == Kind::Name;
        if word(start) == "resource" && kind(at) == Kind::Enum {
            at += 1;
        }
        let mut name = at;
        if kind(start) == Kind::On && !entity {
            // The name of a handler comes after `as`.
            while !matches!(kind(at), Kind::LBrace | Kind::Eof | Kind::As) {
                at = if kind(at) == Kind::LParen {
                    after_group(at)
                } else {
                    at + 1
                };
            }
            name = if kind(at) == Kind::As {
                at + 1
            } else {
                usize::MAX
            };
        }
        // `on<K> Full<K>(f)` declares its parameters before the event.
        let head = if kind(start) == Kind::On { start } else { name };
        let mut parameters = Vec::new();
        if head != usize::MAX && kind(head + 1) == Kind::Less {
            let mut from = head + 2;
            while kind(from) == Kind::Name {
                parameters.push(span(tokens[from]));
                match kind(from + 1) {
                    Kind::Comma => from += 2,
                    Kind::Greater => break,
                    _ => {
                        parameters.clear();
                        break;
                    }
                }
            }
        }
        let phase = !entity && kind(start) == Kind::Phase;
        loop {
            match kind(at) {
                Kind::Eof => break,
                Kind::Semicolon => {
                    at += 1;
                    break;
                }
                // A phase has no end of its own: the order it gives, or its line.
                Kind::Before | Kind::After if phase => at += 2,
                _ if phase
                    && at > name
                    && text[tokens[at - 1].end as usize..tokens[at].start as usize]
                        .contains('\n') =>
                {
                    break;
                }
                Kind::LParen if fields => {
                    at = after_group(at);
                    while matches!(kind(at), Kind::Exclusive | Kind::Acyclic) {
                        at += 1;
                    }
                    if kind(start) == Kind::Query && kind(at) == Kind::LBrace {
                        at = after_group(at);
                    }
                    break;
                }
                Kind::LBrace if !line => {
                    at = after_group(at);
                    break;
                }
                Kind::LParen | Kind::LBrace | Kind::LBracket => at = after_group(at),
                _ => at += 1,
            }
        }
        let whole = tokens[first].start as usize..tokens[at.min(tokens.len()) - 1].end as usize;
        found.push(Item {
            kind: (!entity).then(|| kind(start)),
            word: span(tokens[start]),
            name: (name != usize::MAX
                && kind(name) == Kind::Name
                && !matches!(word(start), "use" | "save" | "settings" | "profile"))
            .then(|| span(tokens[name])),
            parameters,
            whole,
        });
    }
    found
}

/// The types of the parameters, as written.
fn signature(text: &str) -> Option<Vec<String>> {
    let inside = text.split_once('(')?.1.split_once(')')?.0;
    Some(
        (inside.split(',').filter(|part| !part.trim().is_empty()))
            .map(|part| {
                part.split_once(':')
                    .map_or(part, |(_, ty)| ty)
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect()
            })
            .collect(),
    )
}

impl<'a, T: TokenStream> Parser<'a, T> {
    /// Read the declared names of every file before the first is parsed.
    pub(super) fn find_names(&mut self) {
        let source = self.linked;
        let text = source.text();
        let count = source.files.len().max(1);
        let range = |index: usize| {
            let start = source.files.get(index).map_or(0, |file| file.start);
            start
                ..source
                    .files
                    .get(index + 1)
                    .map_or(text.len(), |file| file.start - 1)
        };
        // Most programs need no list of their names.
        let libraries = source.files.iter().any(|file| file.library.is_some());
        if !libraries && !text.contains("<") {
            return;
        }
        let library = |index: usize| {
            source
                .files
                .get(index)
                .and_then(|file| file.library.as_deref())
        };
        let lists: Vec<_> = (0..count)
            .map(|index| items(&source, range(index)))
            .collect();
        // The public names of the libraries, with the signatures of functions.
        let mut owners: HashMap<&'a str, (&'a str, Vec<Option<Vec<String>>>)> = HashMap::default();
        let hidden = |item: &Item| text[item.whole.clone()].starts_with("private");
        for (index, list) in lists.iter().enumerate() {
            let Some(own) = library(index) else { continue };
            if !self.names.libraries.contains(&own) {
                self.names.libraries.push(own);
            }
            let mut other: HashMap<&'a str, Symbol> = HashMap::default();
            for item in list.iter().filter(|item| !hidden(item)) {
                let Some(name) = item.name.clone() else {
                    continue;
                };
                let word = &text[name.clone()];
                let types = (item.kind == Some(Kind::Fn)
                    || item.kind == Some(Kind::Inline)
                    || item.kind == Some(Kind::Const))
                .then(|| signature(&text[item.whole.clone()]))
                .flatten();
                let span = self.place(&name);
                match owners.get_mut(word) {
                    Some((first, signatures)) if *first != own => {
                        if types.is_some()
                            && !signatures.contains(&types)
                            && !signatures.contains(&None)
                        {
                            // Two functions with other parameters live together.
                            signatures.push(types);
                            continue;
                        }
                        self.names.twice.entry(word).or_insert([*first, own]);
                        let known = self.names.public.get(&(own, word)).copied();
                        let symbol = known.unwrap_or_else(|| {
                            let symbol = Symbol::from_index(self.ast.symbols.len());
                            self.ast.symbols.push(span);
                            symbol
                        });
                        self.names.public.insert((own, word), symbol);
                        if other.insert(word, symbol).is_none() {
                            for file in (0..count).filter(|&file| library(file) == Some(own)) {
                                self.hide_name(word, range(file), span, symbol, item.value(text));
                            }
                        }
                    }
                    Some((_, signatures)) => signatures.push(types),
                    None => {
                        owners.insert(word, (own, vec![types]));
                        let symbol = *self.symbols.entry(word).or_insert_with(|| {
                            let symbol = Symbol::from_index(self.ast.symbols.len());
                            self.ast.symbols.push(span);
                            symbol
                        });
                        self.names.public.insert((own, word), symbol);
                    }
                }
            }
        }
        // The game goes first in its own files.
        let mut taken: HashMap<&'a str, ()> = HashMap::default();
        for (_, list) in lists
            .iter()
            .enumerate()
            .filter(|(index, _)| library(*index).is_none())
        {
            for item in list.iter().filter(|item| !hidden(item)) {
                let Some(name) = item.name.clone() else {
                    continue;
                };
                let word = &text[name.clone()];
                let Some((_, signatures)) = owners.get(word) else {
                    continue;
                };
                if matches!(item.kind, Some(Kind::Fn | Kind::Inline | Kind::Const)) {
                    let types = signature(&text[item.whole.clone()]);
                    let function = text[item.whole.clone()]
                        .split('(')
                        .next()
                        .is_some_and(|head| head.contains("fn "));
                    if function && !signatures.contains(&types) && !signatures.contains(&None) {
                        continue;
                    }
                }
                if taken.insert(word, ()).is_some() {
                    continue;
                }
                let span = self.place(&name);
                let symbol = Symbol::from_index(self.ast.symbols.len());
                self.ast.symbols.push(span);
                self.names.twice.remove(word);
                for file in (0..count).filter(|&file| library(file).is_none()) {
                    self.hide_name(word, range(file), span, symbol, item.value(text));
                }
            }
        }
        self.find_generics(&lists);
    }

    fn find_generics(&mut self, lists: &[Vec<Item>]) {
        let mut behaviors = Vec::new();
        let mut data = std::collections::HashSet::new();
        for item in lists.iter().flatten() {
            if item.parameters.is_empty() {
                continue;
            }
            let index = self.names.declared.len();
            self.names.declared.push(Generic {
                parameters: item.parameters.clone(),
                whole: item.whole.clone(),
            });
            if matches!(item.kind, Some(Kind::System | Kind::On)) {
                behaviors.push(index);
            }
            let Some(name) = item.name.clone() else {
                continue;
            };
            let token = Token {
                kind: Kind::Name,
                start: name.start as u32,
                end: name.end as u32,
            };
            let symbol = self.intern(token).symbol;
            self.names.generics.entry(symbol).or_default().push(index);
            if matches!(
                item.kind,
                Some(Kind::Struct | Kind::Tag | Kind::Relation | Kind::Event)
            ) {
                data.insert(symbol);
            }
        }
        for index in behaviors {
            self.find_wakes(index, &data);
        }
    }

    /// The types that a system or a handler names with all its parameters.
    fn find_wakes(&mut self, index: usize, data: &std::collections::HashSet<Symbol>) {
        let Generic { parameters, whole } = &self.names.declared[index];
        let (parameters, whole) = (parameters.clone(), whole.clone());
        let source = self.source;
        let words: Vec<_> = parameters.iter().map(|p| &source[p.clone()]).collect();
        let linked = self.linked;
        let mut lexer = Lexer::range(&linked, whole.start, whole.end);
        let mut ignored = Diagnostics::default();
        let mut tokens = Vec::new();
        loop {
            let token = lexer.next(&mut ignored);
            if token.kind == Kind::Eof {
                break;
            }
            tokens.push(token);
        }
        let mut found = false;
        for at in 0..tokens.len() {
            if tokens[at].kind != Kind::Name
                || tokens.get(at + 1).map(|t| t.kind) != Some(Kind::Less)
            {
                continue;
            }
            let mut arguments = Vec::new();
            let mut from = at + 2;
            while let Some(token) = tokens.get(from).filter(|token| token.kind == Kind::Name) {
                arguments.push(&source[token.span(self.file).range()]);
                from += 1;
                if tokens.get(from).map(|t| t.kind) != Some(Kind::Comma) {
                    break;
                }
                from += 1;
            }
            let closed = matches!(
                tokens.get(from).map(|t| t.kind),
                Some(Kind::Greater | Kind::Shr)
            );
            let order: Option<Vec<_>> = (words.iter())
                .map(|word| arguments.iter().position(|argument| argument == word))
                .collect();
            let (true, Some(order)) = (closed, order) else {
                continue;
            };
            if arguments.iter().any(|argument| !words.contains(argument)) {
                continue;
            }
            let symbol = self.intern(tokens[at]).symbol;
            if data.contains(&symbol) {
                found = true;
                let wakes = self.names.wakes.entry(symbol).or_default();
                if !wakes.contains(&(index, order.clone())) {
                    wakes.push((index, order));
                }
            }
        }
        if !found {
            let span = self.place(&parameters[0]);
            self.diagnostics.push(
                Diagnostic::new("E205", span, "nothing tells which arguments this one runs for")
                    .help("name a generic component or event with all of its parameters, as in `for (t: Tween<F>)`"),
            );
        }
    }

    fn place(&self, range: &Range<usize>) -> Span {
        Span {
            file: self.file,
            start: range.start as u32,
            end: range.end as u32,
        }
    }

    fn hide_name(
        &mut self,
        word: &'a str,
        file: Range<usize>,
        name: Span,
        symbol: Symbol,
        value: bool,
    ) {
        let private = private::Private {
            file,
            name,
            symbol,
            value,
            shadow: true,
        };
        self.privates.entry(word).or_default().push(private);
    }

    /// The symbol chosen for the word that begins here.
    pub(super) fn chosen_symbol(&self, at: u32) -> Option<Symbol> {
        self.names.chosen.get(&at).copied()
    }

    /// A parameter while a generic declaration is written for its arguments.
    pub(super) fn bound_symbol(&self, text: &str) -> Option<Symbol> {
        (self.names.bound.iter())
            .find(|(parameter, _)| *parameter == text)
            .map(|&(_, symbol)| symbol)
    }

    /// What a parameter stands for, in the declaration being written.
    pub(super) fn is_argument(&self, symbol: Symbol) -> bool {
        self.names.bound.iter().any(|&(_, given)| given == symbol)
    }

    /// Two libraries declare this word, and the game did not say which.
    pub(super) fn ambiguous_name(&mut self, text: &'a str, span: Span) {
        let Some(&[first, second]) = self.names.twice.get(text) else {
            return;
        };
        if self.synthetic.is_some() || self.library_at(span.start as usize) {
            return;
        }
        let before = self.source[..span.start as usize].trim_end_matches(' ');
        if before.ends_with('.')
            || self.source[span.end as usize..]
                .trim_start()
                .starts_with(':')
        {
            return;
        }
        self.diagnostics.push(
            Diagnostic::new("E301", span, format!("`{first}` and `{second}` both declare `{text}`: write {first}.{text} or {second}.{text}")),
        );
    }

    fn library_at(&self, at: usize) -> bool {
        let files = self.linked.files;
        let next = files.partition_point(|file| file.start <= at);
        next.checked_sub(1)
            .is_some_and(|index| files[index].library.is_some())
    }

    /// Read `kit.Health` and `Stat<Speed>` as one name.
    pub(super) fn settle(&mut self) {
        if self.current.kind != Kind::Name || self.synthetic.is_some() {
            return;
        }
        let source = self.source;
        // The same words are read again for each list of arguments.
        if !self.names.bound.is_empty() {
            self.names.chosen.remove(&self.current.start);
        }
        if self.next.kind == Kind::Dot && !self.names.libraries.is_empty() {
            let word = &source[self.current.span(self.file).range()];
            if self.names.libraries.contains(&word) && self.ahead(2) == Kind::Name {
                let name = self.lookahead[0];
                let text = &source[name.span(self.file).range()];
                let before = source[..self.current.start as usize].trim_end_matches(' ');
                if !before.ends_with('.')
                    && let Some(&symbol) = self.names.public.get(&(word, text))
                {
                    self.lookahead.pop_front();
                    self.current = name;
                    self.next = self
                        .lookahead
                        .pop_front()
                        .unwrap_or_else(|| self.tokens.next(&mut self.diagnostics));
                    self.names.chosen.insert(name.start, symbol);
                }
            }
        }
        if self.next.kind == Kind::Less && !self.names.generics.is_empty() {
            let name = self.current;
            let base = self.intern(name).symbol;
            if !self.names.generics.contains_key(&base) {
                return;
            }
            let Some((symbol, end)) = self.arguments_of(name, base, 0) else {
                return;
            };
            self.lookahead.drain(..end);
            self.next = self
                .lookahead
                .pop_front()
                .unwrap_or_else(|| self.tokens.next(&mut self.diagnostics));
            self.names.chosen.insert(name.start, symbol);
        }
    }

    /// The instance that `<A, B>` names, read ahead from `at`, and its end.
    fn arguments_of(
        &mut self,
        name: Token,
        base: Symbol,
        mut at: usize,
    ) -> Option<(Symbol, usize)> {
        let mut arguments = Vec::new();
        let end = loop {
            let (argument, next) = self.argument(at)?;
            arguments.push(argument);
            at = next;
            match self.ahead(at + 2) {
                Kind::Comma => at += 1,
                Kind::Greater => {
                    at += 1;
                    break self.lookahead[at - 1].end;
                }
                // `Buffer<Stat<Speed>>`: the second half closes the other list.
                Kind::Shr => {
                    let token = &mut self.lookahead[at];
                    token.kind = Kind::Greater;
                    token.start += 1;
                    break token.start;
                }
                _ => return self.argument_error(at),
            }
        };
        let expected = self.names.generics[&base]
            .iter()
            .map(|&index| self.names.declared[index].parameters.len())
            .find(|&count| count != arguments.len());
        let written = Span {
            file: self.file,
            start: name.start,
            end,
        };
        if let Some(count) = expected {
            let plural = if count == 1 { "" } else { "s" };
            self.diagnostics.push(Diagnostic::new(
                "E205",
                written,
                format!("this name takes {count} argument{plural}"),
            ));
            return None;
        }
        Some((self.generic_instance(base, arguments, written), at))
    }

    fn argument_error<R>(&mut self, at: usize) -> Option<R> {
        self.ahead(at + 2);
        let span = self.lookahead[at].span(self.file);
        self.diagnostics.push(
            Diagnostic::new("E205", span, "expected a type or a field of a component")
                .help("write Stat<Speed>, Tween<Transform3d.position> or Link<A, B>"),
        );
        None
    }

    /// One argument, read ahead from `at`: a type, an instance or a field.
    fn argument(&mut self, mut at: usize) -> Option<(Symbol, usize)> {
        if self.ahead(at + 2) != Kind::Name {
            return self.argument_error(at);
        }
        let source = self.source;
        let mut first = self.lookahead[at];
        let mut symbol = None;
        let word = &source[first.span(self.file).range()];
        if self.names.libraries.contains(&word)
            && self.ahead(at + 3) == Kind::Dot
            && self.ahead(at + 4) == Kind::Name
        {
            let name = self.lookahead[at + 2];
            let text = &source[name.span(self.file).range()];
            symbol = self.names.public.get(&(word, text)).copied();
            if symbol.is_some() {
                first = name;
                at += 2;
            }
        }
        let mut component = match symbol {
            Some(symbol) => Name {
                symbol,
                span: first.span(self.file),
            },
            None => self.intern(first),
        };
        at += 1;
        if self.ahead(at + 2) == Kind::Less && self.names.generics.contains_key(&component.symbol) {
            let (symbol, end) = self.arguments_of(first, component.symbol, at + 1)?;
            component.symbol = symbol;
            at = end;
        }
        if self.ahead(at + 2) != Kind::Dot {
            return Some((component.symbol, at));
        }
        if self.is_argument(component.symbol)
            && self.field_path(component.symbol).is_none()
            && self.ahead(at + 3) == Kind::Name
            && matches!(
                &source[self.lookahead[at + 1].span(self.file).range()],
                "Type" | "Owner"
            )
        {
            return Some((component.symbol, at + 2));
        }
        // A field of what a parameter stands for goes on from there.
        let mut fields = Vec::new();
        if let Some((owner, start)) = self.field_path(component.symbol) {
            if self.ahead(at + 3) == Kind::Name
                && &source[self.lookahead[at + 1].span(self.file).range()] == "Owner"
            {
                return Some((owner.symbol, at + 2));
            }
            component = owner;
            fields = start;
        }
        while self.ahead(at + 2) == Kind::Dot {
            if self.ahead(at + 3) != Kind::Name {
                return self.argument_error(at + 1);
            }
            let field = self.lookahead[at + 1];
            at += 2;
            if !fields.is_empty() && &source[field.span(self.file).range()] == "Type" {
                let alias = self.field_type_name(component, fields, field.span(self.file));
                return Some((alias.symbol, at));
            }
            let field = self.intern(field);
            fields.push(field);
        }
        let end = self.lookahead[at - 1].end;
        let written = Span {
            end,
            ..component.span
        };
        Some((self.path_symbol(component, fields, written), at))
    }

    /// The name that stands for a field of a component.
    fn path_symbol(&mut self, component: Name, fields: Vec<Name>, written: Span) -> Symbol {
        let same = |path: &&FieldPath| {
            path.component.symbol == component.symbol
                && (path.fields.iter().map(|field| field.symbol))
                    .eq(fields.iter().map(|field| field.symbol))
        };
        if let Some(path) = self.names.paths.iter().find(same) {
            return path.symbol;
        }
        let symbol = Symbol::from_index(self.ast.symbols.len());
        self.ast.symbols.push(written);
        self.names.paths.push(FieldPath {
            symbol,
            component,
            fields,
        });
        symbol
    }

    /// The component and the fields, when a name stands for a field.
    pub(super) fn field_path(&self, symbol: Symbol) -> Option<(Name, Vec<Name>)> {
        (self.names.paths.iter())
            .find(|path| path.symbol == symbol)
            .map(|path| (path.component, path.fields.clone()))
    }

    /// `F.Type`: a name for the type of a field.
    pub(super) fn field_type_name(
        &mut self,
        component: Name,
        fields: Vec<Name>,
        span: Span,
    ) -> Name {
        let symbol = Symbol::from_index(self.ast.symbols.len());
        self.ast.symbols.push(span);
        let alias = Name { symbol, span };
        self.names.types.push(FieldType {
            alias,
            component,
            fields,
        });
        alias
    }

    /// Give each `F.Type` its type, once the declarations are all known.
    pub(super) fn expand_field_types(&mut self) {
        let mut found = HashMap::default();
        for FieldType {
            alias,
            component,
            fields,
        } in std::mem::take(&mut self.names.types)
        {
            let mut ty = Some(self.plain_type(component));
            for &field in &fields {
                ty = ty
                    .filter(|ty| !ty.buffer && self.ast.args(ty.dims).is_empty())
                    .and_then(|ty| self.field_type(ty.name, field));
            }
            match ty {
                Some(ty) if !ty.buffer && self.ast.args(ty.dims).is_empty() => {
                    let symbol = found
                        .get(&ty.name.symbol)
                        .copied()
                        .unwrap_or(ty.name.symbol);
                    found.insert(alias.symbol, symbol);
                    self.ast.type_aliases.push((alias.symbol, symbol));
                }
                _ => {
                    let field = fields[fields.len() - 1].span;
                    self.diagnostics.push(
                        Diagnostic::new("E306", field, "this argument has no single value")
                            .note(alias.span, "its type is needed here")
                            .help("give a field of a component that is not a list or an array"),
                    );
                }
            }
        }
        if found.is_empty() {
            return;
        }
        for field in self.ast.fields.iter_mut() {
            if let Some(&symbol) = found.get(&field.ty.name.symbol) {
                field.ty.name.symbol = symbol;
            }
        }
        for node in &mut self.ast.declarations {
            if let Decl::Global { ty: Some(ty), .. }
            | Decl::Function {
                result: Some(ty), ..
            } = &mut node.kind
                && let Some(&symbol) = found.get(&ty.name.symbol)
            {
                ty.name.symbol = symbol;
            }
        }
    }

    fn generic_instance(
        &mut self,
        generic: Symbol,
        arguments: Vec<Symbol>,
        written: Span,
    ) -> Symbol {
        let key = (generic, arguments);
        if let Some(&symbol) = self.names.instances.get(&key) {
            // The words of the game say more than those of the library.
            if self.names.bound.is_empty() {
                self.ast.symbols[symbol.index()] = written;
            }
            return symbol;
        }
        let symbol = Symbol::from_index(self.ast.symbols.len());
        self.ast.symbols.push(written);
        for index in self.names.generics[&generic].clone() {
            self.ask(index, key.1.clone());
        }
        for (index, order) in self.names.wakes.get(&generic).cloned().unwrap_or_default() {
            let arguments = order.iter().map(|&at| key.1[at]).collect();
            self.ask(index, arguments);
        }
        self.names.instances.insert(key, symbol);
        symbol
    }

    fn ask(&mut self, index: usize, arguments: Vec<Symbol>) {
        if self.names.known.insert((index, arguments.clone())) {
            self.names.asked.push((index, arguments));
        }
    }

    /// The end of the generic declaration that begins here. It is read later,
    /// once for each list of arguments.
    pub(super) fn generic_end(&self, start: u32) -> Option<u32> {
        if !self.names.bound.is_empty() {
            return None;
        }
        (self.names.declared.iter())
            .find(|item| item.whole.start == start as usize)
            .map(|item| item.whole.end as u32)
    }

    /// The text to read for the next instance, with its parameters bound.
    pub(super) fn next_instance(&mut self, done: usize) -> Option<Range<usize>> {
        let (index, arguments) = self.names.asked.get(done)?.clone();
        // `Next<List<K>>` inside `List<K>` never ends.
        if done >= MAX_INSTANCES {
            let item = &self.names.declared[index];
            let span = self.place(&item.parameters[0]);
            self.diagnostics.push(
                Diagnostic::new("E205", span, "too many instances of generic declarations")
                    .help("a declaration cannot use itself with longer arguments each time"),
            );
            return None;
        }
        let item = &self.names.declared[index];
        self.names.bound = (item.parameters.iter())
            .map(|parameter| &self.source[parameter.clone()])
            .zip(arguments)
            .collect();
        Some(item.whole.clone())
    }

    pub(super) fn end_instances(&mut self) {
        self.names.bound.clear();
    }
}
