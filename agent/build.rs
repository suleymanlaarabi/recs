//! Embed the cards, the start of a game and the libraries.
use std::fmt::Write as _;
use std::path::Path;

fn walk(folder: &Path, root: &Path, out: &mut Vec<(String, String)>) {
    println!("cargo::rerun-if-changed={}", folder.display());
    let mut paths: Vec<_> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            walk(&path, root, out);
        } else if path.extension().is_some_and(|ext| {
            ["md", "ecs", "toml", "play", "wav"]
                .iter()
                .any(|kept| ext == *kept)
        }) {
            let name = path.strip_prefix(root).unwrap().display().to_string();
            out.push((name, path.canonicalize().unwrap().display().to_string()));
        }
    }
}

fn main() {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = Path::new(&root);
    let mut code = String::new();
    for (name, folder) in [
        ("CARDS", "cards"),
        ("TEMPLATE", "template"),
        ("LIBRARIES", "../scenes/libs"),
    ] {
        let folder = root.join(folder);
        let mut files = Vec::new();
        walk(&folder, &folder, &mut files);
        // Libraries hold sounds too.
        let (kind, include) = if name == "LIBRARIES" {
            ("[u8]", "include_bytes")
        } else {
            ("str", "include_str")
        };
        writeln!(code, "pub static {name}: &[(&str, &{kind})] = &[").unwrap();
        for (name, path) in files {
            writeln!(code, "    ({name:?}, {include}!({path:?})),").unwrap();
        }
        writeln!(code, "];").unwrap();
    }
    std::fs::write(
        Path::new(&std::env::var("OUT_DIR").unwrap()).join("files.rs"),
        code,
    )
    .unwrap();
}
