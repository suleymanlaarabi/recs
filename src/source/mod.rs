//! UTF-8 source positions and frontend diagnostics.

mod imports;
mod program;
pub use imports::{ImportResolver, STD, decode_import_path, embedded};
pub use program::Program;

use std::fmt::{self, Write};
use std::ops::Range;

/// Offsets can address up to u32::MAX source bytes (exclusive end).
pub const MAX_SOURCE_BYTES: usize = u32::MAX as usize;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct FileId(pub u32);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Span {
    pub file: FileId,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

/// A file in a linked source. Offsets and line indices are zero-based.
pub(crate) struct SourceFile {
    pub name: String,
    pub start: usize,
    pub first_line: usize,
    pub imports_end: usize,
    /// The dependency that brings the file: `kit` after `use kit;`.
    pub library: Option<std::rc::Rc<str>>,
}

#[derive(Clone, Copy)]
/// Borrows the original text. Line offsets are built only for rendering.
pub struct Source<'a> {
    id: FileId,
    name: &'a str,
    text: &'a str,
    pub(crate) files: &'a [SourceFile],
    paths: &'a [std::path::PathBuf],
}

impl<'a> Source<'a> {
    pub fn new(id: FileId, name: &'a str, text: &'a str) -> Result<Self, Diagnostic> {
        if text.len() > MAX_SOURCE_BYTES {
            return Err(Diagnostic::new(
                "E001",
                Span {
                    file: id,
                    start: 0,
                    end: 0,
                },
                "source file is too large",
            )
            .help("the maximum source size is 4 GiB minus one byte"));
        }
        Ok(Self {
            id,
            name,
            text,
            files: &[],
            paths: &[],
        })
    }

    pub(crate) fn path_at(&self, offset: usize) -> &std::path::Path {
        let index = self.files.partition_point(|file| file.start <= offset);
        index.checked_sub(1).map_or_else(
            || std::path::Path::new(self.name),
            |i| self.paths[i].as_path(),
        )
    }

    pub(crate) fn location(&self, offset: usize, line: usize) -> (&str, usize) {
        let index = self.files.partition_point(|file| file.start <= offset);
        if index == 0 {
            return (self.name, line + 1);
        }
        let file = &self.files[index - 1];
        (&file.name, line - file.first_line + 1)
    }

    pub fn id(&self) -> FileId {
        self.id
    }
    pub fn name(&self) -> &'a str {
        self.name
    }
    pub fn text(&self) -> &'a str {
        self.text
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Note {
    pub span: Span,
    pub message: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub primary: Span,
    pub message: std::borrow::Cow<'static, str>,
    pub notes: Vec<Note>,
    pub help: Option<&'static str>,
}

impl Diagnostic {
    pub fn new(
        code: &'static str,
        primary: Span,
        message: impl Into<std::borrow::Cow<'static, str>>,
    ) -> Self {
        Self {
            code,
            primary,
            message: message.into(),
            notes: Vec::new(),
            help: None,
        }
    }

    pub fn help(mut self, help: &'static str) -> Self {
        self.help = Some(help);
        self
    }

    pub fn note(mut self, span: Span, message: &'static str) -> Self {
        self.notes.push(Note { span, message });
        self
    }
}

const MAX_DIAGNOSTICS: usize = 32;

#[derive(Default)]
pub(crate) struct Diagnostics {
    entries: Vec<Diagnostic>,
}

impl Diagnostics {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many reports are kept.
    pub fn count(&self) -> usize {
        self.entries.len()
    }

    /// Take back the reports made since there were `count` of them.
    pub fn split_off(&mut self, count: usize) -> Vec<Diagnostic> {
        self.entries.split_off(count.min(self.entries.len()))
    }

    pub fn is_saturated(&self) -> bool {
        self.entries.len() > MAX_DIAGNOSTICS
    }

    /// Repeated reports, such as one per prefab expansion, keep their first copy.
    #[cold]
    pub fn push(&mut self, diagnostic: Diagnostic) {
        if self.entries.iter().any(|entry| {
            entry.code == diagnostic.code
                && entry.primary == diagnostic.primary
                && entry.message == diagnostic.message
        }) {
            return;
        }
        if self.entries.len() < MAX_DIAGNOSTICS {
            self.entries.push(diagnostic);
        } else if self.entries.len() == MAX_DIAGNOSTICS {
            self.entries.push(Diagnostic::new(
                "E002",
                diagnostic.primary,
                "diagnostic limit reached",
            ));
        }
    }

    pub fn finish(mut self) -> Vec<Diagnostic> {
        self.entries
            .sort_unstable_by_key(|d| (d.primary.file.0, d.primary.start, d.primary.end, d.code));
        self.entries
    }
}

