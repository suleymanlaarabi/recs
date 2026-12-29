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
    supply(folder).map_err(bad)
}

/// Give a game the libraries that it lacks. Those it has never change.
pub fn supply(game: &Path) -> std::io::Result<()> {
    let manifest = game.join("recs.toml");
    let mut text = std::fs::read_to_string(&manifest)?;
    let known: Vec<_> = crate::tools::edit::dependencies(game).into_iter().map(|(name, _)| name).collect();
    let mut lines = String::new();
    for library in LIBRARIES.iter().filter_map(|(name, _)| name.strip_suffix(".ecs")).filter_map(|name| name.split_once('/')).filter(|(folder, file)| folder == file).map(|(folder, _)| folder) {
        let folder = game.join("libs").join(library);
        if !known.iter().any(|name| name == library) {
            lines += &format!("{library} = \"libs/{library}/{library}.ecs\"\n");
        }
        if !folder.exists() {
            let prefix = format!("{library}/");
            for (name, bytes) in LIBRARIES.iter().filter(|(name, _)| name.starts_with(&prefix) && !name.ends_with(".md")) {
                write(&game.join("libs").join(name), bytes)?;
            }
        }
    }
    if !lines.is_empty() && let Some(at) = text.find("[dependencies]\n") {
        text.insert_str(at + "[dependencies]\n".len(), &lines);
        write(&manifest, text.as_bytes())?;
    }
    Ok(())
}
