//! Editor contracts: completion context, positions, rename, formatting and
//! diagnostics. Each case marks the cursor with `§`.

use lsp_types::{CompletionItem, CompletionTextEdit, Position, TextEdit};
use recs_lsp::model::Span;
use recs_lsp::nav::{self, Destination};
use recs_lsp::text::{Encoding, Lines};
use recs_lsp::{actions, complete, diagnostics, hover, index, tokens};

const PRELUDE: &str = "\
struct Health(value: u32 = 100)
struct Position(x: f32, y: f32)
struct Velocity(x: f32, y: f32)
tag Enemy()
event Hit(target: entity, damage: u32)
enum GameState { Menu, Playing }
resource Game(state: GameState = Menu)
on enter Game.state.Playing { }
prefab Monster { Health: {50} Enemy }
player { Health: {100u32} }
query Movable(pos: Position, vel: Velocity, !Enemy)
resource Match(score: u32 = 0)
fn capped(hp: u32, damage: u32) -> u32 {
    return min(hp, damage);
}
";

fn completions(case: &str, snippets: bool) -> Vec<CompletionItem> {
    let source = format!("{PRELUDE}{case}");
    source_completions(&source, snippets)
}

fn source_completions(source: &str, snippets: bool) -> Vec<CompletionItem> {
    let offset = source.find('§').expect("cursor") as u32;
    let text = source.replacen('§', "", 1);
    let lines = Lines::new(&text, Encoding::Utf16);
    complete::complete(&complete::Request {
        text: &text,
        offset,
        lines: &lines,
        snippets,
        path: None,
    })
}

#[test]
fn import_completion_and_definitions_follow_manifest_and_relative_paths() {
    let root = std::env::temp_dir().join(format!("recs-lsp-imports-{}", std::process::id()));
    let game = root.join("game");
    let entry = game.join("main.ecs");
    let library = root.join("shared physics.ecs");
    let rules = game.join("sub/règles.ecs");
    std::fs::create_dir_all(rules.parent().unwrap()).unwrap();
    std::fs::write(&entry, "").unwrap();
    std::fs::write(&library, "struct Library()").unwrap();
    std::fs::write(&rules, "struct Rules()").unwrap();
    std::fs::write(
        root.join("recs.toml"),
        "[dependencies]\nphysics = \"shared physics.ecs\"",
    )
    .unwrap();

    let items = |source: &str| {
        let offset = source.find('§').unwrap() as u32;
        let text = source.replace('§', "");
        let lines = Lines::new(&text, Encoding::Utf16);
        complete::complete(&complete::Request {
            text: &text,
            offset,
            lines: &lines,
            snippets: false,
            path: Some(&entry),
        })
    };
    for (source, label, expected) in [
        ("use ph§ysics;", "physics", "physics"),
        ("use §;", "physics", "physics"),
        ("use §", "./sub/", "\"./sub/"),
        (
            "use \"./sub/rè§gles.ecs\";",
            "./sub/règles.ecs",
            "\"./sub/règles.ecs\"",
        ),
        (
            "use \"./sub/rè§",
            "./sub/règles.ecs",
            "\"./sub/règles.ecs\";",
        ),
        (
            "use \"../sha§",
            "../shared physics.ecs",
            "\"../shared physics.ecs\";",
        ),
    ] {
        let item = items(source)
            .into_iter()
            .find(|item| item.label == label)
            .unwrap_or_else(|| panic!("missing {label} for {source}"));
        assert_eq!(edit(&item, source).new_text, expected);
        if label.contains('/') {
            assert_eq!(
                item.filter_text.as_deref(),
                Some(expected.trim_end_matches(';'))
            );
        }
    }
    assert!(items("use physics;\nuse ph§").is_empty());
    assert!(
        items("struct Scene()\nuse ph§")
            .iter()
            .all(|item| item.label != "physics")
    );
    assert!(items("struct Scene()\nmut s = \"./sub/rè§\";").is_empty());

    let source = "use physics;\nuse \"./sub/règles.ecs\";";
    let ix = index::build(Some(&entry), source, None);
    for (target, path) in [("physics", library), ("règles", rules)] {
        let destination = nav::definition(&ix, source.find(target).unwrap() as u32);
        assert!(matches!(destination, Some(Destination::Import(file, _)) if file == path));
    }

    std::fs::remove_file(root.join("recs.toml")).unwrap();
    assert!(items("use ph§").is_empty());
    assert!(
        items("use \"./sub/rè§")
            .iter()
            .any(|item| item.label == "./sub/règles.ecs")
    );
    std::fs::remove_dir_all(root).unwrap();
}

