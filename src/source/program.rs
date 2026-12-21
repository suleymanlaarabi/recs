use super::{Diagnostic, FileId, MAX_SOURCE_BYTES, Source, SourceFile, Span, render_diagnostics};
use std::collections::{HashMap, HashSet};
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

    /// Each linked file and the offset of its first byte in the linked text.
    pub fn files(&self) -> impl Iterator<Item = (&Path, usize)> {
        self.paths
            .iter()
            .zip(&self.files)
            .map(|(path, file)| (path.as_path(), file.start))
    }

    pub fn load(entry: impl AsRef<Path>) -> Result<Self, String> {
        Self::link(vec![entry.as_ref().to_owned()], None, &mut |_, source, diagnostic| {
            Err(render(source, diagnostic))
        })
    }

    /// Links an editor buffer first, so its offsets stay unchanged, then the
    /// entry file of the program it belongs to. Imports the buffer cannot
    /// resolve are returned and left out; those of other files are left out.
    pub fn open(path: &Path, text: String) -> Result<(Self, Vec<Diagnostic>), String> {
        let mut paths = vec![path.to_owned()];
        paths.extend(entry_of(path));
        let mut unresolved = Vec::new();
        let program = Self::link(paths, Some(text), &mut |file, _, diagnostic| {
            if file == 0 {
                unresolved.push(diagnostic);
            }
            Ok(())
        })?;
        Ok((program, unresolved))
    }

    /// Breadth-first discovery gives stable declaration order without recursive I/O.
    fn link(
        mut paths: Vec<PathBuf>,
        mut first: Option<String>,
        unresolved: &mut dyn FnMut(usize, &Source<'_>, Diagnostic) -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut files = Vec::new();
        let mut seen: HashSet<_> = paths.iter().filter_map(|path| path.canonicalize().ok()).collect();
        let mut text = String::new();
        let mut first_line = 0;
        while files.len() < paths.len() {
            let path = paths[files.len()].clone();
            let name = path.to_string_lossy();
            let part = match first.take() {
                Some(part) => part,
                None => read_text(&path)?,
            };
            let source = Source::new(FILE, &name, &part).map_err(|_| size_error(&name))?;
            let start = text.len() + usize::from(!files.is_empty());
            if start + part.len() > MAX_SOURCE_BYTES {
                return Err(size_error(&name));
            }
            let mut imports_end = start;
            for span in crate::syntax::imports(&source) {
                imports_end = start + span.end as usize;
                let target = module_path(&path, &part[span.range()]);
                match target.canonicalize() {
                    Ok(key) => {
                        if seen.insert(key) {
                            paths.push(target);
                        }
                    }
                    Err(error) => {
                        let diagnostic = Diagnostic::new(
                            "E208",
                            span,
                            format!("cannot resolve {}: {error}", target.display()),
                        );
                        unresolved(files.len(), &source, diagnostic)?;
                    }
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

fn module_path(importer: &Path, name: &str) -> PathBuf {
    let file = format!("{name}.ecs");
    let local = importer.with_file_name(&file);
    if matches!(local.try_exists(), Ok(false)) {
        let shared = importer.with_file_name("../libs").join(name).join(file);
        if !matches!(shared.try_exists(), Ok(false)) {
            return shared;
        }
    }
    local
}

/// The sibling that imports `path`, directly or not, and that no sibling
/// imports: the entry file of the program `path` belongs to.
fn entry_of(path: &Path) -> Option<PathBuf> {
    let module = path.file_stem()?.to_str()?;
    let mut importers: HashMap<String, Vec<String>> = HashMap::new();
    for entry in std::fs::read_dir(path.parent()?).ok()?.flatten() {
        let sibling = entry.path();
        let Some(name) = sibling.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if sibling.extension() != Some("ecs".as_ref()) || name == module {
            continue;
        }
        let Ok(text) = read_text(&sibling) else {
            continue;
        };
        let Ok(source) = Source::new(FILE, "", &text) else {
            continue;
        };
        for span in crate::syntax::imports(&source) {
            importers
                .entry(text[span.range()].to_owned())
                .or_default()
                .push(name.to_owned());
        }
    }
    let mut seen = HashSet::from([module.to_owned()]);
    let mut queue = vec![module.to_owned()];
    let mut entries = Vec::new();
    while let Some(name) = queue.pop() {
        match importers.get(&name) {
            Some(names) => queue.extend(names.iter().filter(|n| seen.insert((*n).clone())).cloned()),
            None if name != module => entries.push(name),
            None => {}
        }
    }
    let entry = entries.into_iter().min()?;
    Some(path.with_file_name(format!("{entry}.ecs")))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_library_imports_are_local_first_and_deduplicated() {
        let root = std::env::temp_dir().join(format!("recs-import-{}", std::process::id()));
        let game = root.join("game");
        let lib = root.join("libs/kit");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        let entry = game.join("main.ecs");
        let text = "use kit; use level;";
        std::fs::write(&entry, text).unwrap();
        std::fs::write(game.join("level.ecs"), "use kit;").unwrap();
        std::fs::write(lib.join("kit.ecs"), "use shapes;").unwrap();
        std::fs::write(lib.join("shapes.ecs"), "struct Shape()").unwrap();
        let program = Program::load(&entry).unwrap();
        assert_eq!(program.paths().len(), 4);
        let (buffer, errors) = Program::open(&entry, text.into()).unwrap();
        assert!(errors.is_empty());
        assert_eq!(program.paths(), buffer.paths());
        std::fs::write(game.join("kit.ecs"), "struct Local()").unwrap();
        let program = Program::load(&entry).unwrap();
        assert_eq!(program.paths().len(), 3);
        assert_eq!(program.paths()[1], game.join("kit.ecs"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
