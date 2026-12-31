//! Build the editor index from the compiler's partial AST and HIR.
//!
//! The compiler parses and checks the text (`recs::parse_partial`,
//! `recs::check`). This module walks the AST once to record declarations,
//! scoped locals, references, call sites and the completion context, and
//! reads every type from the HIR.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use recs::ir::{Hir, Type};
use recs::source::{Diagnostic, FileId, Program, Source};
use recs::syntax::ast::*;
use recs::syntax::{MESH_PARTS, PART_PROPERTIES};
use recs::syntax::{
    Scene, SceneAlias, SceneItem, SceneIteration, TRANSFORM_PROPERTIES, scene_properties,
};

use crate::docs;
use crate::model::{self, *};

mod declarations;
mod expressions;
mod queries;
mod scenes;
mod statements;

/// Placeholder identifier inserted at the cursor for completion.
pub const CURSOR: &str = "__recs_cursor__";

/// The buffer at `path`, linked first with the program it belongs to, as
/// `recs check` links its entry file. A buffer without a readable path is
/// checked alone. Imports the buffer cannot resolve come with it.
struct Linked(Option<Program>);

impl Linked {
    fn new(path: Option<&Path>, text: &str) -> (Self, Vec<Diagnostic>) {
        match path.and_then(|path| Program::open(path, text.to_owned()).ok()) {
            Some((program, unresolved)) => (Self(Some(program)), unresolved),
            None => (Self(None), Vec::new()),
        }
    }

    fn source<'a>(&'a self, text: &'a str) -> Result<Source<'a>, Diagnostic> {
        match &self.0 {
            Some(program) => Ok(program.source(FileId(0))),
            None => Source::new(FileId(0), "", text),
        }
    }

    /// The files after the buffer and their offsets in the linked text.
    fn imports(&self) -> Vec<(&Path, u32)> {
        self.0.as_ref().map_or_else(Vec::new, |program| {
            program
                .files()
                .skip(1)
                .map(|(path, start)| (path, start as u32))
                .collect()
        })
    }
}

pub fn build(path: Option<&Path>, text: &str, cursor: Option<u32>) -> Index {
    let (linked, _) = Linked::new(path, text);
    match linked.source(text) {
        Ok(source) => editor_index(&source, &linked, cursor),
        Err(_) => Index::default(),
    }
}

/// The index, and the diagnostics `recs check` reports for the program,
/// restricted to the buffer.
pub(crate) fn analyze(path: Option<&Path>, text: &str) -> (Index, Vec<Diagnostic>) {
    let (linked, unresolved) = Linked::new(path, text);
    let source = match linked.source(text) {
        Ok(source) => source,
        Err(error) => return (Index::default(), vec![error]),
    };
    let limit = text.len() as u32;
    let inside = |span: recs::source::Span| span.end <= limit;
    let mut diagnostics: Vec<_> = recs::lower_compact(&source)
        .map_or_else(|errors| errors, |hir| hir.warnings)
        .into_iter()
        .filter(|diagnostic| inside(diagnostic.primary))
        .collect();
    for diagnostic in &mut diagnostics {
        diagnostic.notes.retain(|note| inside(note.span));
    }
    diagnostics.splice(0..0, unresolved);
    (editor_index(&source, &linked, None), diagnostics)
}

/// Index the editor parse, which expands each scene loop and each prefab's
/// own children once: types and names, not the full initial world.
fn editor_index(source: &Source<'_>, linked: &Linked, cursor: Option<u32>) -> Index {
    let Ok((ast, _)) = catch_unwind(AssertUnwindSafe(|| recs::parse_partial(source))) else {
        return Index::default();
    };
    let hir = catch_unwind(AssertUnwindSafe(|| recs::check(source, &ast).0)).ok();
    let mut ix = walk(source, &ast, hir.as_ref(), cursor, &linked.imports());
    if let Some(program) = &linked.0 {
        ix.direct_imports = program
            .direct_imports()
            .iter()
            .map(|(span, path)| (sp(*span), path.clone()))
            .collect();
    }
    ix
}

