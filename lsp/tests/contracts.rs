//! Editor contracts: completion context, positions, rename, formatting and
//! diagnostics. Each case marks the cursor with `§`.

use lsp_types::{CompletionItem, CompletionTextEdit, InsertTextFormat, Position, TextEdit};
use recs_lsp::model::Span;
use recs_lsp::nav::{self, Destination};
use recs_lsp::text::{Encoding, Lines};
use recs_lsp::{actions, complete, diagnostics, hints, hover, index, tokens};

const PRELUDE: &str = "\
struct Health(value: u32 = 100)
struct Position(x: f32, y: f32)
struct Velocity(x: f32, y: f32)
tag Enemy()
event Hit(target: entity, damage: u32)
state Game { Menu, Playing }
prefab Monster { Health: {50} Enemy }
player { Health: {100u32} }
query Movable(pos: Position, vel: Velocity, !Enemy)
mut score: u32 = 0;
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
            "system A {\n    emit Hit(player, §\n}\n",
            &["score"],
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
            .any(|l| l == "Game.Playing" || l == "Playing"),
        "{condition:?}"
    );
    assert!(!condition.iter().any(|l| l == "score"), "{condition:?}");
}

#[test]
fn completion_edits_replace_the_typed_word() {
    // `use engine;` completes as a whole directive and ranks first.
    for (case, label, insert, replaced) in [
        ("u§", "use", "use engine;", 1),
        ("use §", "engine", "engine;", 0),
        ("use en§", "engine", "engine;", 2),
        ("use en§gine;", "engine", "engine", 6),
    ] {
        let item = completions(case, false).into_iter().next().unwrap();
        assert_eq!(item.label, label, "{case}");
        let edit = edit(&item, case);
        assert_eq!(edit.new_text, insert, "{case}");
        assert_eq!(
            edit.range.end.character - edit.range.start.character,
            replaced,
            "{case}"
        );
    }
    // Local modules may follow `use engine;`, but only in the import block.
    let item = source_completions("use engine;\nu§", false)
        .into_iter()
        .find(|item| item.label == "use");
    assert_eq!(
        item.map(|item| edit(&item, "use").new_text.clone())
            .as_deref(),
        Some("use "),
        "after the engine import"
    );
    let items = source_completions("use engine;\nscreen {}\nu§", false);
    assert!(
        items.iter().all(|item| item.label != "use"),
        "after a declaration"
    );
    assert!(
        labels("system A { let use = 0; use §")
            .iter()
            .all(|l| l != "engine"),
        "`use` as a local"
    );

    // Component access places the cursor after the closing bracket.
    for (access, replaced, insert, snippets) in [
        ("player[§];", 1, "Health]$0", true),
        ("player[He§ ];", 4, "Health ]$0", true),
        ("player[He§alth];", 7, "Health]$0", true),
        ("player[He§;", 2, "Health]$0", true),
        ("player[§\n    ];", 0, "Health", true),
        ("player[§];", 0, "Health", false),
    ] {
        let case = format!("system A {{\n    let hp = {access}\n}}\n");
        let item = completions(&case, snippets)
            .into_iter()
            .find(|item| item.label == "Health")
            .expect(access);
        let format = if insert.ends_with("$0") {
            InsertTextFormat::SNIPPET
        } else {
            InsertTextFormat::PLAIN_TEXT
        };
        assert_eq!(item.insert_text_format, Some(format), "{access}");
        let edit = edit(&item, access);
        assert_eq!(edit.new_text, insert, "{access}");
        assert_eq!(edit.range.start.line, edit.range.end.line, "{access}");
        assert_eq!(edit.range.start.character, 20, "{access}");
        assert_eq!(edit.range.end.character, 20 + replaced, "{access}");
    }
}

