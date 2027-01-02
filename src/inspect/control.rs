//! `recs run --control FD`: a tool pauses, steps and captures the game, and
//! asks which entity the user clicks. `engine/control.c` reads its commands.
//! The answer names the declarations that created the entity, so each entity of
//! the program carries a tag for its prefab or its place in the scene.
use super::{Printer, editor};
use crate::source::{FileId, Program, render_diagnostics};
use crate::syntax::ast::Decl;
use crate::syntax::{TokenKind as Kind, tokens};
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;

/// Top-level scene entities that get a tag. Generated scenes can be larger.
const PLACES: usize = 512;

pub fn control(program: &mut Program) -> Result<(), String> {
    let (edits, text) = {
        let source = program.source(FileId(0));
        let failure = |diagnostics: Vec<_>| {
            let mut out = String::new();
            render_diagnostics(&mut out, &source, &diagnostics).unwrap();
            out
        };
        let ast = crate::parse_compact(&source).map_err(failure)?;
        let hir = crate::lower_compact(&source).map_err(failure)?;
        let (window, named) = editor::window(&hir, &source)
            .ok_or("recs: --control: the program needs a Window in its scene")?;
        let mut edits: Vec<(usize, String)> = Vec::new();
        let mut origins = BTreeSet::new();
        marks(source.text(), &tokens(&source), PLACES, &mut |at, name| {
            let tag = format!("__From_{name}");
            edits.push((at, format!(" {tag} ")));
            origins.insert(tag);
        });
        let mut printer = Printer {
            ast: &ast,
            source: &source,
            declarations: HashMap::new(),
            tags: String::new(),
        };
        let mut shown = Vec::new();
        for (_, node) in ast.declarations() {
            let own = node.span.file == source.id();
            // What is private to a file is left out.
            let open = |name: crate::syntax::ast::Name| own && !ast.privates.contains(&name.symbol);
            match node.kind {
                Decl::Struct { name, .. } | Decl::Enum { name, .. } => {
                    printer.declarations.insert(printer.text(name), node.kind);
                    if let (true, Decl::Struct { fields, .. }) = (open(name), node.kind) {
                        shown.push((printer.text(name), Some(fields)));
                    }
                }
                Decl::Tag { name } if open(name) => shown.push((printer.text(name), None)),
                _ => {}
            }
        }
        let mut find = String::new();
        for origin in &origins {
            writeln!(
                find,
                "    for __id: entity, {origin} {{ if __ui_index(__id) == __slot {{ println(\"@control from {}\"); }} }}",
                origin.trim_start_matches("__From_")
            )
            .unwrap();
        }
        // Only the components that the entities of the program can have.
        for (name, fields) in shown {
            let used = hir
                .declaration_info
                .iter()
                .zip(&hir.declarations)
                .enumerate()
                .any(|(i, (info, d))| {
                    matches!(
                        info.kind,
                        crate::ir::DeclarationKind::Component | crate::ir::DeclarationKind::Tag
                    ) && d.name.and_then(|span| source.text().get(span.range())) == Some(name)
                        && crate::ir::Engine::can_have_component(
                            &hir,
                            crate::syntax::ast::DeclId::from_index(i),
                        )
                });
            if name.is_empty() || name.starts_with("__") || !used {
                continue;
            }
            let value = fields.map_or(String::new(), |fields| {
                format!(" {}", printer.record(fields, "__v", 0))
            });
            let binding = if value.contains("{__v") {
                format!("&__v: {name}")
            } else {
                name.into()
            };
            writeln!(
                find,
                "    for __id: entity, {binding} {{ if __ui_index(__id) == __slot {{ println(\"@control has {name}{value}\"); }} }}"
            )
            .unwrap();
        }
        let tags: String = origins.iter().map(|tag| format!("tag {tag}()\n")).collect();
        let text = MODULE
            .replace("@TAGS@", &tags)
            .replace("@FIND@", &find)
            .replace("@SCREEN@", window);
        if let Some((range, name)) = named {
            // The first window gets a name, before the tag of its own braces.
            edits.push((range.start, format!("\0{}\0{name}", range.end)));
        }
        edits.sort_by_key(|(at, _)| *at);
        (edits, text)
    };
    for (at, text) in edits.into_iter().rev() {
        match text
            .strip_prefix('\0')
            .and_then(|text| text.split_once('\0'))
        {
            Some((end, name)) => program.rewrite(at..end.parse().unwrap(), name),
            None => program.rewrite(at..at, &text),
        }
    }
    program.link_generated("control.ecs", &text)
}