fn walk(
    source: &Source<'_>,
    ast: &Ast<'_>,
    hir: Option<&Hir>,
    cursor: Option<u32>,
    imports: &[(&Path, u32)],
) -> Index {
    let mut walk = Walk::new(source, ast, hir, cursor);
    if let Some(&(_, start)) = imports.first() {
        walk.limit = start;
    }
    walk.run();
    let mut ix = walk.ix;
    if let Some(&(_, start)) = imports.first() {
        externalize(&mut ix, source.text(), start - 1, imports);
    }
    ix
}

/// Declarations of imported files keep their header and documentation, and
/// move out of the buffer; what else lies past `limit` is dropped.
fn externalize(ix: &mut Index, text: &str, limit: u32, imports: &[(&Path, u32)]) {
    let outside = |span: model::Span| span.end > limit;
    for def in &mut ix.defs {
        if def.library || !outside(def.full) && !outside(def.name_span) {
            continue;
        }
        let file = imports
            .partition_point(|&(_, start)| start <= def.name_span.start)
            .max(1)
            - 1;
        let start = imports[file].1;
        def.origin = Some(Origin {
            file: file as u32,
            name: model::Span::new(
                def.name_span.start.saturating_sub(start),
                def.name_span.end.saturating_sub(start),
            ),
            head: text
                .get(def.head.start as usize..def.head.end as usize)
                .unwrap_or("")
                .to_owned(),
            name_end: def.name_span.end.saturating_sub(def.head.start),
        });
        def.name_span = model::Span::default();
        def.full = model::Span::default();
        def.head = model::Span::default();
    }
    for local in &mut ix.locals {
        if outside(local.span) {
            local.span = model::Span::default();
            local.scope = model::Span::default();
        }
    }
    ix.refs.retain(|r| !outside(r.span));
    ix.calls.retain(|call| !outside(call.span));
    ix.folds.retain(|&fold| !outside(fold));
    ix.types.retain(|&span, _| !outside(span));
    ix.scene_ranges.retain(|&range| !outside(range));
    ix.imports = imports.iter().map(|&(path, _)| path.to_owned()).collect();
}

#[derive(Clone)]
struct Ctx {
    expect: Type,
    statement: bool,
    condition: bool,
    command: bool,
}

impl Ctx {
    fn value(expect: Type) -> Self {
        Self {
            expect,
            statement: false,
            condition: false,
            command: false,
        }
    }
}

struct Walk<'a, 's> {
    source: &'a Source<'s>,
    text: &'s str,
    ast: &'a Ast<'s>,
    hir: Option<&'a Hir>,
    ix: Index,
    local_types: HashMap<model::Span, Type>,
    /// The declarations that the compiler adds for a machine, by name.
    twins: HashMap<recs::syntax::ast::Symbol, DefId>,
    scope: Vec<LocalId>,
    /// The first byte of the other files.
    limit: u32,
    def: Option<DefId>,
    loops: u32,
    in_fn: bool,
    /// The scene items under the walk are parts of a mesh.
    in_mesh: bool,
    /// The expression under the walk can read `u` and `v`.
    surface: bool,
    cursor: Option<u32>,
    focus: Option<model::Span>,
    expr_depth: u16,
    scenes: HashMap<usize, &'a Scene>,
    spawns: HashMap<ExprId, &'a Scene>,
    query_paths: HashMap<model::Span, &'a [Name]>,
    entities: HashMap<Symbol, DefId>,
    prefabs: HashMap<DefId, &'a Scene>,
}

fn sp(span: recs::source::Span) -> model::Span {
    model::Span::of(span)
}