pub fn render_diagnostics(
    out: &mut impl Write,
    source: &Source<'_>,
    diagnostics: &[Diagnostic],
) -> fmt::Result {
    if diagnostics.is_empty() {
        return Ok(());
    }
    let last_label = diagnostics
        .iter()
        .flat_map(|diagnostic| {
            std::iter::once(diagnostic.primary).chain(diagnostic.notes.iter().map(|note| note.span))
        })
        .filter(|span| span.file == source.id)
        .map(|span| span.start)
        .max()
        .unwrap_or(0);
    let last_label = floor_boundary(source.text, last_label as usize);
    let end = source.text[last_label..]
        .find('\n')
        .map_or(source.text.len(), |offset| last_label + offset + 1);
    let mut lines = vec![0];
    lines.extend(
        source.text[..end]
            .bytes()
            .enumerate()
            .filter_map(|(i, b)| (b == b'\n').then_some(i + 1)),
    );

    for diagnostic in diagnostics {
        let level = if diagnostic.code.starts_with('W') {
            "warning"
        } else {
            "error"
        };
        writeln!(out, "{level}[{}] — {}", diagnostic.code, diagnostic.message)?;
        render_label(out, source, &lines, diagnostic.primary)?;
        for note in &diagnostic.notes {
            writeln!(out, "  note — {}", note.message)?;
            render_label(out, source, &lines, note.span)?;
        }
        if let Some(help) = diagnostic.help {
            writeln!(out, "  help — {help}")?;
        }
    }
    Ok(())
}

/// Diagnostics for tools. Offsets are bytes of the named file.
pub fn diagnostics_json(source: &Source<'_>, diagnostics: &[Diagnostic]) -> serde_json::Value {
    let place = |span: Span| {
        if span.file != source.id {
            return serde_json::Value::Null;
        }
        let at = floor_boundary(source.text, span.start as usize);
        let end = floor_boundary(source.text, span.end as usize).max(at);
        let line_start = source.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let line_end = source.text[at..]
            .find('\n')
            .map_or(source.text.len(), |i| at + i);
        let line = source.text[..at].bytes().filter(|&b| b == b'\n').count();
        let (file, number) = source.location(line_start, line);
        let index = source.files.partition_point(|file| file.start <= at);
        let start = index.checked_sub(1).map_or(0, |i| source.files[i].start);
        serde_json::json!({
            "file": file,
            "line": number,
            "column": source.text[line_start..at].chars().count() + 1,
            "start": at - start,
            "end": end - start,
            "text": source.text[line_start..line_end].trim_end(),
        })
    };
    diagnostics
        .iter()
        .map(|d| {
            let notes: Vec<_> = d
                .notes
                .iter()
                .map(|note| serde_json::json!({"message": note.message, "at": place(note.span)}))
                .collect();
            serde_json::json!({
                "code": d.code,
                "warning": d.code.starts_with('W'),
                "message": d.message,
                "at": place(d.primary),
                "notes": notes,
                "help": d.help,
            })
        })
        .collect()
}

fn render_label(
    out: &mut impl Write,
    source: &Source<'_>,
    lines: &[usize],
    span: Span,
) -> fmt::Result {
    if span.file != source.id {
        return writeln!(
            out,
            "  --> file #{} (bytes {}..{})",
            span.file.0, span.start, span.end
        );
    }
    let start = floor_boundary(source.text, span.start as usize);
    let line = lines.partition_point(|&offset| offset <= start) - 1;
    let line_start = lines[line];
    let line_end = lines.get(line + 1).copied().unwrap_or(source.text.len());
    let content = source.text[line_start..line_end].trim_end_matches(['\r', '\n']);
    let start = (start - line_start).min(content.len());
    let end = floor_boundary(source.text, span.end as usize)
        .saturating_sub(line_start)
        .clamp(start, content.len());
    let column = content[..start].chars().count() + 1;
    let (name, number) = source.location(line_start, line);
    writeln!(out, "  --> {name}:{number}:{column}")?;

    // Bound the excerpt size while keeping the reported position exact.
    const CONTEXT: usize = 80;
    let left = ceil_boundary(content, start.saturating_sub(CONTEXT));
    let right = floor_boundary(content, start.saturating_add(CONTEXT));
    let leading = if left == 0 { "" } else { "…" };
    let trailing = if right == content.len() { "" } else { "…" };
    write!(out, "   | {leading}")?;
    render_text(out, &content[left..right])?;
    writeln!(out, "{trailing}")?;
    let prefix_width = width(&content[left..start]) + usize::from(left != 0);
    let label_width = width(&content[start..end.min(right)]).max(1);
    writeln!(out, "   | {:prefix_width$}{:^<label_width$}", "", "")
}

fn render_text(out: &mut impl Write, text: &str) -> fmt::Result {
    for ch in text.chars() {
        match ch {
            '\t' => out.write_str("    ")?,
            ch if ch.is_control() => out.write_char('�')?,
            ch => out.write_char(ch)?,
        }
    }
    Ok(())
}

fn width(text: &str) -> usize {
    text.chars().map(|ch| if ch == '\t' { 4 } else { 1 }).sum()
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index += 1;
    }
    index
}
