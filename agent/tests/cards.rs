//! Every example of a card compiles, and every card fits its budget.
use forge::cards;
use forge::context::estimate;
use forge::world::World;
use std::path::Path;

#[test]
fn every_example_compiles() {
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("scenes/libs");
    let toml: String = std::fs::read_dir(&libraries)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .map(|name| format!("{name} = \"libs/{name}/{name}.ecs\"\n"))
        .collect();
    assert!(cards::all().len() <= 40);
    let mut wrong = Vec::new();
    for card in cards::all() {
        // These are in every request, so they count in the fixed prefix too.
        let most = if matches!(&*card.name, "arcade" | "kit") {
            1500
        } else {
            850
        };
        assert!(
            estimate(card.text) <= most,
            "{} has {} tokens",
            card.name,
            estimate(card.text)
        );
        assert!(
            card.text.starts_with("# ") && !card.words.is_empty(),
            "{}",
            card.name
        );
        for (index, code) in card.text.split("```ecs\n").skip(1).enumerate() {
            let code = code.split("```").next().unwrap();
            let folder = std::env::temp_dir().join(format!(
                "forge-card-{}-{}{index}",
                std::process::id(),
                card.name
            ));
            std::fs::create_dir_all(&folder).unwrap();
            std::os::unix::fs::symlink(&libraries, folder.join("libs")).unwrap();
            std::fs::write(
                folder.join("recs.toml"),
                format!("[game]\nid = \"forge.card\"\n[dependencies]\n{toml}"),
            )
            .unwrap();
            let engine = if code.starts_with("use ") {
                ""
            } else {
                "use engine;\n"
            };
            std::fs::write(folder.join("main.ecs"), format!("{engine}{code}")).unwrap();
            let world = World::load(&folder);
            for error in &world.errors {
                wrong.push(format!(
                    "{}: {} | {} {}",
                    card.name, error["message"], error["at"]["text"], error["help"]
                ));
            }
            let _ = std::fs::remove_dir_all(folder);
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