impl<'a, 's> Walk<'a, 's> {
    fn new(
        source: &'a Source<'s>,
        ast: &'a Ast<'s>,
        hir: Option<&'a Hir>,
        cursor: Option<u32>,
    ) -> Self {
        let engine_import = ast.engine_import();
        let generated = ast.editor_scenes().map_or(0..0, |(generated, _)| generated);
        let focus = cursor.and_then(|offset| {
            ast.declarations().find_map(|(id, node)| {
                (!generated.contains(&id.index())
                    && Some(node.span) != engine_import
                    && node.span.start <= offset
                    && offset <= node.span.end)
                    .then(|| sp(node.span))
            })
        });
        let needed = |span: recs::source::Span| {
            Some(span) != engine_import
                && (cursor.is_none()
                    || focus
                        .is_some_and(|focus| focus.start <= span.start && span.end <= focus.end))
        };
        let mut types = HashMap::new();
        let mut local_types = HashMap::new();
        if let Some(hir) = hir {
            if cursor.is_none() {
                types.reserve(hir.values.len());
            }
            for value in &hir.values {
                if value.ty != Type::Error && needed(value.span) {
                    types.entry(sp(value.span)).or_insert(value.ty);
                }
            }
            for local in &hir.locals {
                if needed(local.span) {
                    local_types.insert(sp(local.span), local.ty);
                }
            }
        }
        Self {
            source,
            text: source.text(),
            ast,
            hir,
            ix: Index {
                arrays: hir.map(|hir| hir.arrays.clone()).unwrap_or_default(),
                types,
                generated,
                engine_import: engine_import.map(sp),
                persist: ast.persist_import().is_some(),
                persistent: ast
                    .persistent_fields()
                    .map(|(id, key)| (id.index() as DefId, key.to_string()))
                    .collect(),
                ..Index::default()
            },
            local_types,
            twins: HashMap::new(),
            scope: Vec::new(),
            limit: u32::MAX,
            def: None,
            loops: 0,
            in_fn: false,
            in_mesh: false,
            surface: false,
            cursor,
            focus,
            expr_depth: 0,
            scenes: HashMap::new(),
            spawns: HashMap::new(),
            query_paths: HashMap::new(),
            entities: HashMap::new(),
            prefabs: HashMap::new(),
        }
    }