fn labels(case: &str) -> Vec<String> {
    completions(case, true)
        .into_iter()
        .map(|item| item.label)
        .collect()
}

fn top(case: &str, count: usize) -> Vec<String> {
    labels(case).into_iter().take(count).collect()
}

fn edit<'a>(item: &'a CompletionItem, case: &str) -> &'a TextEdit {
    let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
        panic!("missing completion edit for {case}");
    };
    edit
}

fn text_at(text: &str, span: Span) -> &str {
    &text[span.start as usize..span.end as usize]
}

#[test]
fn completion_follows_role_expected_type_and_incomplete_code() {
    for (role, case, expected) in [
        (
            "query binding member",
            "system A {\n    for pos, vel in Movable {\n        pos.§\n    }\n}\n",
            &["x", "y"][..],
        ),
        (
            "grouped access member",
            "system A { if let hp, &pos = player[Health, Position] { pos.§ } }",
            &["x", "y"],
        ),
        (
            "record field without `;`",
            "system A {\n    let p = Position { § }\n}\n",
            &["x:", "y:"],
        ),
        (
            "event field",
            "on Hit(hit) {\n    let d = hit.§\n}\n",
            &["target", "damage"],
        ),
        (
            "unused clauses in order",
            "system B every 16ms § {\n}\n",
            &["when", "after", "before"],
        ),
        ("handler binding", "on Hit(§)\n", &["hit"]),
        ("prefab after `entity :`", "player2 : §\n", &["Monster"]),
        (
            "u32 argument",
            "system A {\n    emit Hit {player, §\n}\n",
            &["Match.score"],
        ),
        ("keyword at eof", "s§", &["system"]),
        ("tag keyword at eof", "t§", &["tag"]),
        (
            "member at eof",
            "system A for (pos: Position) {\n    pos.x§",
            &["x"],
        ),
        (
            "local member at eof",
            "system A {\n    let hp = Health { 1 };\n    hp.v§",
            &["value"],
        ),
    ] {
        assert_eq!(top(case, expected.len()), expected, "{role}");
    }
    assert!(
        labels("system A { let e = sp§")
            .iter()
            .any(|l| l == "spawn"),
        "expression keyword"
    );
    assert!(
        labels("system A { let e = spawn { He§")
            .iter()
            .any(|l| l.starts_with("Health")),
        "spawn component"
    );
    let engine = labels("use engine;\nsystem A { let e = § }");
    assert!(engine.iter().any(|l| l == "sqrt"), "{engine:?}");
    assert!(
        !engine.iter().any(|l| l.starts_with(['+', '-', '*', '/'])),
        "operators: {engine:?}"
    );
    assert!(labels("// s§").is_empty(), "line comment");
    assert!(
        labels("/* // */ s§").iter().any(|l| l == "system"),
        "closed block comment"
    );
    // A condition expects bool: state variants rank before the u32 global.
    let condition = top("system A {\n    if § {\n    }\n}\n", 4);
    assert!(
        condition
            .iter()
            .any(|l| l == "Game.state == Playing" || l == "Playing"),
        "{condition:?}"
    );
    assert!(!condition.iter().any(|l| l == "score"), "{condition:?}");
}

