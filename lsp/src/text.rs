//! Byte offsets ↔ LSP positions. Zed sends UTF-16 positions; UTF-8 is used
//! when the client accepts it.

use lsp_types::{Position, Range};

use crate::model::Span;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Encoding {
    Utf8,
    Utf16,
}

#[derive(Clone, Debug)]
pub struct Lines {
    starts: Vec<u32>,
    encoding: Encoding,
}

impl Lines {
    pub fn new(text: &str, encoding: Encoding) -> Self {
        let mut starts = Vec::with_capacity(text.len() / 32 + 1);
        starts.push(0);
        starts.extend(
            text.bytes()
                .enumerate()
                .filter(|&(_, b)| b == b'\n')
                .map(|(i, _)| i as u32 + 1),
        );
        Self { starts, encoding }
    }

    pub fn line_count(&self) -> u32 {
        self.starts.len() as u32
    }

    pub fn line_start(&self, line: u32) -> Option<u32> {
        self.starts.get(line as usize).copied()
    }

    pub fn position(&self, text: &str, offset: u32) -> Position {
        let offset = offset.min(text.len() as u32);
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let start = self.starts[line] as usize;
        let mut end = offset as usize;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let column = match self.encoding {
            Encoding::Utf8 => (end - start) as u32,
            Encoding::Utf16 => text[start..end].encode_utf16().count() as u32,
        };
        Position::new(line as u32, column)
    }

    pub fn range(&self, text: &str, span: Span) -> Range {
        Range::new(
            self.position(text, span.start),
            self.position(text, span.end),
        )
    }

    pub fn offset(&self, text: &str, position: Position) -> u32 {
        let Some(&start) = self.starts.get(position.line as usize) else {
            return text.len() as u32;
        };
        let end = self
            .starts
            .get(position.line as usize + 1)
            .map_or(text.len(), |&s| s as usize);
        let line = text[start as usize..end].trim_end_matches(['\n', '\r']);
        let column = position.character as usize;
        let bytes = match self.encoding {
            Encoding::Utf8 => {
                let mut c = column.min(line.len());
                while !line.is_char_boundary(c) {
                    c -= 1;
                }
                c
            }
            Encoding::Utf16 => {
                let mut units = 0;
                let mut bytes = line.len();
                for (i, ch) in line.char_indices() {
                    if units >= column {
                        bytes = i;
                        break;
                    }
                    units += ch.len_utf16();
                }
                if units < column {
                    bytes = line.len();
                }
                bytes
            }
        };
        start + bytes as u32
    }
    /// Apply one incremental change and update the affected line starts.
    pub fn apply(&mut self, text: &mut String, range: Range, new: &str) {
        let start = self.offset(text, range.start);
        let end = self.offset(text, range.end).max(start);
        let first = self.starts.partition_point(|&offset| offset <= start);
        let last = self.starts.partition_point(|&offset| offset <= end);
        let delta = new.len() as i64 - i64::from(end - start);
        if delta != 0 {
            for offset in &mut self.starts[last..] {
                *offset = (i64::from(*offset) + delta) as u32;
            }
        }
        let inserted = new
            .bytes()
            .enumerate()
            .filter(|&(_, byte)| byte == b'\n')
            .map(|(index, _)| start + index as u32 + 1);
        if first != last || new.contains('\n') {
            self.starts.splice(first..last, inserted);
        }
        text.replace_range(start as usize..end as usize, new);
    }
}
