//! Resolves `use`: relative files, the standard library and the dependencies of
//! `recs.toml`.
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::syntax::Import;

/// The files of `use std;`, inside the compiler.
/// The first one imports the others.
pub const STD: [(&str, &str); 4] = [
    ("<std>/std.ecs", include_str!("../../std/std.ecs")),
    ("<std>/motion.ecs", include_str!("../../std/motion.ecs")),
    ("<std>/order.ecs", include_str!("../../std/order.ecs")),
    ("<std>/time.ecs", include_str!("../../std/time.ecs")),
];

/// The text of a file that the compiler holds.
pub fn embedded(path: &Path) -> Option<&'static str> {
    STD.iter()
        .find(|(name, _)| Path::new(name) == path)
        .map(|&(_, text)| text)
}

/// The file that a path leads to, the same for every way to write it.
pub(super) fn canonical(path: &Path) -> io::Result<PathBuf> {
    match embedded(path) {
        Some(_) => Ok(path.to_owned()),
        None => path.canonicalize(),
    }
}

/// Resolves imports for one entry point. File-only programs never load a manifest.
pub struct ImportResolver {
    entry: PathBuf,
    manifest: OnceCell<Result<Option<Manifest>, String>>,
}

struct Manifest {
    path: PathBuf,
    game_id: Option<String>,
    dependencies: BTreeMap<String, PathBuf>,
}

impl ImportResolver {
    pub fn new(entry: &Path) -> Self {
        Self {
            entry: entry.to_owned(),
            manifest: OnceCell::new(),
        }
    }

    fn manifest(&self) -> Result<Option<&Manifest>, &str> {
        self.manifest
            .get_or_init(|| Manifest::find(&self.entry))
            .as_ref()
            .map(Option::as_ref)
            .map_err(String::as_str)
    }

    pub fn game_id(&self) -> Result<Option<&str>, &str> {
        Ok(self.manifest()?.and_then(|m| m.game_id.as_deref()))
    }

    pub fn dependencies(&self) -> Result<impl Iterator<Item = (&str, &Path)>, &str> {
        Ok(self.manifest()?.into_iter().flat_map(|manifest| {
            manifest
                .dependencies
                .iter()
                .map(|(name, path)| (name.as_str(), path.as_path()))
        }))
    }

    pub fn resolve(&self, importer: &Path, import: Import, text: &str) -> Result<PathBuf, String> {
        let target = import.target(text);
        if import.quoted {
            let target = decode_import_path(target).ok_or("invalid escape in import path")?;
            let path = Path::new(target.as_ref());
            if !relative_ecs(path) {
                return Err("expected a relative path to an .ecs file".into());
            }
            let path = path.strip_prefix(".").unwrap_or(path);
            return Ok(importer.with_file_name(path));
        }
        if target == "std" {
            return Ok(STD[0].0.into());
        }
        let manifest = self.manifest()?.ok_or_else(|| {
            format!("dependency `{target}` requires a recs.toml with a [dependencies] entry")
        })?;
        manifest.dependencies.get(target).cloned().ok_or_else(|| {
            format!(
                "dependency `{target}` is missing from [dependencies] in {}",
                manifest.path.display()
            )
        })
    }
}

impl Manifest {
    fn find(entry: &Path) -> Result<Option<Self>, String> {
        let absolute = std::path::absolute(entry).map_err(|error| error.to_string())?;
        let dir = absolute.parent().ok_or("entry has no parent directory")?;
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_owned());
        for dir in dir.ancestors() {
            let path = dir.join("recs.toml");
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
            };
            let table: toml::Table = toml::from_str(&text)
                .map_err(|error| format!("invalid {}: {error}", path.display()))?;
            let mut dependencies = BTreeMap::new();
            if let Some(value) = table.get("dependencies") {
                let table = value.as_table().ok_or_else(|| {
                    format!("expected a [dependencies] table in {}", path.display())
                })?;
                for (name, value) in table {
                    let target = value
                        .as_str()
                        .map(Path::new)
                        .filter(|path| relative_ecs(path));
                    if !identifier(name)
                        || matches!(name.as_str(), "engine" | "ui" | "persist" | "std")
                        || target.is_none()
                    {
                        return Err(format!(
                            "invalid dependency `{name}` in {}: expected a non-reserved identifier and a relative .ecs path",
                            path.display()
                        ));
                    }
                    dependencies.insert(name.clone(), dir.join(target.unwrap()));
                }
            }
            let game_id = table
                .get("game")
                .and_then(|t| t.get("id"))
                .map(|v| v.as_str().unwrap_or("").to_owned());
            return Ok(Some(Self {
                path,
                dependencies,
                game_id,
            }));
        }
        Ok(None)
    }
}

fn identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && crate::syntax::is_name(name)
}

fn relative_ecs(path: &Path) -> bool {
    path.is_relative() && path.extension().is_some_and(|ext| ext == "ecs")
}

/// Decode string escapes without allocating for ordinary import paths.
pub fn decode_import_path(text: &str) -> Option<Cow<'_, str>> {
    if !text.contains('\\') {
        return Some(Cow::Borrowed(text));
    }
    let mut decoded = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'\\' {
            crate::syntax::escape(bytes.next()?)?
        } else {
            byte
        });
    }
    String::from_utf8(decoded).ok().map(Cow::Owned)
}
