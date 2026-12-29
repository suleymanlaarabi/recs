//! New games, from a template and the libraries inside the binary.
use crate::draft::write;
use crate::files::{LIBRARIES, TEMPLATES};
use std::path::Path;

/// Name of the template, in the order of the interface.
pub const KINDS: [&str; 3] = ["topview", "firstperson", "empty"];

/// Create a game in an empty or new folder.
pub fn create(folder: &Path, template: &str, title: &str) -> Result<(), String> {
    let used = std::fs::read_dir(folder).is_ok_and(|mut entries| entries.next().is_some());
    if used {
        return Err(format!("{} is not empty: choose a new folder", folder.display()));
    }
    let prefix = format!("{template}/");
    let files: Vec<_> = TEMPLATES.iter().filter_map(|(name, text)| Some((name.strip_prefix(&prefix)?, *text))).collect();
    if files.is_empty() {
        return Err(format!("there is no template `{template}`: {}", KINDS.join(", ")));
    }
    let bad = |e: std::io::Error| format!("cannot create the game: {e}");
    let id: String = title.chars().filter_map(|c| c.is_ascii_alphanumeric().then(|| c.to_ascii_lowercase())).take(60).collect();
    let id = if id.is_empty() { "game".into() } else { id };
    let shown: String = title.chars().filter(|c| !matches!(c, '"' | '\\' | '{' | '}') && !c.is_control()).collect();
    for (name, text) in files {
        let mut text = text.replace(&format!("forge.{template}"), &format!("forge.{id}"));
        if name == crate::world::ENTRY
            && let Some((before, rest)) = text.clone().split_once("title: \"")
            && let Some((_, after)) = rest.split_once('"')
        {
            text = format!("{before}title: \"{shown}\"{after}");
        }
        write(&folder.join(name), text.as_bytes()).map_err(bad)?;
    }
    for (name, text) in LIBRARIES.iter().filter(|(name, _)| name.ends_with(".ecs")) {
        write(&folder.join("libs").join(name), text.as_bytes()).map_err(bad)?;
    }
    Ok(())
}