#[test]
fn keyboard_completion_prefers_the_primary_window() {
    for name in ["key_down", "key_pressed", "key_released"] {
        let case = format!("use engine;\nsystem Input {{ if {name}§ {{}} }}");
        let items = completions(&case, true);
        let explicit = format!("{name}(window, key)");
        let mut overloads = items
            .iter()
            .filter(|item| item.label == name || item.label == explicit);
        for (label, detail, insert) in [
            (name, "(key: u16) -> bool", format!("{name}(${{1:key}})")),
            (
                explicit.as_str(),
                "(window: entity, key: u16) -> bool",
                format!("{name}(${{1:window}}, ${{2:key}})"),
            ),
        ] {
            let item = overloads.next().unwrap();
            assert_eq!(item.label, label);
            assert_eq!(
                item.label_details.as_ref().unwrap().detail.as_deref(),
                Some(detail)
            );
            assert_eq!(edit(item, label).new_text, insert);
        }
        assert_eq!(items[0].label, name);
    }
    // A source declaration shadows the engine function.
    assert_eq!(
        top(
            "fn key_down(window: entity) -> bool { return false; }\nsystem Input { if key_d§ {} }",
            1
        ),
        ["key_down"],
    );

    let text = "use engine;\nscreen {}\nsystem Input { if key_down(Key.Up) || key_down(screen, Key.Up) {} }";
    let ix = index::build(None, text, None);
    for (argument, label) in [
        ("Key.Up)", "fn key_down(key: u16) -> bool"),
        (
            "screen, Key.Up)",
            "fn key_down(window: entity, key: u16) -> bool",
        ),
    ] {
        let offset = text.find(argument).unwrap() as u32;
        assert_eq!(
            hints::signature_help(&ix, text, offset).unwrap().label,
            label
        );
    }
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
    let text = "// Health of an entity.\nstruct Health(value: u32 = 100)\nmut ratio = 1.5f32;\nsystem A { ratio += 1.0; }\n";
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
        global.markdown.contains("mut ratio: f32"),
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
fn scoped_events_and_expanded_child_completions() {
    let scene = "app { screen { body { sidebar { play {} } main {} } } }\n";
    for (path, expected) in [
        ("app.", "screen"),
        ("app.screen.", "body"),
        ("app.screen.body.si", "sidebar"),
        ("app.screen.body.sidebar.", "play"),
    ] {
        let items = labels(&format!("{scene}system A {{ let target = {path}§\n}}"));
        assert!(
            items.iter().any(|name| name == expected),
            "{path}: {items:?}"
        );
        assert!(!items.iter().any(|name| name == "score"));
    }
    let slots = "prefab Section { footer { slot actions } }
        app { panel : Section { actions { save {} } } }
        system A { let target = app.panel.footer.§; }";
    assert!(labels(slots).contains(&"save".to_owned()));
    assert!(labels("owner { § }").contains(&"on Hit".to_owned()));
    assert!(labels("owner { on § }").contains(&"Hit".to_owned()));
    assert!(labels("owner { on Hit(msg) { score += msg.§").contains(&"damage".to_owned()));
    assert!(labels("owner { on Hit(msg) { score += msg.§; } }").contains(&"damage".to_owned()));
}

#[test]
fn settings_completion_uses_concrete_slot_and_event_types() {
    // Keep named slot paths stable independently of the layout in the UI examples.
    let settings = r#"use ui;
        prefab Card : Column { footer : Row { slot actions } }
        app : Window {
            screen : Root {
                body : Row {
                    sidebar : Column {
                        theme_switch : Switch { on ToggleRequested(action) { let checked = action.checked; } }
                        Slider { on SliderRequested(action) { let volume = action.value; } }
                    }
                    main : Column {
                        status : Card { actions { damage : Button { on Activate(action) {} } } }
                        audio : Card { actions { apply : Button {} } }
                    }
                }
            }
        }"#;
    for (path, expected, excluded) in [
        ("app.screen.body.", "sidebar", "damage"),
        ("app.screen.body.sidebar.", "theme_switch", "main"),
        ("app.screen.body.main.status.footer.", "damage", "apply"),
        ("app.screen.body.main.audio.footer.", "apply", "damage"),
    ] {
        let case = format!("{settings}\nsystem Inspect {{ let target = {path}§; }}");
        let items = source_completions(&case, true);
        assert!(items.iter().any(|i| i.label == expected), "{path}");
        assert!(!items.iter().any(|i| i.label == excluded), "{path}");
    }
    let tween = format!(
        "{settings}\nsystem Flash {{ tween(app.screen.body.main.status.footer.damage[UiForeground].§); }}"
    );
    assert!(
        source_completions(&tween, true)
            .iter()
            .any(|i| i.label == "color")
    );
    for (fragment, replacement, expected) in [
        ("on Activate(action)", "on §(action)", "Activate"),
        ("on Activate(action)", "on §(action)", "HoverEnter"),
        ("action.checked", "action.§", "checked"),
        ("action.value", "action.§", "value"),
    ] {
        let case = settings.replace(fragment, replacement);
        let items = source_completions(&case, true);
        assert!(
            items.iter().any(|i| i.label == expected),
            "{replacement} {expected}"
        );
    }
    let text = format!(
        "{settings}\nsystem Inspect {{ let button = app.screen.body.main.status.footer.damage; }}"
    );
    let ix = index::build(None, &text, None);
    let Some(Destination::Source(span)) =
        nav::definition(&ix, text.rfind("damage").unwrap() as u32)
    else {
        panic!("missing child definition");
    };
    assert_eq!(span.start as usize, text.find("damage : Button").unwrap());
}

#[test]
fn animation_completion_during_editing() {
    for (case, expected, excluded) in [
        ("ani§", "animation", ""),
        ("system S { twe§ }", "tween", ""),
        ("animation Fade { parallel { § } }", "keyframes", "system"),
        ("animation Fade { tween § }", "Stats", "WindowInput"),
        ("animation Fade { tween Stats.offset.§ }", "x", "offset"),
        (
            "animation Fade { tween Stats.offset.x to 4 over 1s ease § }",
            "Bounce",
            "wait",
        ),
        (
            "animation Fade { keyframes Stats.offset.x { 0ms: 1 ease § } }",
            "cubic",
            "parallel",
        ),
        ("system S { tween(actor[§", "Stats", "WindowSize"),
        ("system S { tween(actor[Stats].offset.§", "x", "offset"),
        (
            "system S { tween(actor[Stats].offset, to: Vec3 {1,2,3}, §",
            "over",
            "to",
        ),
        (
            "system S { tween(actor[Stats].offset, ease: §",
            "EaseOut",
            "to",
        ),
        (
            "system S { tween(actor[Stats].offset.x, using: §",
            "mixValue",
            "wrongMix",
        ),
        ("system S { play(actor, §); }", "Pulse", "Stats"),
        (
            "system S { for id: entity, Stats { tween(§); } }",
            "id",
            "Pulse",
        ),
    ] {
        let src = format!(
            "use engine; struct Stats(offset: Vec3) actor {{ Stats: {{{{0,0,0}}}} }}
            const fn mixValue(a: f32, b: f32, t: f32) -> f32 {{ return a; }}
            const fn wrongMix(a: u32, b: u32, t: f32) -> u32 {{ return a; }}
            animation Pulse {{ wait 1s }} {case}"
        );
        let names: Vec<_> = source_completions(&src, true)
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert!(
            names.iter().any(|n| n == expected) && !names.iter().any(|n| n == excluded),
            "{case} expected {expected}, got {:?}",
            &names[..names.len().min(12)]
        );
    }
}

#[test]
fn animation_references_keep_the_source_paths() {
    let source = "use engine; struct Stats(level: f32) actor { Stats: {1} }
        animation Pulse { keyframes Stats.level { 0ms: 0, 100ms: 1 } }
        system S { play(actor, Pulse); tween(actor[Stats].level, to: 4, over: 1s); }";
    let ix = index::build(None, source, None);
    for (word, count) in [("level", 3), ("Pulse", 2)] {
        let at = source.rfind(word).unwrap() as u32;
        assert_eq!(nav::occurrences(&ix, at).len(), count, "{word}");
        assert!(
            hover::hover(&ix, source, at)
                .unwrap()
                .markdown
                .contains(word)
        );
    }
    let at = source.rfind("Pulse").unwrap() as u32;
    assert!(
        hover::hover(&ix, source, at)
            .unwrap()
            .markdown
            .contains("animation Pulse")
    );
}

#[test]
fn animation_signatures_follow_named_arguments() {
    for (call, active, expected) in [
        ("tween(actor[Transform3d].position, ease: ", 3, "to: Vec3"),
        (
            "tween(actor[Transform3d].position.y, delay: 10ms, ",
            1,
            "to: f32",
        ),
        ("play(actor, ", 1, "clip: animation"),
    ] {
        let source = format!("use engine; actor : Cube {{}} system S {{ {call}");
        let ix = index::build(None, &source, None);
        let sig = hints::signature_help(&ix, &source, source.len() as u32).unwrap();
        assert_eq!(sig.active, active);
        assert!(sig.label.contains(expected), "{}", sig.label);
    }
}

#[test]
fn animation_edits_replace_partial_names_and_preserve_delimiters() {
    for (tail, label, expected) in [
        ("tween(actor[Tra§", "Transform3d", "Transform3d]"),
        (
            "tween(actor[Tra§nsform3d].position, to: v, over: 1s);",
            "Transform3d",
            "Transform3d",
        ),
        (
            "tween(actor[Transform3d].position, ea§: Linear);",
            "ease",
            "ease",
        ),
        ("tween(actor[Color], to: §", "#ffffff", "#ffffff"),
        (
            "tween(actor[Color], ease: cu§",
            "cubic",
            "cubic(${1:0.1}, ${2:0.9})",
        ),
    ] {
        let case = format!("use engine; actor : Cube {{}} system Test {{ {tail}");
        let items = source_completions(&case, true);
        let item = items.iter().find(|i| i.label == label).expect(tail);
        assert_eq!(edit(item, tail).new_text, expected, "{tail}");
    }
}

#[test]
fn play_completion_shows_compiled_timeline() {
    let source = "use engine; actor : Cube {}
        animation Pulse {
            wait 50ms
            parallel {
                tween Transform3d.position.y to 1 over 100ms repeat 2 ping_pong
                tween Transform3d.scale.x to 2 over 150ms
            }
        }
        system S { play(actor, P§); }";
    let items = source_completions(source, true);
    let clip = items.iter().find(|i| i.label == "Pulse").unwrap();
    let detail = clip
        .label_details
        .as_ref()
        .unwrap()
        .detail
        .as_ref()
        .unwrap();
    assert!(detail.contains("450ms · 2 tracks"), "{detail}");
}

const MESH: &str = "\
use engine;
const RADIUS: f32 = 0.2;
mesh Lamp(const arms: u32 = 3) {
    Cylinder { scale: {RADIUS, 1, RADIUS} }
    for i in 0..arms { Arm { rotation: {0, i as f32, 0} } }
    Surface { at: {u, v * RADIUS, 0} }
}
mesh Arm { Sphere { position: {0.4, 0, 0} scale: RADIUS } }
Lamp(arms: 4) { position: {0, Lamp(arms: 4).size.y, 0} }
";

#[test]
fn meshes_have_definitions_references_and_a_hover_summary() {
    let (ix, reported) = (index::build(None, MESH, None), diagnostics::compile(MESH));
    assert!(reported.is_empty(), "{reported:?}");
    let at = |word: &str| MESH.find(word).unwrap() as u32;
    let lamp = hover::hover(&ix, MESH, at("Lamp(const")).unwrap();
    let lamp = lamp.markdown;
    assert!(lamp.contains("triangles"), "{lamp}");
    assert!(lamp.contains("2 references"), "{lamp}");
    let radius = hover::hover(&ix, MESH, at("RADIUS")).unwrap().markdown;
    assert!(radius.contains("4 references"), "{radius}");
    let arm = hover::hover(&ix, MESH, at("Arm {")).unwrap().markdown;
    assert!(arm.contains("1 reference"), "{arm}");
    let axis = hover::hover(&ix, MESH, at("u, v *")).unwrap().markdown;
    assert!(axis.contains("Surface"), "{axis}");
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

#[test]
fn mesh_warnings_are_not_errors() {
    let source = "use engine;\nmesh A { Cube { color: #ff0000 } Cube { position: {0.5, 0, 0} color: #00ff00 } }\nA {}\n";
    let reported = diagnostics::compile(source);
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].code, "W209");
    assert!(reported[0].message.contains("flickers"));
}

