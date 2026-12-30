//! `private` declarations belong to their file. Inside it their name is
//! another symbol than the same word elsewhere, so nothing else can reach it
//! and two files can use the same name.
use super::*;

/// The words before the name of a declaration, and whether it names a value.
const WORDS: [(&str, bool); 21] = [
    ("inline", true),
    ("const", true),
    ("fn", true),
    ("mut", true),
    ("derive", true),
    ("system", true),
    ("track", true),
    ("phase", true),
    ("struct", false),
    ("tag", false),
    ("enum", false),
    ("machine", false),
    ("relation", false),
    ("event", false),
    ("query", false),
    ("state", false),
    ("prefab", false),
    ("mesh", false),
    ("surface", false),
    ("animation", false),
    ("scope", false),
];

pub(super) struct Private {
    pub(super) file: std::ops::Range<usize>,
    pub(super) name: Span,
    pub(super) symbol: Symbol,
    /// A component or another type can be the key of an entry, a value cannot.
    pub(super) value: bool,
    /// A public name that goes before that of a library.
    pub(super) shadow: bool,
}

impl<T: TokenStream> Parser<'_, T> {
    /// Find the names first: they can be used before their declaration.
    pub(super) fn find_privates(&mut self) {
        let text = self.source;
        for (at, word) in text.match_indices("private ") {
            let line = text[..at].rfind('\n').map_or(0, |end| end + 1);
            if !text[line..at].trim().is_empty() {
                continue;
            }
            let mut from = at + word.len();
            let mut value = None;
            let name = loop {
                from += text[from..].len() - text[from..].trim_start().len();
                let size = text[from..]
                    .find(|c: char| c != '_' && !c.is_alphanumeric())
                    .unwrap_or(text.len() - from);
                let word = &text[from..from + size];
                match WORDS.iter().find(|(known, _)| *known == word) {
                    Some(&(_, kind)) => value = Some(kind),
                    None => break from..from + size,
                }
                from += size;
            };
            let Some(value) = value.filter(|_| !name.is_empty()) else {
                continue;
            };
            let files = self.linked.files;
            let next = files.partition_point(|file| file.start <= at);
            let start = next.checked_sub(1).map_or(0, |index| files[index].start);
            let end = files.get(next).map_or(text.len(), |file| file.start);
            let known = &text[name.clone()];
            let span = Span {
                file: self.file,
                start: name.start as u32,
                end: name.end as u32,
            };
            let list = self.privates.entry(known).or_default();
            if list.iter().any(|private| private.file.start == start) {
                // The second declaration is reported as for any other name.
                continue;
            }
            let symbol = Symbol::from_index(self.ast.symbols.len());
            self.ast.symbols.push(span);
            self.ast.privates.insert(symbol);
            list.push(Private {
                file: start..end,
                name: span,
                symbol,
                value,
                shadow: false,
            });
        }
    }

    /// The symbol of a private name at a place of its file.
    pub(super) fn private_symbol(&self, text: &str, span: Span) -> Option<Symbol> {
        let private = (self.privates.get(text)?.iter())
            .find(|private| private.file.contains(&(span.start as usize)))?;
        if private.name == span {
            return Some(private.symbol);
        }
        // Fields and named arguments keep their public name.
        let before = self.source[..span.start as usize].trim_end_matches(' ');
        if before.ends_with('.') && !before.ends_with("..") {
            return None;
        }
        let named = self.source[span.end as usize..]
            .trim_start()
            .starts_with(':');
        let local = ["let", "mut"].iter().any(|word| before.ends_with(word));
        (!(private.value && named) || local).then_some(private.symbol)
    }

    /// A parameter or a loop name stands for itself, never for a declaration.
    pub(super) fn not_private(&mut self, name: Name) {
        if self.privates.is_empty() {
            return;
        }
        let text = &self.source[name.span.range()];
        if self.synthetic.is_none()
            && let Some(list) = self.privates.get(text)
            && let Some(private) =
                (list.iter()).find(|private| private.file.contains(&(name.span.start as usize)))
        {
            let what = if private.shadow {
                "this is the name of a declaration that goes before one of a library"
            } else {
                "this is the name of a private declaration"
            };
            self.diagnostics.push(
                Diagnostic::new("E202", name.span, what)
                    .note(private.name, "declared here")
                    .help("choose another name for one of them"),
            );
        }
    }

    /// Consume `private` before a declaration.
    pub(super) fn private_word(&mut self) -> Parsed<()> {
        if !self.at(Kind::Name)
            || self.synthetic.is_some()
            || &self.source[self.current.span(self.file).range()] != "private"
            || matches!(self.next.kind, Kind::Colon | Kind::LBrace | Kind::Dot)
        {
            return Ok(());
        }
        let at = self.bump().span(self.file);
        let line = self.source[..at.range().start]
            .rfind('\n')
            .map_or(0, |end| end + 1);
        let word = &self.source[self.current.span(self.file).range()];
        if !self.source[line..at.range().start].trim().is_empty() {
            return self.error(
                "E203",
                "private begins a line",
                "put this declaration on its own line",
            );
        }
        if !WORDS.iter().any(|(known, _)| *known == word) {
            return self.error(
                "E203",
                "private applies to a named declaration",
                "write private before fn, struct, mut, const, system, query or another declaration",
            );
        }
        Ok(())
    }
}