#[test]
fn semantic_tokens_and_hints_follow_name_resolution() {
    let text = "const limit = 3;\nsystem A { let n = limit; }\n";
    let ix = index::build(None, text, None);
    let lines = Lines::new(text, Encoding::Utf16);
    let legend = tokens::legend();
    let kinds: Vec<(&str, u32)> = tokens::encode(&ix, text, &lines, None)
        .iter()
        .map(|t| {
            (
                legend.token_types[t.token_type as usize].as_str(),
                t.token_modifiers_bitset,
            )
        })
        .collect();
    // `limit` (declaration, readonly, static), `A`, `n` (declaration, readonly), `limit`.
    assert_eq!(
        kinds,
        [
            ("variable", 0b111),
            ("method", 0b1),
            ("variable", 0b11),
            ("variable", 0b110)
        ]
    );

    // Engine calls are default-library functions; only source bindings get hints.
    let demo = include_str!("../../examples/cube-demo.ecs");
    let text = format!("{demo}\nfn unused(button: u16) {{}}\n");
    let ix = index::build(None, &text, None);
    let lines = Lines::new(&text, Encoding::Utf16);
    let uri = "file:///cube-demo.ecs".parse().unwrap();
    let diagnostics = diagnostics::convert(&uri, &text, &lines, &ix, &diagnostics::compile(&text));
    let unused: Vec<_> = diagnostics
        .iter()
        .filter(|d| d.message.contains("`button` is never used"))
        .collect();
    assert_eq!(unused.len(), 1);
    let button = text.rfind("button").unwrap() as u32;
    assert_eq!(
        unused[0].range,
        lines.range(&text, Span::new(button, button + 6))
    );
    assert!(diagnostics.iter().all(|d| d.range.start.line > 0));

    let mut at = Position::default();
    let mut calls = Vec::new();
    for token in tokens::encode(&ix, &text, &lines, None) {
        at.line += token.delta_line;
        at.character = if token.delta_line == 0 {
            at.character + token.delta_start
        } else {
            token.delta_start
        };
        assert!(at.line > 0);
        let start = lines.offset(&text, at) as usize;
        let name = &text[start..start + token.length as usize];
        if matches!(name, "rotation_euler" | "key_down") {
            assert_eq!(
                tokens::TYPES[token.token_type as usize],
                lsp_types::SemanticTokenType::FUNCTION
            );
            assert_eq!(token.token_modifiers_bitset, 0b1000);
            calls.push(name);
        }
    }
    for name in ["rotation_euler", "key_down"] {
        assert_eq!(
            calls.iter().filter(|&&call| call == name).count(),
            text.matches(&format!("{name}(")).count()
        );
    }
    let rotate = text.find("rotation_euler").unwrap() as u32;
    assert!(
        hover::hover(&ix, &text, rotate)
            .unwrap()
            .markdown
            .contains("fn rotation_euler(pitch: f32, yaw: f32, roll: f32) -> Quat")
    );
    assert!(nav::prepare_rename(&ix, rotate).is_none());
    // The comments of the libraries document their declarations.
    for name in [
        "ContactShadow",
        "ParticleShelter",
        "scene_wheel",
        "Material",
    ] {
        assert!(recs_lsp::docs::library(name).is_some(), "{name}");
    }
}

#[test]
fn line_index_round_trips_utf16_and_tracks_incremental_edits() {
    let text = "// é😀\nmut score = 1;\nsystem A { score += 1; }\n";
    let lines = Lines::new(text, Encoding::Utf16);
    // `é` is one UTF-16 unit and `😀` two: the line has 3 + 3 + 1 units.
    assert_eq!(
        lines.position(text, text.find('\n').unwrap() as u32),
        Position::new(0, 6)
    );
    let offset = text.rfind("score").unwrap() as u32;
    let position = lines.position(text, offset);
    assert_eq!(position, Position::new(2, 11));
    assert_eq!(lines.offset(text, position), offset);

    for encoding in [Encoding::Utf8, Encoding::Utf16] {
        let mut text = "first\r\nα😀 second\nthird\n".to_owned();
        let mut lines = Lines::new(&text, encoding);
        for (start, end, replacement) in [
            (Position::new(0, 5), Position::new(1, 0), "\n// new\r\n"),
            (Position::new(1, 0), Position::new(2, 0), ""),
            (Position::new(1, 0), Position::new(1, 0), "🚀\n"),
            (Position::new(4, 0), Position::new(4, 0), "end"),
        ] {
            lines.apply(&mut text, lsp_types::Range::new(start, end), replacement);
            let rebuilt = Lines::new(&text, encoding);
            assert_eq!(lines.line_count(), rebuilt.line_count());
            for byte in 0..=text.len() as u32 {
                assert_eq!(lines.position(&text, byte), rebuilt.position(&text, byte));
            }
        }
    }
}

