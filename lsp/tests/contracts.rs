//! Editor contracts: completion context, positions, rename, formatting and
//! diagnostics. Each case marks the cursor with `§`.

use lsp_types::{CompletionItem, CompletionTextEdit, InsertTextFormat, Position};
use recs_lsp::model::Span;
use recs_lsp::text::{Encoding, Lines};
use recs_lsp::{actions, complete, diagnostics, hover, index, nav, tokens};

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

fn labels(case: &str) -> Vec<String> {
    completions(case, true).into_iter().map(|item| item.label).collect()
}

fn completions(case: &str, snippets: bool) -> Vec<CompletionItem> {
    let source = format!("{PRELUDE}{case}");
    let offset = source.find('§').expect("cursor") as u32;
    let text = source.replacen('§', "", 1);
    let lines = Lines::new(&text, Encoding::Utf16);
    complete::complete(&complete::Request {
        text: &text,
        offset,
        lines: &lines,
        snippets,
    })
}

fn top(case: &str, count: usize) -> Vec<String> {
    labels(case).into_iter().take(count).collect()
}

#[test]
fn completion_follows_the_syntactic_role() {
    // Members of a query binding come from the component's fields.
    assert_eq!(top("system A {\n    for pos, vel in Movable {\n        pos.§\n    }\n}\n", 2), ["x", "y"]);
    assert_eq!(top("system A { if let hp, &pos = player[Health, Position] { pos.§ } }", 2), ["x", "y"]);
    // Record fields, even in a statement that lacks its `;`.
    assert_eq!(top("system A {\n    let p = Position { § }\n}\n", 2), ["x:", "y:"]);
    // Event fields through the handler binding.
    assert_eq!(top("on Hit(hit) {\n    let d = hit.§\n}\n", 2), ["target", "damage"]);
    // Clauses not yet used, in their syntactic order.
    let clauses = top("system B every 16ms § {\n}\n", 3);
    assert_eq!(clauses, ["when", "after", "before"]);
    // A handler binding is named after its event.
    assert_eq!(top("on Hit(§)\n", 1), ["hit"]);
    // Only prefabs after `entity :`.
    assert_eq!(top("player2 : §\n", 1), ["Monster"]);
    assert!(labels("system A { let e = sp§").iter().any(|label| label == "spawn"));
    assert!(labels("system A { let e = spawn { He§").iter().any(|label| label.starts_with("Health")));
}

#[test]
fn completion_survives_incomplete_code_at_eof() {
    assert_eq!(top("s§", 1), ["system"]);
    assert_eq!(top("t§", 1), ["tag"]);
    assert_eq!(top("system A for (pos: Position) {\n    pos.x§", 1), ["x"]);
    assert_eq!(top("system A {\n    let hp = Health { 1 };\n    hp.v§", 1), ["value"]);
    assert!(labels("// s§").is_empty());
    assert!(labels("/* // */ s§").iter().any(|label| label == "system"));
}

