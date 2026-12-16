//! Prepared engine objects and executables for `recs run`.
//!
//! An entry's name is a hash of everything that determines its contents, so
//! entries are never stale. A full cache drops its least recently used entry.
use std::fs::{self, DirBuilder, File};
use std::hash::{Hash, Hasher};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const ENTRIES: usize = 64;

pub(super) struct Cache(PathBuf);

impl Cache {
    /// Use the user's cache directory. Return `None` when it is unavailable.
    pub fn open() -> Option<Self> {
        let absolute = |name| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let root = absolute("XDG_CACHE_HOME")
            .or_else(|| absolute("HOME").map(|home| home.join(".cache")))?
            .join("recs");
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)
            .ok()?;
        Some(Self(root))
    }

    pub fn directory(&self) -> &Path {
        &self.0
    }

    /// Return an existing entry and mark it as recently used.
    pub fn get(&self, name: &str) -> Option<PathBuf> {
        let path = self.0.join(name);
        let file = File::open(&path).ok()?;
        let _ = file.set_modified(SystemTime::now());
        Some(path)
    }

    /// Publish a complete file from this cache's staging area.
    pub fn insert(&self, name: &str, staged: &Path) -> io::Result<PathBuf> {
        let path = self.0.join(name);
        fs::rename(staged, &path)?;
        self.evict();
        Ok(path)
    }

    fn evict(&self) {
        let Ok(entries) = fs::read_dir(&self.0) else {
            return;
        };
        let mut files: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                let data = entry.metadata().ok().filter(fs::Metadata::is_file)?;
                Some((data.modified().ok()?, entry.path()))
            })
            .collect();
        if files.len() > ENTRIES {
            files.sort();
            for (_, path) in &files[..files.len() - ENTRIES] {
                let _ = fs::remove_file(path);
            }
        }
    }
}

/// Hash ordered parts to 128 bits.
pub(super) fn key(parts: &[&[u8]]) -> String {
    let hash = |seed: u64| {
        let mut state = std::hash::DefaultHasher::new();
        seed.hash(&mut state);
        for part in parts {
            part.hash(&mut state);
        }
        state.finish()
    };
    format!("{:016x}{:016x}", hash(0), hash(1))
}

/// Find an executable on `PATH` without starting it.
fn find(name: &str) -> Option<(PathBuf, fs::Metadata)> {
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|directory| {
        let path = directory.join(name);
        let data = fs::metadata(&path).ok()?;
        (data.is_file() && data.mode() & 0o111 != 0).then_some((path, data))
    })
}

/// Identify the GCC that `PATH` selects.
pub(super) fn compiler() -> Option<Vec<u8>> {
    let (path, data) = find("gcc")?;
    let mut identity = path.into_os_string().into_encoded_bytes();
    for number in [
        data.mtime(),
        data.mtime_nsec(),
        data.ino() as i64,
        data.size() as i64,
    ] {
        identity.extend(number.to_le_bytes());
    }
    Some(identity)
}

/// Select a faster linker than the default one when it is installed.
pub(super) fn linker() -> Option<&'static str> {
    [("ld.lld", "-fuse-ld=lld"), ("ld.mold", "-fuse-ld=mold")]
        .into_iter()
        .find_map(|(name, flag)| find(name).map(|_| flag))
}