    fn name_text(&self, name: Name) -> &'s str {
        self.ast.spelling(self.source, name.symbol).unwrap_or("")
    }

    fn slice(&self, span: model::Span) -> &'s str {
        self.text
            .get(span.start as usize..span.end as usize)
            .unwrap_or("")
    }

    fn type_of(&self, expr: ExprId) -> Type {
        self.ix.type_at(sp(self.ast.expression(expr).span))
    }

    fn is_cursor(&self, name: Name) -> bool {
        self.cursor.is_some_and(|offset| {
            name.span.start <= offset && name.span.end as usize >= offset as usize + CURSOR.len()
        })
    }

    fn note(&mut self, name: Name, role: impl FnOnce(&Self) -> Role) {
        if self.ix.completion.is_none() && self.is_cursor(name) {
            let role = role(self);
            self.ix.completion = Some(Completion {
                role,
                span: model::Span::new(name.span.start, self.cursor.unwrap()),
                locals: self.scope.clone(),
                def: self.def,
                in_loop: self.loops > 0,
                in_function: self.in_fn,
            });
        }
    }

    fn push(&mut self, span: model::Span, target: Target, access: Access, want: Want) {
        self.ix.refs.push(Ref {
            span,
            target,
            access,
            want,
        });
    }

    /// A global name: resolved through the file's single namespace.
    fn global(&mut self, name: Name, want: Want, role: impl FnOnce(&Self) -> Role) -> Target {
        self.note(name, role);
        let mut text = self.name_text(name);
        let mut name = name;
        // `place f32` is one name for the compiler.
        if let Some(element) = text.strip_prefix("place ") {
            if want != Want::Type || element.contains('.') {
                return Target::Unresolved;
            }
            text = element.trim();
            name.span.start = name.span.end - text.len() as u32;
        }
        // `kit.Stat<Speed>` is one name too.
        if let Some((plain, _)) = text.split_once('<') {
            name.span.end = name.span.start + plain.len() as u32;
            text = plain;
        }
        if let Some((_, plain)) = text.rsplit_once('.') {
            name.span.start = name.span.end - plain.len() as u32;
            text = plain;
        }
        let target = match self.ix.lookup(text) {
            Some(def) => Target::Def(def),
            None => match want {
                Want::Phase | Want::Schedulable => {
                    Builtin::phase(text).map_or(Target::Unresolved, Target::Builtin)
                }
                Want::Type | Want::Component if model::primitive(text).is_some() => {
                    Target::Builtin(Builtin::Type)
                }
                _ => Target::Unresolved,
            },
        };
        self.push(sp(name.span), target, Access::Read, want);
        target
    }

    fn declare_def(&mut self, def: Def) -> DefId {
        let id = self.ix.defs.len() as DefId;
        self.ix.defs.push(def);
        id
    }

    fn declare_local(
        &mut self,
        name: Name,
        kind: LocalKind,
        scope: model::Span,
        fallback: Type,
    ) -> LocalId {
        let library = self.def.is_some_and(|id| self.ix.def(id).library);
        let span = if library {
            model::Span::default()
        } else {
            sp(name.span)
        };
        let ty = self.local_types.get(&span).copied().unwrap_or(fallback);
        let id = self.ix.locals.len() as LocalId;
        self.ix.locals.push(Local {
            name: self.name_text(name).to_owned(),
            span,
            kind,
            ty,
            scope,
            owner: self.def,
        });
        if !library {
            self.push(span, Target::Local(id), Access::Decl, Want::Value);
            self.scope.push(id);
        }
        id
    }

    /// Whether a name is a variable, not a query or a static entity.
    fn names_elements(&self, name: Name) -> bool {
        let text = self.name_text(name);
        self.find_local(text).is_some()
            || self
                .ix
                .lookup(text)
                .is_some_and(|id| matches!(self.ix.def(id).kind, DefKind::Const | DefKind::Mut))
    }

    fn find_local(&self, text: &str) -> Option<LocalId> {
        self.scope
            .iter()
            .rev()
            .copied()
            .find(|&id| self.ix.locals[id as usize].name == text)
    }

    fn fold(&mut self, span: recs::source::Span) {
        if self.cursor.is_none() && self.slice(sp(span)).contains('\n') {
            self.ix.folds.push(sp(span));
        }
    }

    fn run(&mut self) {
        if let Some((generated, scenes)) = self.ast.editor_scenes() {
            self.query_paths.extend(
                scenes
                    .paths
                    .iter()
                    .map(|(key, path)| (sp(key.span), path.as_slice())),
            );
            self.scenes.extend(
                scenes
                    .roots
                    .iter()
                    .filter(|(index, _)| *index < generated.start)
                    .map(|(index, scene)| (*index, scene.as_ref())),
            );
            self.spawns.extend(
                scenes
                    .spawns
                    .iter()
                    .map(|(id, scene)| (*id, scene.as_ref())),
            );
        }
        // Declarations first: the namespace is global to the file.
        let prefab_names: std::collections::HashSet<_> = self
            .ast
            .declarations()
            .filter_map(|(_, node)| match node.kind {
                Decl::Prefab { name, .. } => Some(name.symbol),
                _ => None,
            })
            .collect();
        let count = self.ast.declarations().len();
        for (id, node) in self.ast.declarations() {
            let (kind, name) = match node.kind {
                Decl::Struct { name, .. } => (DefKind::Struct, Some(name)),
                Decl::Tag { name } => (DefKind::Tag, Some(name)),
                Decl::Relation { name, .. } => (DefKind::Relation, Some(name)),
                Decl::Event { name, .. } => (DefKind::Event, Some(name)),
                Decl::Global { mutable, name, .. } => (
                    if mutable {
                        DefKind::Mut
                    } else {
                        DefKind::Const
                    },
                    Some(name),
                ),
                Decl::Entity { name, .. } => {
                    self.entities.insert(name.symbol, id.index() as DefId);
                    let name = self.scenes.get(&id.index()).map_or(Some(name), |scene| {
                        let text = self.name_text(scene.name);
                        let anonymous = scene.base.is_none()
                            && (prefab_names.contains(&scene.name.symbol)
                                || self.ix.engine_import.is_some()
                                    && !scene_properties(|key| key == text).is_empty());
                        (!anonymous && text != "_").then_some(scene.name)
                    });
                    (DefKind::Entity, name)
                }
                Decl::Prefab { name, .. } => (DefKind::Prefab, Some(name)),
                Decl::Function { name, .. } if self.ast.editor_clips.contains_key(&id) => {
                    let (ns, count) = self.ast.editor_clips[&id];
                    let time = std::time::Duration::from_nanos(ns);
                    let unit = if count == 1 { "track" } else { "tracks" };
                    self.ix
                        .clips
                        .insert(id.index() as DefId, format!("{time:?} · {count} {unit}"));
                    (DefKind::Animation, Some(name))
                }
                Decl::Function { name, body, .. } if self.hook(name, node.span, body) => {
                    (DefKind::Handler, None)
                }
                Decl::Function { name, .. } => (DefKind::Function, Some(name)),
                Decl::Query { name, .. } => (DefKind::Query, Some(name)),
                Decl::QueryLocal { name, .. } => (DefKind::Field, Some(name)),
                Decl::MembershipEvent { .. } => (DefKind::Event, None),
                Decl::State { name, .. } => (DefKind::State, Some(name)),
                Decl::Enum { name, .. } => (DefKind::Enum, Some(name)),
                Decl::Phase { name, .. } => (DefKind::Phase, Some(name)),
                Decl::System { name, .. } => (DefKind::System, Some(name)),
                Decl::Handler { name, .. } => (DefKind::Handler, name),
                Decl::Derive { name, .. } => (DefKind::Derive, Some(name)),
                Decl::Projection { name, .. } => (DefKind::Projection, Some(name)),
            };
            let library = Some(node.span) == self.ast.engine_import()
                || Some(node.span) == self.ast.persist_import()
                || Some(node.span) == self.ast.template_anchor
                || self.ast.hidden.contains(&id);
            let full = if library {
                model::Span::default()
            } else {
                sp(node.span)
            };
            let head = if kind == DefKind::Animation {
                model::Span::new(full.start, name.unwrap().span.end)
            } else if library {
                full
            } else {
                self.head(node)
            };
            let (name_text, name_span) = match name {
                Some(name) => (
                    self.name_text(name).to_owned(),
                    if library { full } else { sp(name.span) },
                ),
                None => (String::new(), model::Span::new(full.start, full.start)),
            };
            let name_text = self
                .ix
                .persistent
                .get(&(id.index() as DefId))
                .cloned()
                .unwrap_or(name_text);
            let ty = self.decl_type(id.index());
            let def = Def {
                kind,
                name: name_text.clone(),
                name_span,
                full,
                head,
                parent: None,
                library,
                members: Vec::new(),
                doc: if library {
                    docs::library(&name_text).map(str::to_owned)
                } else {
                    doc_before(self.text, full.start)
                },
                ty,
                default: false,
                params: Vec::new(),
                primary_overload: self
                    .hir
                    .filter(|_| library && kind == DefKind::Function)
                    .and_then(|hir| hir.primary_key_overload(&name_text))
                    .map(|id| id.index() as DefId),
                bindings: Vec::new(),
                listed: Vec::new(),
                origin: None,
            };
            if matches!(node.kind, Decl::Function { constant: true, .. }) {
                self.ix.const_functions.insert(id.index() as DefId);
            }
            if library && self.hir.is_some_and(|hir| hir.is_snapshot(id)) {
                self.ix.snapshots.insert(id.index() as DefId);
            }
            self.declare_def(def);
            let generated = self.ix.generated.contains(&id.index());
            // Operators are found by their operand types, never by name.
            let operator = matches!(
                node.kind,
                Decl::Function {
                    operator: Some(_),
                    ..
                }
            );
            // A private name of another file cannot be reached from here.
            let private = name.is_some_and(|name| {
                self.ast.privates.contains(&name.symbol) && node.span.start >= self.limit
            });
            if !name_text.is_empty()
                && !private
                && !self.ast.hidden.contains(&id)
                && !matches!(node.kind, Decl::QueryLocal { .. })
                && !operator
                && !(library && name_text.starts_with("__engine_"))
                && !(self.ast.machines.iter()).any(|machine| {
                    name.is_some_and(|name| {
                        machine.state.symbol == name.symbol
                            || (machine.variants.iter()).any(|(_, payload)| {
                                payload.is_some_and(|p| p.symbol == name.symbol)
                            })
                    })
                })
                && (!generated || name_text == "ChildOf")
            {
                self.ix
                    .globals
                    .entry(name_text)
                    .or_insert(id.index() as DefId);
            }
        }
        // Members after all top-level declarations, so DefId == DeclId index.
        for index in 0..count {
            self.members(index);
        }
        for machine in &self.ast.machines {
            let mut twins = vec![machine.state];
            twins.extend(machine.variants.iter().filter_map(|(_, payload)| *payload));
            for (id, node) in self.ast.declarations() {
                if let Decl::Struct { name, .. } | Decl::Enum { name, .. } = node.kind
                    && let Some(twin) = twins.iter().find(|twin| twin.symbol == name.symbol)
                {
                    self.twins.insert(twin.symbol, id.index() as DefId);
                }
            }
            if let (Some(def), Some(&state)) = (
                self.ix.lookup(self.name_text(machine.name)),
                self.twins.get(&machine.state.symbol),
            ) {
                self.ix.machines.insert(def, state);
            }
        }
        self.ix.surfaces = self.ast.surfaces().map(|id| id.index() as DefId).collect();
        if let Some((_, scenes)) = self.ast.editor_scenes() {
            // The compiler has already applied prefab inheritance and placed
            // slots. Expose children only under their concrete parent.
            for (&(parent, symbol), child) in &scenes.children {
                let (Some(&owner), Some(&id)) =
                    (self.entities.get(&parent), self.entities.get(&child.symbol))
                else {
                    continue;
                };
                let name = self
                    .name_text(Name {
                        symbol,
                        span: child.span,
                    })
                    .to_owned();
                let def = &mut self.ix.defs[id as usize];
                def.name.clone_from(&name);
                def.parent = Some(owner);
                def.ty = Type::Entity;
                if let Decl::Entity {
                    base: Some(base), ..
                } = self.ast.declaration(DeclId::from_index(id as usize)).kind
                    && let Some(base_id) = self.ix.lookup(self.name_text(base))
                {
                    self.ix.scene_bases.insert(id, base_id);
                    if base.span.start >= child.span.end {
                        self.ix.defs[id as usize].head.end = base.span.end;
                    }
                }
                self.ix
                    .scene_children
                    .entry(owner)
                    .or_default()
                    .insert(name, id);
                self.decl_ref(id);
            }
            for (_, scene) in &scenes.roots {
                if let Some(id) = self.ix.lookup(self.name_text(scene.name))
                    && self.ix.def(id).kind == DefKind::Prefab
                    && (self.ix.def(id).library
                        || self
                            .scenes
                            .get(&(id as usize))
                            .is_some_and(|root| std::ptr::eq(*root, scene.as_ref())))
                {
                    self.prefabs.insert(id, scene);
                }
            }
        }
        for index in 0..count {
            let id = index as DefId;
            if self.ix.def(id).library {
                continue;
            }
            if let Some(scene) = self.prefabs.get(&id).copied() {
                self.scene_members(id, scene);
            }
        }
        for index in 0..count {
            if self.ix.generated.contains(&index) {
                continue;
            }
            let node = self.ast.declaration(DeclId::from_index(index));
            if !self.in_focus(node.span)
                && matches!(node.kind, Decl::System { .. } | Decl::Handler { .. })
            {
                continue;
            }
            self.declaration(index);
        }
        self.def = None;
        self.scope.clear();
        if let Some((_, scenes)) = self.ast.editor_scenes() {
            self.scene_items(&scenes.groups, self.text.len() as u32);
        }
        self.query_bindings();
        for (machine, variant) in self.ast.machine_uses.clone() {
            self.machine_variant(machine, variant);
        }
        if self.cursor.is_none() {
            self.comment_folds();
            // Lookups binary-search references and folds in source order.
            self.ix.refs.sort_by_key(|r| (r.span.start, r.span.end));
            self.ix.refs.dedup_by_key(|r| (r.span, r.target, r.access));
            self.ix.folds.sort_by_key(|s| s.start);
        }
    }

    fn in_focus(&self, span: recs::source::Span) -> bool {
        self.cursor.is_none() || self.focus == Some(sp(span))
    }

    /// Fold consecutive line comments and multi-line block comments. Comments
    /// are the non-blank text between compiler tokens.
    fn comment_folds(&mut self) {
        let mut start: Option<u32> = None;
        let mut end = 0u32;
        let mut lines = 0;
        for (offset, line) in line_offsets(self.text) {
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                let line_start = offset + (line.len() - trimmed.len()) as u32;
                if start.is_none() {
                    start = Some(line_start);
                    lines = 0;
                }
                end = offset + line.trim_end().len() as u32;
                lines += 1;
            } else {
                if let Some(s) = start.take()
                    && lines > 1
                {
                    self.ix.folds.push(model::Span::new(s, end));
                }
                if let Some(i) = trimmed.find("/*") {
                    let begin = offset as usize + (line.len() - trimmed.len()) + i;
                    if let Some(close) = self.text[begin..].find("*/") {
                        let close = begin + close + 2;
                        if self.text[begin..close].contains('\n') {
                            self.ix
                                .folds
                                .push(model::Span::new(begin as u32, close as u32));
                        }
                    }
                }
            }
        }
        if let Some(s) = start
            && lines > 1
        {
            self.ix.folds.push(model::Span::new(s, end));
        }
    }
}