/// The name of each prefab and of `limit` top-level entities, with the place
/// right after its brace.
pub(super) fn marks(
    text: &str,
    tokens: &[crate::syntax::Token],
    limit: usize,
    mark: &mut dyn FnMut(usize, &str),
) {
    let word = |i: usize| {
        tokens
            .get(i)
            .and_then(|t| text.get(t.start as usize..t.end as usize))
            .unwrap_or("")
    };
    let kind = |i: usize| tokens.get(i).map_or(Kind::Eof, |t| t.kind);
    let (mut depth, mut start, mut places) = (0usize, 0, 0);
    for i in 0..tokens.len() {
        match kind(i) {
            Kind::LBrace | Kind::LParen | Kind::LBracket => {
                if depth == 0 && kind(i) == Kind::LBrace {
                    let mut head = start;
                    if word(head) == "private" {
                        head += 1;
                    }
                    let prefab = kind(head) == Kind::Prefab;
                    let name = word(head + usize::from(prefab));
                    // `name : Base {`, `Base(size: 2) {` or `name {`.
                    let next = kind(head + 1);
                    let scene = kind(head) == Kind::Name
                        && matches!(next, Kind::Colon | Kind::LBrace | Kind::LParen)
                        && !matches!(
                            name,
                            "mesh" | "machine" | "track" | "surface" | "animation" | "persist"
                        );
                    if name != "_" && (prefab || scene && next == Kind::Colon && places < limit) {
                        places += usize::from(!prefab);
                        mark(tokens[i].end as usize, name);
                    }
                }
                depth += 1;
            }
            Kind::RBrace | Kind::RParen | Kind::RBracket => {
                depth = depth.saturating_sub(1);
                if depth == 0 && kind(i) == Kind::RBrace {
                    start = i + 1;
                }
            }
            Kind::Semicolon if depth == 0 => start = i + 1,
            _ => {
                // Declarations without a brace end where the next one starts.
                let line = tokens[i].start as usize;
                let first = text[..line].rfind('\n').map_or(0, |end| end + 1);
                if depth == 0 && i > start && first == line && !matches!(kind(i), Kind::Colon) {
                    start = i;
                }
            }
        }
    }
}

const MODULE: &str = r#"use ui;
@TAGS@
private resource __Ctl(pick: bool = false, wait: bool = false)
phase __CtlInput before Update
system __CtlPoll in __CtlInput {
    let request = __ui_command();
    if request == 1u32 { __Ctl.pick = true; }
    if request == 2u32 || (__Ctl.pick && key_pressed(@SCREEN@, Key.Escape | 32768u16)) {
        __ui_inspect(false, false, 0u8);
        println("@control unpicked");
        __Ctl.pick = false;
    }
    if __Ctl.pick {
        // The click selects and does not reach the game.
        __ui_inspect(true, true, 5u8);
        if mouse_pressed(@SCREEN@, MouseButton.Left | 32768u16) {
            let at = window_input(@SCREEN@);
            __ui_aim(@SCREEN@, at.x, at.y);
            __Ctl.wait = true;
            __Ctl.pick = false;
        }
    }
}
fn __ctl_describe(__slot: u32) {
@FIND@}
system __CtlFind in Update {
    if __Ctl.wait && __ui_aimed(0u32) != 4294967294u32 {
        __Ctl.wait = false;
        __ui_inspect(false, false, 0u8);
        mut depth = 0u32;
        while true {
            let slot = __ui_aimed(depth);
            if slot == 4294967295u32 { break; }
            println("@control entity {slot}");
            __ctl_describe(slot);
            depth += 1u32;
        }
        println("@control picked");
    }
}
"#;