#[test]
fn hover_rename_and_definitions_resolve_source_declarations() {
    let text = "// Health of an entity.\nstruct Health(value: u32 = 100)\nresource Stats(ratio: f32 = 1.5)\nsystem A { Stats.ratio += 1.0; }\n";
    let ix = index::build(None, text, None);
    let declaration = hover::hover(&ix, text, text.find("Health(").unwrap() as u32).unwrap();
    assert!(
        declaration
            .markdown
            .contains("struct Health(value: u32 = 100)")
    );
    assert!(declaration.markdown.contains("Health of an entity."));
    let global = hover::hover(&ix, text, text.rfind("ratio").unwrap() as u32).unwrap();
    assert!(
        global.markdown.contains("ratio: f32"),
        "{}",
        global.markdown
    );

    let text = "struct Health(value: u32)\nevent Hit(damage: u32)\nsystem A { for hp: Health { hp.value += 1; } }\n";
    let ix = index::build(None, text, None);
    let at = text.find("Health").unwrap() as u32;
    assert!(matches!(
        nav::rename(&ix, at, "Hit"),
        Err(nav::RenameError::Conflict(_))
    ));
    assert!(matches!(
        nav::rename(&ix, at, "system"),
        Err(nav::RenameError::Invalid(_))
    ));
    let spans = nav::rename(&ix, at, "Life").ok().unwrap();
    let renamed: Vec<&str> = spans.iter().map(|&s| text_at(text, s)).collect();
    assert_eq!(renamed, ["Health", "Health"]);

    // Prefab arguments and exposed properties link to their declarations.
    let text = "
struct Width(value: u32)
prefab Panel(span: u32 = 3) {
    Width: {span}
    expose Width.value as width
}
panel : Panel(span: 4) { width: 5 }
";
    let ix = index::build(None, text, None);
    for (usage, declaration, uses) in [
        ("span: 4", "span: u32", 3),
        ("width: 5", "width\n", 2),
        ("span}", "span: u32", 3),
    ] {
        let start = text.find(usage).unwrap() as u32;
        let expected = text.find(declaration).unwrap() as u32;
        assert!(
            matches!(nav::definition(&ix, start), Some(Destination::Source(span)) if span.start == expected),
            "{usage}"
        );
        assert_eq!(nav::occurrences(&ix, start).len(), uses, "{usage}");
    }
}

#[test]
fn formatting_reindents_by_bracket_depth_and_keeps_strings() {
    let text = "system A {\nlet s = \"a\n   b\";   \n        if true {\n/* x\n  y */ print(s); // a /*\n  }\n}\n";
    let mut formatted = text.to_owned();
    for (span, new) in actions::format(text, "    ").into_iter().rev() {
        formatted.replace_range(span.start as usize..span.end as usize, &new);
    }
    assert_eq!(
        formatted,
        "system A {\n    let s = \"a\n   b\";\n    if true {\n        /* x\n  y */ print(s); // a /*\n    }\n}\n"
    );
}

#[test]
fn diagnostics_keep_compiler_codes_and_quick_fixes_suggest_names() {
    let text = "system A {\n    let x = missing;\n}\n";
    let error = diagnostics::compile(text)
        .into_iter()
        .find(|d| d.code == "E302")
        .expect("unknown name");
    assert_eq!(
        &text[error.primary.start as usize..error.primary.end as usize],
        "missing"
    );

    let text = "fn f(hp: u32, damage: u32) -> u32 {\n    return mni(hp, damage);\n}\n";
    let ix = index::build(None, text, None);
    let at = text.find("mni").unwrap() as u32;
    let titles: Vec<String> = actions::fixes(&ix, text, Span::new(at, at + 3))
        .into_iter()
        .map(|f| f.title)
        .collect();
    assert_eq!(
        titles,
        [
            "Replace with `min`",
            "Declare `fn mni(hp: u32, damage: u32)`"
        ]
    );
}

#[test]
fn meshes_complete_parts_and_their_properties() {
    let labels = |case: &str| -> Vec<String> {
        source_completions(case, true)
            .into_iter()
            .map(|item| item.label)
            .collect()
    };
    let parts = labels("use engine;\nmesh Arm { Cube {} }\nmesh Lamp { Cube {} L§ }");
    assert!(parts.iter().any(|label| label == "Lathe"), "{parts:?}");
    let parts = labels("use engine;\nmesh Arm { Cube {} }\nmesh Lamp { Cube {} A§ }");
    assert!(parts.iter().any(|label| label == "Arm"), "{parts:?}");
    let own = labels("use engine;\nmesh Lamp { Extrude { depth: 1 be§ } }");
    assert!(own.iter().any(|label| label == "bevel:"), "{own:?}");
    let keyword = labels("use engine;\nme§");
    assert!(keyword.iter().any(|label| label == "mesh"), "{keyword:?}");
    let source =
        "use engine;\nsurface Moss(tint: Color = #808080) { return Material {color: tint}; }\n";
    let keyword = labels("use engine;\nsur§");
    assert!(
        keyword.iter().any(|label| label == "surface"),
        "{keyword:?}"
    );
    let component = labels(&format!("{source}Cube {{ Mo§ }}"));
    assert!(
        component.iter().any(|label| label.starts_with("Moss")),
        "{component:?}"
    );
    let part = labels(&format!("{source}mesh Rock {{ Cube {{ Mo§ }} }}"));
    assert!(
        part.iter().any(|label| label.starts_with("Moss")),
        "{part:?}"
    );
    let inside = labels("use engine;\nsurface Moss() { let near = p.po§; return Material {}; }");
    assert!(inside.iter().any(|label| label == "position"), "{inside:?}");
}
