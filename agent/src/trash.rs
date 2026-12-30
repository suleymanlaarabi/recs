//! The trash of the desktop, so that a deleted game can come back. Follows the
//! FreeDesktop specification: the file manager of the user sees the game too.
use std::ffi::OsStr;
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

/// Something in the trash, and where it was.
#[derive(Clone, Debug)]
pub struct Trashed {
    pub from: PathBuf,
    place: PathBuf,
    note: PathBuf,
}

fn device(path: &Path) -> Option<u64> {
    path.ancestors()
        .find_map(|path| path.metadata().ok())
        .map(|data| data.dev())
}

/// The trash on the disk of this file, and what its notes are relative to: a
/// move inside a disk is immediate and never half done.
fn folder(path: &Path) -> (PathBuf, PathBuf) {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|data| data.is_absolute());
    let home = data
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        })
        .join("Trash");
    let disk = path.parent().and_then(device);
    if device(&home) == disk {
        return (home, "/".into());
    }
    let top = path
        .ancestors()
        .skip(1)
        .take_while(|parent| device(parent) == disk)
        .last()
        .unwrap_or(Path::new("/"));
    // SAFETY: it only reads the user of the process.
    (
        top.join(format!(".Trash-{}", unsafe { libc::getuid() })),
        top.into(),
    )
}

fn escaped(path: &Path) -> String {
    path.as_os_str()
        .as_bytes()
        .iter()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                char::from(*byte).to_string()
            }
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

fn now() -> String {
    // SAFETY: both calls only write in these values.
    let date = unsafe {
        let time = libc::time(std::ptr::null_mut());
        let mut date: libc::tm = std::mem::zeroed();
        libc::localtime_r(&time, &mut date);
        date
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        date.tm_year + 1900,
        date.tm_mon + 1,
        date.tm_mday,
        date.tm_hour,
        date.tm_min,
        date.tm_sec
    )
}

pub fn put(path: &Path) -> std::io::Result<Trashed> {
    let (trash, top) = folder(path);
    for part in ["files", "info"] {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(trash.join(part))?;
    }
    let shown = if top == Path::new("/") {
        path
    } else {
        path.strip_prefix(&top).unwrap_or(path)
    };
    let text = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        escaped(shown),
        now()
    );
    let base = path.file_name().unwrap_or(OsStr::new("game")).to_owned();
    for number in 1.. {
        let mut name = base.clone();
        if number > 1 {
            name.push(format!(".{number}"));
        }
        let place = trash.join("files").join(&name);
        name.push(".trashinfo");
        let note = trash.join("info").join(name);
        // The note reserves the name.
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&note)
        {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            file => file?,
        };
        if place.symlink_metadata().is_ok() {
            std::fs::remove_file(&note)?;
            continue;
        }
        if let Err(e) = file
            .write_all(text.as_bytes())
            .and_then(|()| std::fs::rename(path, &place))
        {
            let _ = std::fs::remove_file(&note);
            return Err(e);
        }
        return Ok(Trashed {
            from: path.into(),
            place,
            note,
        });
    }
    unreachable!("a free name always exists")
}

impl Trashed {
    /// Put it back where it was, never over something else.
    pub fn restore(&self) -> std::io::Result<()> {
        if self.from.symlink_metadata().is_ok() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} exists again", self.from.display()),
            ));
        }
        std::fs::rename(&self.place, &self.from)?;
        let _ = std::fs::remove_file(&self.note);
        Ok(())
    }
}
