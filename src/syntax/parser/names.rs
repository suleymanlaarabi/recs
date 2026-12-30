//! The names of a library and those of the game.
//!
//! A library is a file imported with `use kit;` and the files that it imports.
//! A declaration of the game goes before that of a library with the same name,
//! which keeps its own: `kit.Health` always reaches it. When two libraries
//! declare one name, only the qualified forms are left.
//!
//! A declaration with a parameter, `struct Stat<K>(base: f32)`, is written
//! again for each name that the program gives: `Stat<Speed>`. All those of one
//! file go together, so its systems exist for each of its types in use.
use super::*;
use std::ops::Range;

/// A declaration, before the files are parsed.
pub(super) struct Item {
    /// The keyword, or none for an entity.
    pub(super) kind: Option<Kind>,
    pub(super) word: Range<usize>,
    pub(super) name: Option<Range<usize>>,
    /// `K` in `Stat<K>`.
    parameter: Option<Range<usize>>,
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
                | Kind::Derive
                | Kind::System
                | Kind::Phase
                | Kind::On,
            ) => true,
            Some(Kind::Name) => &text[self.word.clone()] == "track",
            _ => false,
        }
    }
}

struct Generic {
    parameter: Range<usize>,
    items: Vec<Range<usize>>,
}

#[derive(Default)]
pub(super) struct Names<'a> {
    libraries: Vec<&'a str>,
    /// The public names of each library.
    public: HashMap<(&'a str, &'a str), Symbol>,
    /// The names that two libraries declare.
    twice: HashMap<&'a str, [&'a str; 2]>,
    /// What a word stands for at a place, when it is not its own symbol.
    chosen: HashMap<u32, Symbol>,
    /// The file of each generic name, by its symbol.
    generics: HashMap<Symbol, usize>,
    families: Vec<Generic>,
    instances: HashMap<(Symbol, Symbol), Symbol>,
    /// Each family and argument, in the order they were asked for.
    asked: Vec<(usize, Symbol)>,
    /// `K` and what it stands for while a family is written.
    bound: Option<(&'a str, Symbol)>,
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
            "machine"
                | "mesh"
                | "surface"
                | "animation"
                | "track"
                | "scope"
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
            && (matches!(kind(start), Kind::Mut | Kind::Phase)
                || matches!(word(start), "scope" | "use")
                || kind(start) == Kind::Const
                    && !matches!(kind(start + 1), Kind::Fn | Kind::Operator)
                || kind(start) == Kind::Derive && kind(at + 1) == Kind::Equal);
        let fields = !entity
            && matches!(
                kind(start),
                Kind::Struct | Kind::Tag | Kind::Event | Kind::Relation | Kind::Query
            );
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
        let head = if kind(start) == Kind::On {
            start + 1
        } else {
            name
        };
        let mut parameter = None;
        for from in [head, name] {
            if from != usize::MAX
                && kind(from) == Kind::Name
                && kind(from + 1) == Kind::Less
                && kind(from + 2) == Kind::Name
                && kind(from + 3) == Kind::Greater
            {
                parameter = Some(span(tokens[from + 2]));
            }
        }
        loop {
            match kind(at) {
                Kind::Eof => break,
                Kind::Semicolon => {
                    at += 1;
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
            parameter,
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
        for list in &lists {
            let mut family: Option<Generic> = None;
            for item in list {
                let Some(parameter) = item.parameter.clone() else {
                    continue;
                };
                // `on Full<Speed>(f) { ... }` of a game answers one instance.
                let on = item.kind == Some(Kind::On);
                if on
                    && !family.as_ref().is_some_and(|family| {
                        text[family.parameter.clone()] == text[parameter.clone()]
                    })
                {
                    continue;
                }
                let family = family.get_or_insert_with(|| Generic {
                    parameter: parameter.clone(),
                    items: Vec::new(),
                });
                if text[family.parameter.clone()] != text[parameter.clone()] {
                    let span = self.place(&parameter);
                    let first = self.place(&family.parameter);
                    self.diagnostics.push(
                        Diagnostic::new(
                            "E205",
                            span,
                            "the generic declarations of a file share one parameter",
                        )
                        .note(first, "the first one is here")
                        .help("use the same name, or another file"),
                    );
                    continue;
                }
                family.items.push(item.whole.clone());
                if let Some(name) = item.name.clone() {
                    let token = Token {
                        kind: Kind::Name,
                        start: name.start as u32,
                        end: name.end as u32,
                    };
                    let symbol = self.intern(token).symbol;
                    self.names
                        .generics
                        .insert(symbol, self.names.families.len());
                }
            }
            self.names.families.extend(family);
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

    /// `K` while a generic declaration is written for an argument.
    pub(super) fn bound_symbol(&self, text: &str) -> Option<Symbol> {
        self.names
            .bound
            .filter(|(parameter, _)| *parameter == text)
            .map(|(_, symbol)| symbol)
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
        // The same words are read again for each argument of a family.
        if self.names.bound.is_some() {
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
            let Some(&family) = self.names.generics.get(&base) else {
                return;
            };
            if self.ahead(2) != Kind::Name || !matches!(self.ahead(3), Kind::Greater | Kind::Shr) {
                let span = name.span(self.file);
                self.diagnostics.push(
                    Diagnostic::new("E205", span, "a generic name takes the name of one type")
                        .help("write Stat<Speed>"),
                );
                return;
            }
            let argument = self.lookahead[0];
            let close = self.lookahead[1];
            let argument = self.intern(argument).symbol;
            let written = Span {
                file: self.file,
                start: name.start,
                end: close.start + 1,
            };
            let symbol = self.generic_instance(base, argument, written);
            if !self.names.asked.contains(&(family, argument)) {
                self.names.asked.push((family, argument));
            }
            self.lookahead.pop_front();
            self.lookahead.pop_front();
            self.next = if close.kind == Kind::Shr {
                Token {
                    kind: Kind::Greater,
                    start: close.start + 1,
                    end: close.end,
                }
            } else {
                self.lookahead
                    .pop_front()
                    .unwrap_or_else(|| self.tokens.next(&mut self.diagnostics))
            };
            self.names.chosen.insert(name.start, symbol);
        }
    }

    fn generic_instance(&mut self, generic: Symbol, argument: Symbol, written: Span) -> Symbol {
        let bound = self.names.bound.is_some();
        if let Some(&symbol) = self.names.instances.get(&(generic, argument)) {
            // The words of the game say more than those of the library.
            if !bound {
                self.ast.symbols[symbol.index()] = written;
            }
            return symbol;
        }
        let symbol = Symbol::from_index(self.ast.symbols.len());
        self.ast.symbols.push(written);
        self.names.instances.insert((generic, argument), symbol);
        symbol
    }

    /// The end of the generic declaration that begins here. It is read later,
    /// once for each argument.
    pub(super) fn generic_end(&self, start: u32) -> Option<u32> {
        if self.names.bound.is_some() {
            return None;
        }
        (self.names.families.iter().flat_map(|family| &family.items))
            .find(|item| item.start == start as usize)
            .map(|item| item.end as u32)
    }

    /// The parts of the text to read for the next family, with its argument bound.
    pub(super) fn next_family(&mut self, done: usize) -> Option<Vec<Range<usize>>> {
        let &(family, argument) = self.names.asked.get(done)?;
        let family = &self.names.families[family];
        let parameter = &self.source[family.parameter.clone()];
        self.names.bound = Some((parameter, argument));
        Some(family.items.clone())
    }

    pub(super) fn end_families(&mut self) {
        self.names.bound = None;
    }
}
