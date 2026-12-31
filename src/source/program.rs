//! A program and its imported files, linked as one source.
use super::imports::{canonical, embedded};
use super::{
    Diagnostic, FileId, ImportResolver, MAX_SOURCE_BYTES, Source, SourceFile, Span,
    render_diagnostics,
};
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
    direct_imports: Vec<(Span, PathBuf)>,
}

impl Program {
    pub fn source(&self, id: FileId) -> Source<'_> {
        Source {
            id,
            name: &self.files[0].name,
            text: &self.text,
            files: &self.files,
            paths: &self.paths,
        }
    }

    /// Leaves a part of the text out, without moving the rest.
    pub fn blank(&mut self, range: std::ops::Range<usize>) {
        let kept: String = self.text[range.clone()]
            .bytes()
            .map(|b| if b == b'\n' { '\n' } else { ' ' })
            .collect();
        self.text.replace_range(range, &kept);
    }

    /// Adds generated declarations after the linked files.
    pub(crate) fn append(&mut self, part: &str) {
        self.text.push('\n');
        self.text.push_str(part);
    }

    /// Adds a generated file after the linked ones. It imports built-ins only.
    pub(crate) fn link_generated(&mut self, name: &str, part: &str) -> Result<(), String> {
        let source = Source::new(FILE, name, part).map_err(|_| size_error(name))?;
        let start = self.text.len() + 1;
        if start + part.len() > MAX_SOURCE_BYTES {
            return Err(size_error(name));
        }
        let imports = crate::syntax::imports(&source).last();
        self.files.push(SourceFile {
            name: name.into(),
            start,
            first_line: 1 + self.text.bytes().filter(|&b| b == b'\n').count(),
            imports_end: start + imports.map_or(0, |import| import.span.end as usize),
            library: None,
        });
        self.paths.push(name.into());
        self.append(part);
        Ok(())
    }

    /// Replaces part of the linked text, without a line break on either side.
    pub(crate) fn rewrite(&mut self, range: std::ops::Range<usize>, part: &str) {
        let (from, to) = (range.len(), part.len());
        for file in self
            .files
            .iter_mut()
            .filter(|file| file.start > range.start)
        {
            file.start = file.start + to - from;
            file.imports_end = file.imports_end + to - from;
        }
        self.text.replace_range(range, part);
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

    /// What the libraries of the program offer, or its own files when it has
    /// none. `only` keeps the libraries and files with these names.
    pub fn guide(&self, only: &[String]) -> Result<String, String> {
        let libraries = self.files.iter().any(|file| file.library.is_some());
        let mut out = String::new();
        for (index, (file, path)) in self.files.iter().zip(&self.paths).enumerate() {
            if libraries && file.library.is_none() {
                continue;
            }
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let library = file.library.as_deref().unwrap_or(&stem);
            if !only.is_empty() && !only.iter().any(|name| *name == stem || name == library) {
                continue;
            }
            let end = self
                .files
                .get(index + 1)
                .map_or(self.text.len(), |next| next.start - 1);
            let text = crate::syntax::guide(&self.text[file.start..end], false)
                .map_err(|error| error.message)?;
            if !text.is_empty() {
                let name = if library == stem {
                    library.to_owned()
                } else {
                    format!("{library}, {stem}")
                };
                out += &format!("# {name}: {text}\n");
            }
        }
        Ok(out)
    }

    /// Resolved targets of the first file's import directives in editor mode.
    pub fn direct_imports(&self) -> &[(Span, PathBuf)] {
        &self.direct_imports
    }

    pub fn load(entry: impl AsRef<Path>) -> Result<Self, String> {
        Self::link(
            vec![entry.as_ref().to_owned()],
            None,
            &ImportResolver::new(entry.as_ref()),
            &mut |_, source, diagnostic| Err(render(source, diagnostic)),
        )
    }

    /// Links an editor buffer first, so its offsets stay unchanged, then the
    /// entry file of the program it belongs to. Imports the buffer cannot
    /// resolve are returned and left out; those of other files are left out.
    pub fn open(path: &Path, text: String) -> Result<(Self, Vec<Diagnostic>), String> {
        let mut paths = vec![path.to_owned()];
        let resolver = ImportResolver::new(path);
        paths.extend(entry_of(path, &resolver));
        let mut unresolved = Vec::new();
        let program = Self::link(paths, Some(text), &resolver, &mut |file, _, diagnostic| {
            if file == 0 {
                unresolved.push(diagnostic);
            }
            Ok(())
        })?;
        Ok((program, unresolved))
    }

    /// A generated program that imports nothing.
    pub(crate) fn generated(path: &Path, text: String) -> Result<Self, String> {
        Self::link(
            vec![path.to_owned()],
            Some(text),
            &ImportResolver::new(path),
            &mut |_, source, diagnostic| Err(render(source, diagnostic)),
        )
    }

    /// Breadth-first discovery gives stable declaration order without recursive I/O.
    fn link(
        mut paths: Vec<PathBuf>,
        mut first: Option<String>,
        resolver: &ImportResolver,
        unresolved: &mut dyn FnMut(usize, &Source<'_>, Diagnostic) -> Result<(), String>,
    ) -> Result<Self, String> {
        let editor = first.is_some();
        let mut direct_imports = Vec::new();
        let mut files = Vec::new();
        let mut seen: HashSet<_> = paths
            .iter()
            .filter_map(|path| canonical(path).ok())
            .collect();
        // A dependency names its files, and those they import by path.
        let mut owners: HashMap<PathBuf, std::rc::Rc<str>> = HashMap::new();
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
            for import in crate::syntax::imports(&source) {
                imports_end = start + import.span.end as usize;
                if import.builtin(&part) {
                    continue;
                }
                let resolved = resolver.resolve(&path, import, &part).and_then(|target| {
                    let key = canonical(&target)
                        .map_err(|error| format!("cannot resolve {}: {error}", target.display()))?;
                    Ok((target, key))
                });
                match resolved {
                    Ok((target, key)) => {
                        if editor && files.is_empty() {
                            direct_imports.push((import.span, key.clone()));
                        }
                        let new = seen.insert(key.clone());
                        if !import.quoted {
                            owners.insert(key, import.target(&part).into());
                        } else if new
                            && let Some(owner) =
                                canonical(&path).ok().and_then(|path| owners.get(&path))
                        {
                            owners.insert(key, owner.clone());
                        }
                        if new {
                            paths.push(target);
                        }
                    }
                    Err(error) => {
                        let diagnostic = Diagnostic::new("E208", import.span, error);
                        unresolved(files.len(), &source, diagnostic)?;
                    }
                }
            }
            files.push(SourceFile {
                name: name.into_owned(),
                start,
                first_line,
                imports_end,
                library: None,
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
        for (file, path) in files.iter_mut().zip(&paths) {
            file.library = canonical(path)
                .ok()
                .and_then(|path| owners.get(&path).cloned());
        }
        Ok(Self {
            text,
            files,
            paths,
            direct_imports,
        })
    }
}

/// The sibling that imports `path`, directly or not, and that no sibling
/// imports: the entry file of the program `path` belongs to.
fn entry_of(path: &Path, resolver: &ImportResolver) -> Option<PathBuf> {
    let path = std::path::absolute(path).ok()?;
    let module = path.canonicalize().ok()?;
    let mut siblings = HashMap::new();
    let mut importers: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    for entry in std::fs::read_dir(path.parent()?).ok()?.flatten() {
        let sibling = entry.path();
        if sibling.extension() != Some("ecs".as_ref()) || sibling == path {
            continue;
        }
        let Ok(text) = read_text(&sibling) else {
            continue;
        };
        let Ok(source) = Source::new(FILE, "", &text) else {
            continue;
        };
        let mut imports = crate::syntax::imports(&source)
            .filter(|import| !import.builtin(&text))
            .peekable();
        if imports.peek().is_none() {
            continue;
        }
        let Ok(key) = sibling.canonicalize() else {
            continue;
        };
        for import in imports {
            if let Ok(target) = resolver.resolve(&sibling, import, &text)
                && let Ok(target) = target.canonicalize()
            {
                importers.entry(target).or_default().push(key.clone());
            }
        }
        siblings.entry(key).or_insert(sibling);
    }
    let mut seen = HashSet::from([module.clone()]);
    let mut queue = vec![module.clone()];
    let mut entries = Vec::new();
    while let Some(name) = queue.pop() {
        match importers.get(&name) {
            Some(names) => {
                queue.extend(names.iter().filter(|n| seen.insert((*n).clone())).cloned())
            }
            None if name != module => entries.push(name),
            None => {}
        }
    }
    entries
        .into_iter()
        .filter_map(|entry| siblings.remove(&entry))
        .min()
}

fn read_text(path: &Path) -> Result<String, String> {
    if let Some(text) = embedded(path) {
        return Ok(text.into());
    }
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
    fn resolves_manifest_and_relative_imports_and_links_canonical_files_once() {
        let root = std::env::temp_dir().join(format!("recs-import-{}", std::process::id()));
        let game = root.join("game");
        let nested = game.join("nested");
        let lib = root.join("different-directory");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&lib).unwrap();
        let entry = game.join("main.ecs");
        let text = r#"use kit; use "./nested/level.ecs";"#;
        std::fs::write(&entry, text).unwrap();
        std::fs::write(game.join("kit.ecs"), "struct Unrelated()").unwrap();
        std::fs::write(
            root.join("recs.toml"),
            "[dependencies]\nkit = \"different-directory/start.ecs\"",
        )
        .unwrap();
        std::fs::write(nested.join("level.ecs"), r#"use "../main.ecs"; use kit;"#).unwrap();
        std::fs::write(lib.join("start.ecs"), r#"use "./shapes.ecs";"#).unwrap();
        std::fs::write(lib.join("shapes.ecs"), "struct Shape()").unwrap();
        let program = Program::load(&entry).unwrap();
        assert_eq!(program.paths().len(), 4);
        assert!(program.paths()[1].ends_with("different-directory/start.ecs"));
        let (buffer, errors) = Program::open(&entry, text.into()).unwrap();
        assert!(errors.is_empty());
        assert_eq!(buffer.direct_imports().len(), 2);

        std::fs::remove_file(root.join("recs.toml")).unwrap();
        assert!(
            Program::load(&entry)
                .err()
                .unwrap()
                .contains("requires a recs.toml")
        );
        std::fs::write(&entry, r#"use "./kit.ecs";"#).unwrap();
        assert_eq!(Program::load(&entry).unwrap().paths().len(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn private_names_stay_in_their_file() {
        let root = std::env::temp_dir().join(format!("recs-private-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
        write(
            "a.ecs",
            "private struct Cell(open: f32)\nprivate resource Var(open: Buffer<Cell> = [])\nprivate fn step() -> u32 { Var.open.push(Cell {open: 2}); return Var.open.count; }\nfn from_a() -> u32 { return step(); }",
        );
        write(
            "b.ecs",
            "private tag Cell()\nprivate resource Own(open: u32 = 5u32)\n// The dot before a name.\nprivate fn step() -> u32 { Own.open += 1; return Own.open; }\nthing { Cell }\nstruct Door(open: bool = true)\nfn from_b() -> u32 { return step(); }",
        );
        let check = |text: &str| {
            write(
                "main.ecs",
                &format!("use \"./a.ecs\";\nuse \"./b.ecs\";\n{text}"),
            );
            let program = Program::load(root.join("main.ecs")).unwrap();
            let source = program.source(FILE);
            crate::lower(&source)
                .map(|_| ())
                .map_err(|errors| format!("{errors:?}"))
        };
        check("gate { Door: {open: false} }\nprivate fn step() {}\nsystem R { step(); println(from_a() + from_b()); }").unwrap();
        for wrong in [
            "system R { step(); }",
            "x { Cell }",
            "system R { println(Var.open); }",
        ] {
            let shown = check(wrong).unwrap_err();
            assert!(
                shown.contains("E302") && shown.contains("private to its file"),
                "{shown}"
            );
        }
        let shown = check("private fn f() {}\nfn g(f: i32) {}").unwrap_err();
        assert!(shown.contains("E202"), "{shown}");
        let shown = check("private 3").unwrap_err();
        assert!(shown.contains("private applies"), "{shown}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