#[test]
fn loops_declare_their_index_and_element() {
    let source = "struct P(x: f32)\nmut list: Buffer<P> = [];\nsystem s {\n    for i in 0..4 { println(\"{i}\"); }\n    for k, item in list { println(\"{k} {item.x}\"); }\n}\n";
    assert!(diagnostics::compile(source).is_empty());
    let labels: Vec<String> = source_completions(
        "struct P(x: f32)\nmut list: Buffer<P> = [];\nsystem s { for item in list { let a = item.§; } }",
        true,
    )
    .into_iter()
    .map(|item| item.label)
    .collect();
    assert!(labels.iter().any(|label| label == "x"), "{labels:?}");
}

#[test]
fn searches_and_conditions_declare_their_names() {
    let source = format!(
        "{PRELUDE}{}",
        "\
relation In() exclusive
query Crowd(id: entity, h: Health, (In, as home))
fn best(place: entity) -> u32 {
    let near, &mut h = first Crowd where home == place && h.value > 1 by h.value else { return 0; };
    if let p = near[Position] && p.x > 1 && !near.has(Enemy) { return near[Health].value ?? 3; }
    for q: Health, (In, = place) where q.value > 2 { return q.value; }
    return h.value;
}
"
    );
    let index = index::build(None, &source, None);
    let unresolved: Vec<_> = (index.refs.iter())
        .filter(|r| r.access != recs_lsp::model::Access::Decl)
        .filter(|r| r.target == recs_lsp::model::Target::Unresolved)
        .map(|r| text_at(&source, r.span))
        .collect();
    assert_eq!(unresolved, Vec::<&str>::new());
}

