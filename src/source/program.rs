use super::{Diagnostic, FileId, MAX_SOURCE_BYTES, Source, SourceFile, Span, render_diagnostics};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const FILE: FileId = FileId(0);

/// An entry file and its local imports, in declaration order.
pub struct Program {
    text: String,
    files: Vec<SourceFile>,
    paths: Vec<PathBuf>,
}

impl Program {
    pub fn source(&self, id: FileId) -> Source<'_> {
        Source {
            id,
            name: &self.files[0].name,
            text: &self.text,
            files: &self.files,
        }
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// Breadth-first discovery gives stable declaration order without recursive I/O.
    pub fn load(entry: impl AsRef<Path>) -> Result<Self, String> {
        let mut paths = vec![entry.as_ref().to_owned()];
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        let mut text = String::new();
        let mut first_line = 0;
        while files.len() < paths.len() {
            let path = paths[files.len()].clone();
            let name = path.to_string_lossy();
            let part = read_text(&path)?;
            let source = Source::new(FILE, &name, &part).map_err(|_| size_error(&name))?;
            let start = text.len() + usize::from(!files.is_empty());
            if start + part.len() > MAX_SOURCE_BYTES {
                return Err(size_error(&name));
            }
            let mut imports_end = start;
            for span in crate::syntax::imports(&source) {
                imports_end = start + span.end as usize;
                if seen.is_empty() {
                    seen.insert(
                        path.canonicalize()
                            .map_err(|error| format!("error[E003] — {name}: {error}"))?,
                    );
                }
                let target = path.with_file_name(format!("{}.ecs", &part[span.range()]));
                let key = target.canonicalize().map_err(|error| {
                    render(
                        &source,
                        Diagnostic::new(
                            "E208",
                            span,
                            format!("cannot resolve {}: {error}", target.display()),
                        ),
                    )
                })?;
                if seen.insert(key) {
                    paths.push(target);
                }
            }
            files.push(SourceFile {
                name: name.into_owned(),
                start,
                first_line,
                imports_end,
            });
            if files.len() < paths.len() {
                first_line += 1 + part.bytes().filter(|&b| b == b'\n').count();
            }
            if files.len() == 1 {
                text = part;
            } else {
                text.push('\n');
                text.push_str(&part);
            }
        }
        Ok(Self { text, files, paths })
    }
}

fn read_text(path: &Path) -> Result<String, String> {
    let name = path.to_string_lossy();
    let bytes = read_source(path).map_err(|error| {
        if error.kind() == io::ErrorKind::FileTooLarge {
            size_error(&name)
        } else {
            format!("error[E003] — cannot read {name}: {error}")
        }
    })?;
    if bytes.len() > MAX_SOURCE_BYTES {
        return Err(size_error(&name));
    }
    let text = String::from_utf8(bytes).map_err(|error| {
        let offset = error.utf8_error().valid_up_to();
        let prefix = std::str::from_utf8(&error.as_bytes()[..offset]).unwrap();
        let diagnostic = Diagnostic::new(
            "E004",
            Span {
                file: FILE,
                start: offset as u32,
                end: offset as u32,
            },
            "source contains invalid UTF-8",
        )
        .help("save the file as UTF-8");
        let source = Source::new(FILE, &name, prefix).expect("checked source length");
        render(&source, diagnostic)
    })?;
    Ok(text)
}

fn read_source(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if length > MAX_SOURCE_BYTES as u64 {
        // Use the same error for large regular files and sources that grow as they are read.
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "source file exceeds 4 GiB minus one byte",
        ));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length as usize)
        .map_err(io::Error::other)?;
    Read::by_ref(&mut file)
        .take(MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn size_error(name: &str) -> String {
    format!("error[E001] — {name}: source file exceeds 4 GiB minus one byte")
}

fn render(source: &Source<'_>, diagnostic: Diagnostic) -> String {
    let mut output = String::new();
    render_diagnostics(&mut output, source, &[diagnostic]).unwrap();
    output
}