fn line_offsets(text: &str) -> impl Iterator<Item = (u32, &str)> {
    let mut offset = 0u32;
    text.split_inclusive('\n').map(move |line| {
        let start = offset;
        offset += line.len() as u32;
        (start, line.trim_end_matches(['\n', '\r']))
    })
}

/// Line comments directly above `start`, without a blank line between.
pub fn doc_before(text: &str, start: u32) -> Option<String> {
    let before = text.get(..start as usize)?;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    if !before[line_start..].trim().is_empty() {
        return None;
    }
    let mut lines = Vec::new();
    let mut rest = &before[..line_start];
    loop {
        let trimmed = rest.strip_suffix('\n').unwrap_or(rest);
        let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
        if trimmed.len() == rest.len() && rest.is_empty() {
            break;
        }
        let start = trimmed.rfind('\n').map_or(0, |i| i + 1);
        let line = trimmed[start..].trim();
        let Some(comment) = line.strip_prefix("//") else {
            break;
        };
        let comment = comment.trim_start_matches('/');
        lines.push(
            comment
                .strip_prefix(' ')
                .unwrap_or(comment)
                .trim_end()
                .to_owned(),
        );
        rest = &trimmed[..start];
        if rest.is_empty() {
            break;
        }
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    Some(lines.join("\n")).filter(|d| !d.trim().is_empty())
}