#[test]
fn machines_resolve_their_variants_and_payloads() {
    let source = format!(
        "{PRELUDE}{}",
        "\
machine Trip { Home, Waiting(till: entity, ticket: i32) }
walker { Trip: Home }
on enter Trip.Waiting(id, w) { println(\"{w.ticket} {id.has(Trip.Home)}\"); }
after 2s in Trip.Home(id) { transition id -> Trip.Waiting {id, 1}; }
system Walk {
    for id: entity, &mut w: Trip.Waiting where w.ticket > 0 { w.ticket += 1; }
    if let w = walker[Trip.Waiting] && w.ticket > 3 { transition walker -> Trip.Home; }
    if let trip = walker[Trip] {
        match trip { Waiting(w) => { println(w.ticket); } Home => {} }
    }
}
"
    );
    let index = index::build(None, &source, None);
    let unresolved: Vec<_> = (index.refs.iter())
        .filter(|r| r.access != recs_lsp::model::Access::Decl)
        .filter(|r| r.target == recs_lsp::model::Target::Unresolved)
        .map(|r| text_at(&source, r.span))
        .collect();
    assert_eq!(unresolved, Vec::<&str>::new());
    let trip = index.lookup("Trip").expect("the machine is a name");
    assert_eq!(index.def(trip).name, "Trip");
    assert!(index.globals.keys().all(|name| !name.starts_with("__")));
}

#[test]
fn private_places_tracks_and_watched_counts_resolve() {
    let source = format!(
        "{PRELUDE}{}",
        "\
private mut heap: Buffer<f32> = [];
mut gap: f32 = 1;
struct Grip(up: place f32 = place none)
track Lift(cycle: 5s) -> f32 { 1s: 0, 2s: 1 ease Smooth }
private fn solve(s: place f32) { s.value += Lift(2); heap.push_min(s.value); heap.pop_min(); }
system Pull { let g = Grip {place gap}; solve(g.up); heap.sort_by(); }
system Seen when changed heap.count { println(heap.count); }
"
    );
    let index = index::build(None, &source, None);
    let unresolved: Vec<_> = (index.refs.iter())
        .filter(|r| r.access != recs_lsp::model::Access::Decl)
        .filter(|r| r.target == recs_lsp::model::Target::Unresolved)
        .map(|r| text_at(&source, r.span))
        .collect();
    // The operations of a buffer are not declarations.
    assert_eq!(unresolved, ["push_min", "pop_min", "sort_by", "count", "count"]);
    for name in ["heap", "gap", "Grip", "Lift", "solve"] {
        let id = index.lookup(name).unwrap_or_else(|| panic!("{name} is a name"));
        assert_eq!(index.def(id).name, name);
    }
    let known: Vec<_> = (index.globals.keys())
        .filter(|name| name.starts_with("__") || *name == "_" || name.contains(' '))
        .collect();
    assert!(known.is_empty(), "{known:?}");
}