#[test]
fn engine_import_completion_inserts_a_complete_directive() {
    for (case, label, insert, replaced) in [
        ("u§", "use", "use engine;", 1),
        ("use §", "engine", "engine;", 0),
        ("use en§", "engine", "engine;", 2),
        ("use en§gine;", "engine", "engine", 6),
    ] {
        let item = completions(case, false).into_iter().next().unwrap();
        assert_eq!(item.label, label, "{case}");
        let Some(CompletionTextEdit::Edit(edit)) = item.text_edit else {
            panic!("missing completion edit for {case}");
        };
        assert_eq!(edit.new_text, insert, "{case}");
        assert_eq!(edit.range.end.character - edit.range.start.character, replaced, "{case}");
    }
    assert!(labels("use engine;
u§").iter().all(|label| label != "use"));
    assert!(labels("system A { let use = 0; use §").iter().all(|label| label != "engine"));
}

#[test]
fn engine_calls_have_tokens_and_only_source_bindings_get_hints() {
    let demo = include_str!("../../examples/cube-demo.ecs");
    let text = format!("{demo}
fn unused(button: u16) {{}}
");
    let ix = index::build(&text, None);
    let lines = Lines::new(&text, Encoding::Utf16);
    let uri = "file:///cube-demo.ecs".parse().unwrap();
    let diagnostics = diagnostics::convert(&uri, &text, &lines, &ix, &diagnostics::compile(&text));
    let unused: Vec<_> = diagnostics.iter().filter(|d| d.message.contains("`button` is never used")).collect();
    assert_eq!(unused.len(), 1);
    let button = text.rfind("button").unwrap() as u32;
    assert_eq!(unused[0].range, lines.range(&text, Span::new(button, button + 6)));
    assert!(diagnostics.iter().all(|d| d.range.start.line > 0));

    let mut at = Position::default();
    let mut calls = Vec::new();
    for token in tokens::encode(&ix, &text, &lines, None) {
        at.line += token.delta_line;
        at.character = if token.delta_line == 0 { at.character + token.delta_start } else { token.delta_start };
        assert!(at.line > 0);
        let start = lines.offset(&text, at) as usize;
        let name = &text[start..start + token.length as usize];
        if matches!(name, "rotation_euler" | "key_down") {
            assert_eq!(tokens::TYPES[token.token_type as usize], lsp_types::SemanticTokenType::FUNCTION);
            assert_eq!(token.token_modifiers_bitset, 0b1000);
            calls.push(name);
        }
    }
    for name in ["rotation_euler", "key_down"] {
        assert_eq!(calls.iter().filter(|&&call| call == name).count(), text.matches(&format!("{name}(")).count());
    }
    let rotate = text.find("rotation_euler").unwrap() as u32;
    assert!(hover::hover(&ix, &text, rotate).unwrap().markdown.contains("fn rotation_euler(pitch: f32, yaw: f32, roll: f32) -> Quat"));
    assert!(nav::prepare_rename(&ix, rotate).is_none());
}

#[test]
fn keyboard_completion_prefers_the_primary_window() {
    for name in ["key_down", "key_pressed", "key_released"] {
        let case = format!("use engine;\nsystem Input {{ if {name}§ {{}} }}");
        let items = completions(&case, true);
        let explicit = format!("{name}(window, key)");
        let mut overloads = items.iter().filter(|item| item.label == name || item.label == explicit);
        for (label, detail, insert) in [
            (name, "(key: u16) -> bool", format!("{name}(${{1:key}})")),
            (explicit.as_str(), "(window: entity, key: u16) -> bool", format!("{name}(${{1:window}}, ${{2:key}})")),
        ] {
            let item = overloads.next().unwrap();
            assert_eq!(item.label, label);
            assert_eq!(item.label_details.as_ref().unwrap().detail.as_deref(), Some(detail));
            let Some(CompletionTextEdit::Edit(edit)) = &item.text_edit else {
                panic!("missing completion edit for {label}");
            };
            assert_eq!(edit.new_text, insert);
        }
        assert_eq!(items[0].label, name);
    }
    assert_eq!(
        top("fn key_down(window: entity) -> bool { return false; }\nsystem Input { if key_d§ {} }", 1),
        ["key_down"],
    );

    let text = "use engine;\nscreen {}\nsystem Input { if key_down(Key.Up) || key_down(screen, Key.Up) {} }";
    let ix = index::build(text, None);
    for (argument, label) in [
        ("Key.Up)", "fn key_down(key: u16) -> bool"),
        ("screen, Key.Up)", "fn key_down(window: entity, key: u16) -> bool"),
    ] {
        let offset = text.find(argument).unwrap() as u32;
        assert_eq!(recs_lsp::hints::signature_help(&ix, text, offset).unwrap().label, label);
    }
}

#[test]
fn component_completion_places_the_cursor_after_the_access() {
    for (access, replaced_columns, insert, snippets) in [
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
        assert_eq!(
            item.insert_text_format,
            Some(if insert.ends_with("$0") { InsertTextFormat::SNIPPET } else { InsertTextFormat::PLAIN_TEXT }),
            "{access}",
        );
        let Some(CompletionTextEdit::Edit(edit)) = item.text_edit else {
            panic!("missing completion edit for {access}");
        };
        assert_eq!(edit.new_text, insert, "{access}");
        assert_eq!(edit.range.start.line, edit.range.end.line, "{access}");
        assert_eq!(edit.range.start.character, 20, "{access}");
        assert_eq!(edit.range.end.character, 20 + replaced_columns, "{access}");
    }
}

#[test]
fn completion_ranks_by_expected_type() {
    // A condition expects bool: the bool global and state variants come first.
    let condition = top("system A {\n    if § {\n    }\n}\n", 4);
    assert!(condition.iter().any(|l| l == "Game.Playing" || l == "Playing"), "{condition:?}");
    assert!(!condition.iter().any(|l| l == "score"), "{condition:?}");
    // The second argument of `emit Hit(...)` expects u32.
    let argument = top("system A {\n    emit Hit(player, §\n}\n", 1);
    assert_eq!(argument, ["score"]);
}

#[test]
fn utf16_positions_round_trip_after_non_ascii_text() {
    let text = "// é😀\nmut score = 1;\nsystem A { score += 1; }\n";
    let lines = Lines::new(text, Encoding::Utf16);
    // `é` is one UTF-16 unit and `😀` two: the line has 3 + 3 + 1 units.
    assert_eq!(lines.position(text, text.find('\n').unwrap() as u32), Position::new(0, 6));
    let offset = text.rfind("score").unwrap() as u32;
    let position = lines.position(text, offset);
    assert_eq!(position, Position::new(2, 11));
    assert_eq!(lines.offset(text, position), offset);
}

#[test]
fn incremental_line_index_matches_a_rebuild() {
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
fn hover_shows_inferred_types_and_documentation() {
    let text = "// Health of an entity.\nstruct Health(value: u32 = 100)\nmut ratio = 1.5f32;\nsystem A { ratio += 1.0; }\n";
    let ix = index::build(text, None);
    let declaration = hover::hover(&ix, text, text.find("Health(").unwrap() as u32).unwrap();
    assert!(declaration.markdown.contains("struct Health(value: u32 = 100)"));
    assert!(declaration.markdown.contains("Health of an entity."));
    let global = hover::hover(&ix, text, text.rfind("ratio").unwrap() as u32).unwrap();
    assert!(global.markdown.contains("mut ratio: f32"), "{}", global.markdown);
}

#[test]
fn rename_rejects_keywords_and_conflicts() {
    let text = "struct Health(value: u32)\nevent Hit(damage: u32)\nsystem A { for hp: Health { hp.value += 1; } }\n";
    let ix = index::build(text, None);
    let at = text.find("Health").unwrap() as u32;
    assert!(matches!(nav::rename(&ix, at, "Hit"), Err(nav::RenameError::Conflict(_))));
    assert!(matches!(nav::rename(&ix, at, "system"), Err(nav::RenameError::Invalid(_))));
    let spans = nav::rename(&ix, at, "Life").ok().unwrap();
    let renamed: Vec<&str> = spans.iter().map(|s| &text[s.start as usize..s.end as usize]).collect();
    assert_eq!(renamed, ["Health", "Health"]);
}

#[test]
fn formatting_reindents_by_bracket_depth_and_keeps_strings() {
    let text = "system A {\nlet s = \"a\n   b\";   \n        if true {\n/* x\n  y */ print(s); // a /*\n  }\n}\n";
    let mut formatted = text.to_owned();
    for (span, new) in actions::format(text, "    ").into_iter().rev() {
        formatted.replace_range(span.start as usize..span.end as usize, &new);
    }
    assert_eq!(formatted, "system A {\n    let s = \"a\n   b\";\n    if true {\n        /* x\n  y */ print(s); // a /*\n    }\n}\n");
}

#[test]
fn quick_fixes_suggest_close_names_and_declarations() {
    let text = "fn f(hp: u32, damage: u32) -> u32 {\n    return mni(hp, damage);\n}\n";
    let ix = index::build(text, None);
    let at = text.find("mni").unwrap() as u32;
    let titles: Vec<String> = actions::fixes(&ix, text, Span::new(at, at + 3)).into_iter().map(|f| f.title).collect();
    assert_eq!(titles, ["Replace with `min`", "Declare `fn mni(hp: u32, damage: u32)`"]);
}

#[test]
fn diagnostics_keep_compiler_codes_and_locations() {
    let text = "system A {\n    let x = missing;\n}\n";
    let compiled = diagnostics::compile(text);
    let error = compiled.iter().find(|d| d.code == "E302").expect("unknown name");
    assert_eq!(&text[error.primary.start as usize..error.primary.end as usize], "missing");
}

#[test]
fn semantic_tokens_classify_names_by_resolution() {
    let text = "const limit = 3;\nsystem A { let n = limit; }\n";
    let ix = index::build(text, None);
    let lines = Lines::new(text, Encoding::Utf16);
    let data = tokens::encode(&ix, text, &lines, None);
    let legend = tokens::legend();
    let kinds: Vec<(&str, u32)> = data
        .iter()
        .map(|t| (legend.token_types[t.token_type as usize].as_str(), t.token_modifiers_bitset))
        .collect();
    // `limit` (declaration, readonly, static), `A`, `n` (declaration, readonly), `limit`.
    assert_eq!(kinds, [("variable", 0b111), ("method", 0b1), ("variable", 0b11), ("variable", 0b110)]);
}

#[test]
fn prefab_arguments_and_exposed_properties_link_to_source_declarations() {
    use recs_lsp::nav::{self, Destination};

    let text = "
struct Width(value: u32)
prefab Panel(span: u32 = 3) {
    Width: {span}
    expose Width.value as width
}
panel : Panel(span: 4) { width: 5 }
";
    let index = index::build(text, None);
    for (usage, declaration) in [("span: 4", "span: u32"), ("width: 5", "width\n"), ("span}", "span: u32")] {
        let start = text.find(usage).unwrap() as u32;
        let expected = text.find(declaration).unwrap() as u32;
        assert!(matches!(nav::definition(&index, start), Some(Destination::Source(span)) if span.start == expected), "{usage}");
        assert_eq!(nav::occurrences(&index, start).len(), if usage.starts_with("span") { 3 } else { 2 });
    }
}
