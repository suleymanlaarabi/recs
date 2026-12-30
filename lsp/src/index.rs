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

use crate::model::{self, *};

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

    // ----- completion ----------------------------------------------------------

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

    // ----- references ------------------------------------------------------------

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

    // ----- declarations ------------------------------------------------------------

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
                    None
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

    fn decl_type(&self, index: usize) -> Type {
        let Some(hir) = self.hir else {
            return Type::Error;
        };
        let Some(decl) = hir.declarations.get(index) else {
            return Type::Error;
        };
        if let Some(result) = decl.result {
            return result;
        }
        decl.value
            .and_then(|v| hir.values.get(v.index()))
            .map_or(Type::Error, |v| v.ty)
    }

    /// The declaration header without its body.
    fn head(&self, node: &Node<Decl>) -> model::Span {
        let body = match node.kind {
            Decl::Function { body, .. }
            | Decl::System { body, .. }
            | Decl::Handler { body, .. } => Some(self.ast.block(body).span.start),
            Decl::Entity { .. }
            | Decl::Prefab { .. }
            | Decl::State { .. }
            | Decl::Projection { .. } => self
                .slice(sp(node.span))
                .find('{')
                .map(|i| node.span.start + i as u32),
            _ => None,
        };
        let end = body.unwrap_or(node.span.end);
        let head = self
            .slice(model::Span::new(node.span.start, end))
            .trim_end();
        model::Span::new(node.span.start, node.span.start + head.len() as u32)
    }

    fn members(&mut self, index: usize) {
        let node = self.ast.declaration(DeclId::from_index(index));
        let owner = index as DefId;
        let fields: Vec<(Name, Option<TypeRef>, Option<ExprId>, model::Span)> = match node.kind {
            Decl::Struct { fields, .. }
            | Decl::Relation { fields, .. }
            | Decl::Event { fields, .. } => self
                .ast
                .fields(fields)
                .iter()
                .map(|f| {
                    let end = f
                        .default
                        .map_or(f.ty.span.end, |d| self.ast.expression(d).span.end);
                    (
                        f.name,
                        Some(f.ty),
                        f.default,
                        model::Span::new(f.name.span.start, end),
                    )
                })
                .collect(),
            Decl::Projection { fields, .. } => self
                .ast
                .values(fields)
                .iter()
                .filter_map(|f| {
                    let name = f.name?;
                    let end = self.ast.expression(f.value).span.end;
                    Some((
                        name,
                        None,
                        Some(f.value),
                        model::Span::new(name.span.start, end),
                    ))
                })
                .collect(),
            Decl::Query { locals, .. } => {
                self.ix.defs[owner as usize].members = (locals.start..locals.end).collect();
                for index in locals.start..locals.end {
                    self.ix.defs[index as usize].parent = Some(owner);
                }
                return;
            }
            Decl::State { variants, .. } | Decl::Enum { variants, .. } => {
                for &variant in self.ast.variants(variants) {
                    let def = self.member_def(
                        owner,
                        DefKind::Variant,
                        variant,
                        sp(variant.span),
                        Type::Error,
                        false,
                    );
                    self.ix.defs[owner as usize].members.push(def);
                }
                return;
            }
            _ => return,
        };
        let hir_fields: Vec<Type> = self
            .hir
            .and_then(|hir| {
                let decl = hir.declarations.get(index)?;
                Some(
                    hir.fields[decl.fields.start as usize..decl.fields.end as usize]
                        .iter()
                        .map(|f| f.ty)
                        .collect(),
                )
            })
            .unwrap_or_default();
        for (position, (name, ty, default, full)) in fields.into_iter().enumerate() {
            let hir_ty = hir_fields.get(position).copied().unwrap_or(Type::Error);
            let ty = if hir_ty != Type::Error {
                hir_ty
            } else {
                ty.map_or(Type::Error, |t| self.ix.type_name(self.name_text(t.name)))
            };
            let def = self.member_def(owner, DefKind::Field, name, full, ty, default.is_some());
            self.ix.defs[owner as usize].members.push(def);
        }
    }

    fn member_def(
        &mut self,
        owner: DefId,
        kind: DefKind,
        name: Name,
        full: model::Span,
        ty: Type,
        default: bool,
    ) -> DefId {
        let library = self.ix.def(owner).library;
        let full = if library {
            model::Span::default()
        } else {
            full
        };
        let def = Def {
            kind,
            name: self.name_text(name).to_owned(),
            name_span: if library { full } else { sp(name.span) },
            full,
            head: full,
            parent: Some(owner),
            library,
            members: Vec::new(),
            doc: if library {
                None
            } else {
                doc_before(self.text, full.start)
            },
            ty,
            default,
            params: Vec::new(),
            primary_overload: None,
            bindings: Vec::new(),
            listed: Vec::new(),
            origin: None,
        };
        self.declare_def(def)
    }

    fn decl_ref(&mut self, id: DefId) {
        let def = &self.ix.defs[id as usize];
        if !def.name.is_empty() {
            let span = def.name_span;
            self.push(span, Target::Def(id), Access::Decl, Want::Value);
        }
    }

    fn declaration(&mut self, index: usize) {
        let node = *self.ast.declaration(DeclId::from_index(index));
        let id = index as DefId;
        self.def = Some(id);
        self.in_fn = false;
        self.loops = 0;
        self.scope.clear();
        if self.ix.def(id).library {
            match node.kind {
                Decl::Function { params, .. } => {
                    self.function_params(id, params, model::Span::default())
                }
                Decl::Prefab { entries, .. } => {
                    self.ix.defs[id as usize].listed = self.entries(entries)
                }
                _ => {}
            }
            return;
        }
        self.fold(node.span);
        // Names being declared: only the cursor role matters.
        let decl_name = |w: &mut Self, name: Name, role: Role| w.note(name, |_| role);
        match node.kind {
            Decl::Struct { name, .. }
                if (self.ast.machines.iter()).any(|m| m.name.symbol == name.symbol) =>
            {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
            }
            Decl::Struct { name, fields } if self.twins.contains_key(&name.symbol) => {
                self.field_decls(id, fields);
            }
            Decl::Enum { name, .. } if self.twins.contains_key(&name.symbol) => {
                for member in self.ix.defs[id as usize].members.clone() {
                    self.decl_ref(member);
                }
            }
            Decl::Struct { name, fields }
            | Decl::Relation { name, fields, .. }
            | Decl::Event { name, fields } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.field_decls(id, fields);
            }
            Decl::Tag { name } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
            }
            Decl::Global {
                name, ty, value, ..
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                let expect = ty.map_or(Type::Error, |t| self.type_ref(t, false));
                self.expr_record(
                    value,
                    Ctx::value(expect),
                    ty.and_then(|t| self.record_def(t.name)),
                );
            }
            Decl::Entity { .. } | Decl::Prefab { .. } => {
                let Some(scene) = self.scenes.get(&index).copied() else {
                    return;
                };
                let prefab = matches!(node.kind, Decl::Prefab { .. });
                let name = scene.name;
                if prefab {
                    decl_name(self, name, Role::NewName);
                    for (position, param) in self.ast.fields(scene.params).iter().enumerate() {
                        self.note(param.name, |_| Role::NewName);
                        let expect = self.type_ref(param.ty, false);
                        if let Some(value) = param.default {
                            self.expr_record(value, Ctx::value(expect), self.ix.record(expect));
                        }
                        self.scope.push(self.ix.def(id).params[position]);
                    }
                } else if self.at_line_start(name.span.start) {
                    decl_name(self, name, Role::DeclStart);
                }
                let parts = self
                    .ast
                    .editor_scenes()
                    .and_then(|(_, scenes)| scenes.meshes.get(&name.symbol))
                    .filter(|_| prefab);
                // The compiler gives a mesh its base.
                let base = parts
                    .is_none()
                    .then(|| self.scene_base(scene, prefab))
                    .flatten();
                self.decl_ref(id);
                let listed = self.scene(scene, base);
                self.ix.defs[id as usize].listed = listed;
                if let Some(parts) = parts {
                    if let Some((size, triangles)) = self.ast.mesh_summary(name.symbol) {
                        let [x, y, z] = size;
                        self.ix.meshes.insert(
                            id,
                            format!("{x:.2} × {y:.2} × {z:.2} · {triangles} triangles"),
                        );
                    }
                    self.in_mesh = true;
                    self.scene_items(parts, scene.span.end);
                    self.in_mesh = false;
                }
            }
            Decl::Function {
                name, params, body, ..
            } if self.hook(name, node.span, body) => {
                let end = sp(self.ast.block(body).span).end;
                for field in self.ast.fields(params).to_vec() {
                    self.note(field.name, |_| Role::NewName);
                    let ty = match self.twins.get(&field.ty.name.symbol) {
                        Some(&def) => self.record_type(def),
                        None => Type::Entity,
                    };
                    let scope = model::Span::new(field.name.span.end, end);
                    self.declare_local(field.name, LocalKind::Event, scope, ty);
                }
                self.block(body);
            }
            Decl::Function {
                name,
                params,
                result,
                body,
                ..
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.in_fn = true;
                if self.ix.def(id).kind != DefKind::Animation {
                    self.function_params(id, params, sp(self.ast.block(body).span));
                }
                if let Some(result) = result {
                    self.type_ref(result, false);
                }
                if self.in_focus(node.span) {
                    self.block(body);
                }
            }
            Decl::MembershipEvent { .. } => {}
            Decl::QueryLocal { name, ty, default } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                let expected = self.type_ref(ty, false);
                self.expr_record(default, Ctx::value(expected), self.record_def(ty.name));
            }
            Decl::Query { name, terms, .. } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.terms(terms, None);
            }
            Decl::State { name, .. } | Decl::Enum { name, .. } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                for member in self.ix.defs[id as usize].members.clone() {
                    self.decl_ref(member);
                }
            }
            Decl::Phase {
                name,
                cadence,
                order,
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                if let Some(cadence) = cadence {
                    self.header_expr(cadence.period, Type::Duration, false);
                }
                self.orders(order);
            }
            Decl::System {
                name,
                schedule,
                body,
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                let scope = model::Span::new(node.span.start, node.span.end);
                self.schedule(schedule, scope);
                self.block(body);
            }
            Decl::Handler {
                trigger,
                name,
                schedule,
                body,
            } => {
                let scope = sp(node.span);
                match trigger {
                    Trigger::Event {
                        event,
                        binding,
                        filters,
                    } => {
                        for filter in self.ast.groups(filters) {
                            self.global(filter.component, Want::Component, |_| Role::Term);
                            self.declare_local(filter.name, LocalKind::Event, scope, Type::Entity);
                        }
                        let target = self.global(event, Want::Event, |_| Role::OnTrigger);
                        let event_text = self.name_text(event).to_owned();
                        self.note(binding, |_| Role::EventBinding { event: event_text });
                        let fallback = match target {
                            Target::Def(def) => self.record_type(def),
                            _ => Type::Error,
                        };
                        self.declare_local(binding, LocalKind::Event, scope, fallback);
                    }
                    Trigger::Membership { query, binding, .. } => {
                        self.global(query, Want::Query, |_| Role::OnTrigger);
                        self.declare_local(binding, LocalKind::Event, scope, Type::Entity);
                    }
                    Trigger::State { state, variant, .. } => self.state_variant(state, variant),
                }
                if let Some(name) = name {
                    decl_name(self, name, Role::NewName);
                    self.decl_ref(id);
                }
                self.schedule(schedule, scope);
                self.block(body);
            }
            Decl::Derive { name, value } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.expr(value, Ctx::value(Type::Error));
            }
            Decl::Projection {
                name,
                query,
                fields,
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.terms(query, Some(sp(node.span)));
                let members = self.ix.defs[id as usize].members.clone();
                let mut members = members.into_iter();
                for field in self.ast.values(fields).to_vec() {
                    if let Some(name) = field.name {
                        self.note(name, |_| Role::NewName);
                        if let Some(member) = members.next() {
                            self.decl_ref(member);
                        }
                    }
                    self.expr(field.value, Ctx::value(Type::Error));
                }
            }
        }
    }

    /// Whether a function is the body of a hook or a timer of a machine.
    fn hook(&self, name: Name, span: recs::source::Span, body: recs::syntax::ast::BlockId) -> bool {
        let body = self.ast.block(body).span;
        self.name_text(name) == "_" && body.start > span.start && body.end == span.end
    }

    /// `Trip.Home`, where the machine and its variant are written.
    fn machine_variant(&mut self, machine: Name, variant: Name) {
        let target = self.global(machine, Want::State, |_| Role::State);
        let state = match target {
            Target::Def(def) => self.ix.machines.get(&def).copied(),
            _ => None,
        };
        self.note(variant, |_| Role::Variant { state });
        let text = self.name_text(variant);
        let target = state
            .and_then(|state| self.ix.member(state, text))
            .map_or(Target::Unresolved, Target::Def);
        self.push(sp(variant.span), target, Access::Read, Want::Member);
    }

    /// The type of the payload of a variant.
    fn payload(&self, variant: Name) -> Type {
        (self.ast.machines.iter())
            .flat_map(|machine| &machine.variants)
            .find(|(name, _)| name.symbol == variant.symbol)
            .and_then(|(_, payload)| self.twins.get(&(*payload)?.symbol))
            .map_or(Type::Error, |&def| self.record_type(def))
    }

    fn function_params(&mut self, id: DefId, params: List<Field>, scope: model::Span) {
        let library = self.ix.def(id).library;
        for field in self.ast.fields(params).to_vec() {
            let ty = if library {
                self.ix.type_name(self.name_text(field.ty.name))
            } else {
                self.note(field.name, |_| Role::NewName);
                self.type_ref(field.ty, true)
            };
            let kind = match field.ty.mode {
                PassMode::Value => LocalKind::Param,
                PassMode::Shared => LocalKind::ParamRef,
                PassMode::Exclusive => LocalKind::ParamMut,
            };
            let local = self.declare_local(field.name, kind, scope, ty);
            self.ix.defs[id as usize].params.push(local);
        }
    }

    fn at_line_start(&self, offset: u32) -> bool {
        let before = &self.text[..offset as usize];
        before[before.rfind('\n').map_or(0, |i| i + 1)..]
            .trim()
            .is_empty()
    }

    fn record_type(&self, def: DefId) -> Type {
        Type::Record(DeclId::from_index(def as usize))
    }

    fn record_def(&self, name: Name) -> Option<DefId> {
        self.ix.lookup(self.name_text(name)).filter(|&d| {
            matches!(
                self.ix.def(d).kind,
                DefKind::Struct | DefKind::Relation | DefKind::Event | DefKind::Projection
            )
        })
    }

    fn field_decls(&mut self, owner: DefId, fields: List<Field>) {
        let members = self.ix.defs[owner as usize].members.clone();
        for (field, member) in self.ast.fields(fields).to_vec().into_iter().zip(members) {
            self.note(field.name, |_| Role::NewName);
            self.decl_ref(member);
            let ty = self.type_ref(field.ty, false);
            if let Some(default) = field.default {
                let record = self.record_def(field.ty.name);
                self.expr_record(default, Ctx::value(ty), record);
            }
        }
    }

    fn type_ref(&mut self, ty: TypeRef, borrow: bool) -> Type {
        self.global(ty.name, Want::Type, |_| Role::Type {
            cast: false,
            borrow,
        });
        let mut result = self.ix.type_name(self.name_text(ty.name));
        for &dim in self.ast.args(ty.dims).to_vec().iter() {
            self.expr(dim, Ctx::value(Type::Error));
            let (length, index) = match self.ast.expression(dim).kind {
                Expr::Name(name) => match self.ix.lookup(self.name_text(name)) {
                    Some(def) if self.ix.def(def).kind == DefKind::Enum => (
                        self.ix.def(def).members.len() as u32,
                        Some(DeclId::from_index(def as usize)),
                    ),
                    _ => (0, None),
                },
                _ => (
                    self.slice(sp(self.ast.expression(dim).span))
                        .parse()
                        .unwrap_or(0),
                    None,
                ),
            };
            result = self
                .ix
                .arrays
                .iter()
                .position(|array| {
                    array.element == result && array.length == length && array.index == index
                })
                .map_or(Type::Error, |id| Type::Array(recs::ir::ArrayId::new(id)));
        }
        if ty.buffer {
            result = self
                .ix
                .arrays
                .iter()
                .position(|shape| {
                    shape.element == result && shape.length == 1 && shape.index.is_none()
                })
                .map_or(Type::Error, |id| Type::Buffer(recs::ir::ArrayId::new(id)));
        }
        result
    }

    fn schedule(&mut self, schedule: Schedule, scope: model::Span) {
        if let Some(phase) = schedule.phase {
            self.global(phase, Want::Phase, |_| Role::Phase);
        }
        if let Some(query) = schedule.query {
            self.terms(query, Some(scope));
        }
        if let Some(cadence) = schedule.cadence {
            self.header_expr(cadence.period, Type::Duration, false);
        }
        if let Some(condition) = schedule.condition {
            self.header_expr(condition, Type::Bool, true);
        }
        self.orders(schedule.order);
    }

    fn header_expr(&mut self, expr: ExprId, expect: Type, condition: bool) {
        let mut ctx = Ctx::value(expect);
        ctx.condition = condition;
        self.expr(expr, ctx);
    }

    fn orders(&mut self, order: List<Order>) {
        for order in self.ast.orders(order).to_vec() {
            self.global(order.target, Want::Schedulable, |_| Role::OrderTarget);
        }
    }

    fn state_variant(&mut self, state: Name, variant: Name) {
        let target = self.global(state, Want::State, |_| Role::State);
        let state_def = match target {
            Target::Def(def) if self.ix.def(def).kind == DefKind::State => Some(def),
            _ => None,
        };
        self.note(variant, |_| Role::Variant { state: state_def });
        let text = self.name_text(variant);
        let target = state_def
            .and_then(|s| self.ix.member(s, text))
            .map_or(Target::Unresolved, Target::Def);
        self.push(sp(variant.span), target, Access::Read, Want::Member);
    }

    /// Query terms. With a scope, bindings and pair targets become locals.
    fn terms(&mut self, terms: List<QueryTerm>, scope: Option<model::Span>) {
        for term in self.ast.terms(terms).to_vec() {
            let selector_ty = match term.selector {
                Selector::Name(name) => {
                    if self.name_text(name) == "entity" {
                        self.note(name, |_| Role::Term);
                        self.push(
                            sp(name.span),
                            Target::Builtin(Builtin::Type),
                            Access::Read,
                            Want::Component,
                        );
                        Type::Entity
                    } else {
                        self.global(name, Want::Component, |_| Role::Term);
                        self.ix.type_name(self.name_text(name))
                    }
                }
                Selector::Pair { relation, target } => {
                    self.global(relation, Want::Relation, |_| Role::PairRelation);
                    match target {
                        QueryTarget::Fixed(target) => {
                            if let Some(&path) = self.query_paths.get(&sp(target.span)) {
                                let mut owner =
                                    self.global(path[0], Want::PairTarget, |_| Role::PairTarget);
                                for &part in &path[1..] {
                                    let Target::Def(id) = owner else { break };
                                    owner = self.child_ref(id, part);
                                }
                            } else if self.names_elements(target) {
                                self.value_name(target, &Ctx::value(Type::Entity));
                            } else {
                                self.global(target, Want::PairTarget, |_| Role::PairTarget);
                            }
                        }
                        QueryTarget::Binding(target) => match scope {
                            Some(scope) => {
                                self.declare_local(target, LocalKind::Binding, scope, Type::Entity);
                            }
                            None => self.push(
                                sp(target.span),
                                Target::Unresolved,
                                Access::Decl,
                                Want::PairTarget,
                            ),
                        },
                        QueryTarget::Any => {}
                        QueryTarget::Value(value) => self.expr(value, Ctx::value(Type::Entity)),
                    }
                    self.ix.type_name(self.name_text(relation))
                }
                Selector::From(value) => {
                    self.expr(value, Ctx::value(Type::Entity));
                    continue;
                }
                Selector::Lookup {
                    component,
                    relation,
                    path,
                } => {
                    for &step in self.ast.variants(path) {
                        self.global(step, Want::Relation, |_| Role::PairRelation);
                    }
                    self.global(component, Want::Component, |_| Role::Term);
                    self.global(relation, Want::Relation, |_| Role::PairRelation);
                    self.ix.type_name(self.name_text(component))
                }
            };
            if let Some(binding) = term.binding {
                self.note(binding, |_| Role::NewName);
                match scope {
                    Some(scope) if term.filter != Filter::Excluded => {
                        self.declare_local(binding, LocalKind::Binding, scope, selector_ty);
                    }
                    _ => self.push(
                        sp(binding.span),
                        Target::Unresolved,
                        Access::Decl,
                        Want::Value,
                    ),
                }
            }
        }
    }

    /// Loop bindings of each named query, in loop order.
    fn query_bindings(&mut self) {
        for index in 0..self.ast.declarations().len() {
            let Decl::Query { terms, .. } = self.ast.declaration(DeclId::from_index(index)).kind
            else {
                continue;
            };
            let mut bindings = Vec::new();
            for term in self.ast.terms(terms) {
                if term.filter == Filter::Excluded || matches!(term.selector, Selector::From(_)) {
                    continue;
                }
                let selector_ty = match term.selector {
                    Selector::Name(name)
                    | Selector::Lookup {
                        component: name, ..
                    } => self.ix.type_name(self.name_text(name)),
                    Selector::Pair { relation, .. } => self.ix.type_name(self.name_text(relation)),
                    Selector::From(_) => unreachable!("left out above"),
                };
                if let Some(binding) = term.binding {
                    bindings.push((self.name_text(binding).to_owned(), selector_ty));
                }
                if let Selector::Pair {
                    target: QueryTarget::Binding(target),
                    ..
                } = term.selector
                {
                    bindings.push((self.name_text(target).to_owned(), Type::Entity));
                }
            }
            self.ix.defs[index].bindings = bindings;
        }
    }

    fn scene_members(&mut self, owner: DefId, scene: &Scene) {
        self.def = Some(owner);
        for param in self.ast.fields(scene.params) {
            let ty = self.ix.type_name(self.name_text(param.ty.name));
            let local = self.declare_local(param.name, LocalKind::Param, sp(scene.span), ty);
            self.ix.defs[owner as usize].params.push(local);
        }
        self.scope.clear();
        for alias in &scene.aliases {
            if alias.name.span == alias.field.unwrap_or(alias.component).span {
                continue;
            }
            let ty = self
                .record_def(alias.component)
                .map_or(Type::Error, |component| match alias.field {
                    Some(field) => self
                        .ix
                        .member(component, self.name_text(field))
                        .map_or(Type::Error, |id| self.ix.def(id).ty),
                    None => self.record_type(component),
                });
            let id = self.member_def(
                owner,
                DefKind::Field,
                alias.name,
                sp(alias.name.span),
                ty,
                false,
            );
            self.ix.defs[owner as usize].members.push(id);
            self.decl_ref(id);
        }
    }

    fn is_scene_base(&self, name: Name) -> bool {
        self.ix.lookup(self.name_text(name)).is_some_and(|id| {
            let def = self.ix.def(id);
            def.kind == DefKind::Prefab
                || def.library && !scene_properties(|key| key == def.name).is_empty()
        })
    }

    fn scene_base(&self, scene: &Scene, prefab: bool) -> Option<Name> {
        scene
            .base
            .or_else(|| (!prefab && self.is_scene_base(scene.name)).then_some(scene.name))
    }

    fn scene_args(&mut self, args: &[ValueField], base: Option<DefId>) {
        for arg in args {
            let param = arg.name.and_then(|name| {
                let key = self.name_text(name);
                let param = base.and_then(|id| {
                    self.ix
                        .def(id)
                        .params
                        .iter()
                        .copied()
                        .find(|&param| self.ix.local(param).name == key)
                });
                self.push(
                    sp(name.span),
                    param.map_or(Target::Unresolved, Target::Local),
                    Access::Read,
                    Want::Member,
                );
                param
            });
            let ty = param.map_or(Type::Error, |param| self.ix.local(param).ty);
            self.expr_record(arg.value, Ctx::value(ty), self.ix.record(ty));
        }
    }

    /// A part of a mesh.
    fn part(&mut self, scene: &Scene) {
        let kind = scene.base.unwrap_or(scene.name);
        let text = self.name_text(kind);
        let own = MESH_PARTS.iter().find(|(name, _)| *name == text);
        let base = if own.is_some() && self.ix.lookup(text).is_none() {
            self.note(kind, |_| Role::MeshPart);
            None
        } else {
            match self.global(kind, Want::Prefab, |_| Role::MeshPart) {
                Target::Def(id) => Some(id),
                _ => None,
            }
        };
        self.scene_args(&scene.args, base);
        let entries = self.ast.entries(scene.entries);
        self.part_entries(entries, own.map_or(&[], |own| own.1));
        self.scene_items(&scene.children, scene.span.end);
    }

    fn part_entries(&mut self, entries: &[Entry], own: &[&'static str]) {
        let mut listed: Vec<String> = Vec::new();
        for entry in entries {
            let WorldKey::Component(key) = entry.key else {
                continue;
            };
            let text = self.name_text(key).to_owned();
            let known = listed.clone();
            if let Some(surface) = self
                .ix
                .lookup(&text)
                .filter(|id| self.ix.surfaces.contains(id))
            {
                self.global(key, Want::Component, |_| Role::PartProperty {
                    properties: Vec::new(),
                });
                if let Some(value) = entry.value {
                    self.expr_record(value, Ctx::value(Type::Error), Some(surface));
                }
                listed.push(text);
                continue;
            }
            self.note(key, |_| Role::PartProperty {
                properties: PART_PROPERTIES
                    .iter()
                    .chain(own)
                    .copied()
                    .filter(|name| known.iter().all(|used| used != name))
                    .collect(),
            });
            if let Some(value) = entry.value {
                let record = match text.as_str() {
                    "position" | "scale" | "look_at" => Some("Vec3"),
                    "rotation" => Some("Quat"),
                    "color" => Some("Color"),
                    _ => None,
                };
                let record = record.and_then(|name| self.ix.lookup(name));
                self.surface = text == "at";
                let angles = text == "rotation"
                    && matches!(self.ast.expression(value).kind,
                        Expr::Record { ty: None, fields } if self.ast.values(fields).len() == 3);
                self.expr_record(value, Ctx::value(Type::Error), record.filter(|_| !angles));
                self.surface = false;
            }
            listed.push(text);
        }
    }

    fn scene(&mut self, scene: &Scene, base: Option<Name>) -> Vec<String> {
        let base = base.and_then(
            |name| match self.global(name, Want::Prefab, |_| Role::Prefab) {
                Target::Def(id) => Some(id),
                _ => None,
            },
        );
        if let (Some(owner), Some(base)) = (self.def, base)
            && self
                .scenes
                .get(&(owner as usize))
                .is_some_and(|root| std::ptr::eq(*root, scene))
        {
            self.ix.scene_bases.insert(owner, base);
        }
        self.scene_args(&scene.args, base);
        for alias in &scene.aliases {
            self.global(alias.component, Want::Component, |_| Role::AccessKey);
            if let Some(field) = alias.field {
                let member = self
                    .record_def(alias.component)
                    .and_then(|id| self.ix.member(id, self.name_text(field)));
                self.push(
                    sp(field.span),
                    member.map_or(Target::Unresolved, Target::Def),
                    Access::Read,
                    Want::Member,
                );
            }
        }
        for alias in &scene.exposed {
            let target = self.exposed_property(scene, alias);
            self.push(
                sp(alias.field.unwrap_or(alias.component).span),
                target.unwrap_or(Target::Unresolved),
                Access::Read,
                Want::Member,
            );
        }
        let listed = self.scene_entries(self.ast.entries(scene.entries), base);
        for handler in &scene.handlers {
            let mark = self.scope.len();
            let target = self.global(handler.event, Want::Event, |_| Role::EntityTrigger);
            if let Some(binding) = handler.binding {
                self.note(binding, |this| Role::EventBinding {
                    event: this.name_text(handler.event).to_owned(),
                });
                let ty = match target {
                    Target::Def(id) => self.record_type(id),
                    _ => Type::Error,
                };
                self.declare_local(
                    binding,
                    LocalKind::Event,
                    sp(self.ast.block(handler.body).span),
                    ty,
                );
            }
            self.block(handler.body);
            self.scope.truncate(mark);
        }
        self.scene_items(&scene.children, scene.span.end);
        listed
    }

    fn patterns(&mut self, patterns: recs::syntax::ast::List<Pattern>, ty: Type) {
        let owner = match ty {
            Type::Enum(id) if id.index() < self.ix.defs.len() => Some(id.index() as DefId),
            _ => (self.ix.record(ty)).and_then(|record| self.ix.machines.get(&record).copied()),
        };
        for pattern in self.ast.patterns(patterns).to_vec() {
            match pattern {
                Pattern::Variant(name) => {
                    let text = self.name_text(name);
                    let target = owner
                        .and_then(|owner| self.ix.member(owner, text))
                        .map_or(Target::Unresolved, Target::Def);
                    self.push(sp(name.span), target, Access::Read, Want::Value);
                }
                Pattern::Value(expr) => self.expr(expr, Ctx::value(ty)),
                Pattern::Wildcard(_) => {}
            }
        }
    }

    fn scene_items(&mut self, items: &[SceneItem], end: u32) {
        for item in items {
            match item {
                SceneItem::Slot(_) => {}
                SceneItem::Entity(scene) if self.in_mesh => self.part(scene),
                SceneItem::Entity(scene) => {
                    self.scene(scene, self.scene_base(scene, false));
                }
                SceneItem::With(entries, children) => {
                    if self.in_mesh {
                        self.part_entries(entries, &[]);
                    } else {
                        self.scene_entries(entries, None);
                    }
                    self.scene_items(children, end);
                }
                SceneItem::Repeat(var, iteration, children) => {
                    let ty = match iteration {
                        SceneIteration::Query { query, bindings, key, order } => {
                            let mark = self.scope.len();
                            let target = self.global(*query, Want::Query, |_| Role::Query);
                            let types = match target {
                                Target::Def(def) => self.query_binding_types(def),
                                _ => Vec::new(),
                            };
                            for (i, &name) in bindings.iter().enumerate() {
                                self.declare_local(name, LocalKind::SceneIteration,
                                    model::Span::new(name.span.end, end),
                                    types.get(i).copied().unwrap_or(Type::Error));
                            }
                            for &name in key {
                                self.value_name(name, &Ctx::value(Type::Entity));
                            }
                            if let Some(value) = order {
                                self.expr(*value, Ctx::value(Type::Error));
                            }
                            self.scene_items(children, end);
                            self.scope.truncate(mark);
                            continue;
                        }
                        SceneIteration::Range(from, to) => {
                            let ty = Type::Int {
                                signed: false,
                                bits: 32,
                            };
                            let span = model::Span::new(
                                self.ast.expression(*from).span.start,
                                self.ast.expression(*to).span.end,
                            );
                            self.ix.scene_ranges.push(span);
                            for &bound in [from, to] {
                                self.expr(bound, Ctx::value(ty));
                            }
                            ty
                        }
                        SceneIteration::List(values) => {
                            let mut types = values.iter().map(|&value| self.type_of(value));
                            let first = types.next().unwrap_or(Type::Error);
                            let ty = if types.all(|ty| ty == first) {
                                first
                            } else {
                                Type::Error
                            };
                            for &value in values {
                                self.expr(value, Ctx::value(Type::Error));
                            }
                            ty
                        }
                        SceneIteration::Array(value) => {
                            if let Expr::Name(query) = self.ast.expression(*value).kind
                                && self.ast.declarations().any(|(_, d)| matches!(d.kind, Decl::Query { name, .. } if name.symbol == query.symbol))
                            {
                                self.global(query, Want::Query, |_| Role::Query);
                                Type::Entity
                            } else {
                                self.expr(*value, Ctx::value(Type::Error));
                                match self.type_of(*value) {
                                    Type::Array(id) => self.ix.arrays[id.index()].element,
                                    _ => Type::Error,
                                }
                            }
                        }
                    };
                    let mark = self.scope.len();
                    self.declare_local(
                        *var,
                        LocalKind::SceneIteration,
                        model::Span::new(var.span.end, end),
                        ty,
                    );
                    self.scene_items(children, end);
                    self.scope.truncate(mark);
                }
                SceneItem::If(condition, then, otherwise) => {
                    self.expr(*condition, Ctx::value(Type::Bool));
                    self.scene_items(then, end);
                    self.scene_items(otherwise, end);
                }
            }
        }
    }

    /// What `expose child.property` gives access to: a property of the prefab
    /// of the child, or one of its components.
    fn exposed_property(&self, scene: &Scene, alias: &SceneAlias) -> Option<Target> {
        let field = alias.field?;
        let key = self.name_text(field);
        let child = scene.child(alias.component)?;
        let base = self.ix.lookup(self.name_text(child.base?))?;
        self.property(base, key)
            .or_else(|| self.record_def(field).map(Target::Def))
    }

    fn property(&self, mut base: DefId, key: &str) -> Option<Target> {
        for _ in 0..48 {
            let def = self.ix.def(base);
            if def.library && def.kind == DefKind::Struct {
                if scene_properties(|name| name == def.name).contains(&key) {
                    return if def.name == "Window" && key == "size" {
                        Some(Target::Builtin(Builtin::WindowSize))
                    } else {
                        self.ix.member(base, key).map(Target::Def)
                    };
                }
                if def.name != "Window"
                    && !scene_properties(|name| name == def.name).is_empty()
                    && TRANSFORM_PROPERTIES.contains(&key)
                {
                    return if key == "look_at" {
                        Some(Target::Builtin(Builtin::LookAtProperty))
                    } else {
                        self.ix
                            .lookup("Transform3d")
                            .and_then(|id| self.ix.member(id, key))
                            .map(Target::Def)
                    };
                }
            }
            let scene = self.prefabs.get(&base)?;
            if let Some(alias) = self.ix.member(base, key) {
                return Some(Target::Def(alias));
            }
            if let Some(alias) = scene
                .aliases
                .iter()
                .find(|alias| self.name_text(alias.name) == key)
            {
                let component = self.ix.lookup(self.name_text(alias.component))?;
                return match alias.field {
                    Some(field) => self
                        .ix
                        .member(component, self.name_text(field))
                        .map(Target::Def),
                    None => Some(Target::Def(component)),
                };
            }
            if let Some(alias) =
                (scene.exposed.iter()).find(|alias| self.name_text(alias.name) == key)
            {
                return self.exposed_property(scene, alias);
            }
            base = self.ix.lookup(self.name_text(scene.base?))?;
        }
        None
    }

    /// World entries of an entity, prefab or spawn. Returns the listed keys.
    fn entries(&mut self, entries: List<Entry>) -> Vec<String> {
        self.scene_entries(self.ast.entries(entries), None)
    }

    fn property_completions(&self, base: Option<DefId>) -> Vec<(String, DefId, Option<String>)> {
        let Some(root) = base else { return Vec::new() };
        let mut current = Some(root);
        let mut properties = Vec::new();
        let mut defaults = HashMap::new();
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = current
            && seen.insert(id)
            && let Some(scene) = self.prefabs.get(&id)
        {
            for entry in self.ast.entries(scene.entries) {
                if let WorldKey::Component(key) = entry.key
                    && let Some(value) = entry.value
                    && let Some(text) = self.ast.scene_value_text(self.source, value)
                {
                    defaults.entry(self.name_text(key)).or_insert(text);
                }
            }
            for alias in scene.aliases.iter().chain(&scene.exposed) {
                let key = self.name_text(alias.name);
                if let Some(Target::Def(field)) = self.property(root, key) {
                    properties.push((
                        key.to_owned(),
                        field,
                        defaults.get(key).map(|s| s.to_string()),
                    ));
                }
            }
            current = scene.base.and_then(|b| self.ix.lookup(self.name_text(b)));
        }
        properties
    }

    fn scene_entries(&mut self, entries: &[Entry], base: Option<DefId>) -> Vec<String> {
        let library = self.def.is_some_and(|id| self.ix.def(id).library);
        let mut listed = Vec::new();
        for entry in entries {
            let record = match entry.key {
                WorldKey::Component(name) => {
                    if library {
                        listed.push(self.name_text(name).to_owned());
                        continue;
                    }
                    if let Some(target) =
                        base.and_then(|id| self.property(id, self.name_text(name)))
                    {
                        self.push(sp(name.span), target, Access::Write, Want::Member);
                        if let Some(value) = entry.value {
                            let record = match target {
                                Target::Def(id) if self.ix.def(id).kind == DefKind::Field => {
                                    self.ix.record(self.ix.def(id).ty)
                                }
                                Target::Def(id) => Some(id),
                                _ => None,
                            };
                            let expected = match target {
                                Target::Def(id) => self.ix.def(id).ty,
                                _ => Type::Error,
                            };
                            if let Expr::Name(cursor) = self.ast.expression(value).kind
                                && self.is_cursor(cursor)
                                && self.ix.lookup("Transform3d").is_some()
                                && !self
                                    .ast
                                    .scene_value_text(self.source, value)
                                    .is_some_and(|s| s.starts_with("bind "))
                            {
                                self.note(cursor, |_| Role::PropertyValue { expect: expected });
                            }
                            self.expr_record(value, Ctx::value(expected), record);
                        }
                        listed.push(self.name_text(name).to_owned());
                        continue;
                    }
                    let snapshot = listed.clone();
                    self.global(name, Want::Component, move |walk| Role::WorldKey {
                        properties: walk.property_completions(base),
                        listed: snapshot,
                    });
                    listed.push(self.name_text(name).to_owned());
                    self.record_def(name)
                }
                WorldKey::Pair { .. } if library => continue,
                WorldKey::Pair { relation, target } => {
                    self.global(relation, Want::Relation, |_| Role::PairRelation);
                    self.expr(target, Ctx::value(Type::Entity));
                    listed.push(format!(
                        "({}, {})",
                        self.name_text(relation),
                        self.slice(sp(self.ast.expression(target).span))
                    ));
                    self.record_def(relation)
                }
            };
            if let Some(value) = entry.value {
                self.expr_record(value, Ctx::value(Type::Error), record);
            }
        }
        listed
    }

    // ----- statements ----------------------------------------------------------------

    fn block(&mut self, id: BlockId) {
        let node = *self.ast.block(id);
        self.fold(node.span);
        let mark = self.scope.len();
        let block_span = sp(node.span);
        for &statement in self.ast.instructions(node.kind).to_vec().iter() {
            self.statement(statement, block_span);
        }
        self.scope.truncate(mark);
    }

    fn statement(&mut self, id: StmtId, block: model::Span) {
        let node = *self.ast.statement(id);
        match node.kind {
            Stmt::Block(inner) => self.block(inner),
            Stmt::Bind {
                mutable,
                name,
                ty,
                value,
            } => {
                let expect = ty.map_or(Type::Error, |t| self.type_ref(t, false));
                self.expr_record(
                    value,
                    Ctx::value(expect),
                    ty.and_then(|t| self.record_def(t.name)),
                );
                self.note(name, |_| Role::NewName);
                let fallback = if expect != Type::Error {
                    expect
                } else {
                    self.type_of(value)
                };
                let kind = if mutable {
                    LocalKind::Mut
                } else {
                    LocalKind::Let
                };
                self.declare_local(
                    name,
                    kind,
                    model::Span::new(node.span.end, block.end),
                    fallback,
                );
            }
            Stmt::Assign { target, value, .. } => {
                let mut ctx = Ctx::value(Type::Error);
                ctx.statement = true;
                self.expr(target, ctx);
                self.mark_write(target);
                let expect = self.type_of(target);
                self.expr(value, Ctx::value(expect));
            }
            Stmt::Expr(expr) => {
                let mut ctx = Ctx::value(Type::Error);
                ctx.statement = true;
                self.expr(expr, ctx);
            }
            Stmt::If {
                condition,
                body,
                alternative,
            } => {
                let mark = self.scope.len();
                self.condition(condition, sp(self.ast.block(body).span).end);
                self.block(body);
                self.scope.truncate(mark);
                match alternative {
                    Some(Else::Block(block)) => self.block(block),
                    Some(Else::If(statement)) => self.statement(statement, block),
                    None => {}
                }
            }
            Stmt::Unless {
                condition,
                otherwise,
            } => {
                let mark = self.scope.len();
                self.block(otherwise);
                self.scope.truncate(mark);
                self.condition(condition, block.end);
            }
            Stmt::While { condition, body } => {
                self.header_expr(condition, Type::Bool, true);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
            }
            Stmt::ParallelFor {
                index,
                start,
                end,
                partition,
                body,
            } => {
                let u32_ty = Type::Int {
                    signed: false,
                    bits: 32,
                };
                self.header_expr(start, u32_ty, true);
                self.header_expr(end, u32_ty, true);
                if let Some(args) = partition {
                    for arg in args {
                        self.expr(arg, Ctx::value(Type::Error));
                    }
                }
                let mark = self.scope.len();
                let scope = sp(self.ast.block(body).span);
                self.declare_local(index, LocalKind::Let, scope, u32_ty);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.scope.truncate(mark);
            }
            Stmt::Match {
                scrutinee, arms, ..
            } => {
                self.expr(scrutinee, Ctx::value(Type::Error));
                let ty = self.type_of(scrutinee);
                for arm in self.ast.arms(arms).to_vec() {
                    self.patterns(arm.patterns, ty);
                    self.block(arm.body);
                }
            }
            Stmt::Range {
                index,
                start,
                end,
                body,
            } => {
                let u32_ty = Type::Int {
                    signed: false,
                    bits: 32,
                };
                self.header_expr(start, u32_ty, true);
                self.header_expr(end, u32_ty, true);
                let mark = self.scope.len();
                let scope = sp(self.ast.block(body).span);
                self.declare_local(index, LocalKind::Let, scope, u32_ty);
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.scope.truncate(mark);
            }
            Stmt::For {
                terms,
                query,
                source: Some(source),
                filter,
                body,
            } if query.is_none_or(|name| self.names_elements(name)) => {
                self.header_expr(source, Type::Error, true);
                let element = match self.type_of(source) {
                    Type::Buffer(id) | Type::Array(id) => self
                        .ix
                        .arrays
                        .get(id.index())
                        .map_or(Type::Error, |array| array.element),
                    _ => Type::Error,
                };
                let mark = self.scope.len();
                let scope = sp(self.ast.block(body).span);
                let terms = self.ast.terms(terms).to_vec();
                for (at, term) in terms.iter().enumerate() {
                    if let Selector::Name(name) = term.selector {
                        self.note(name, |_| Role::NewName);
                        let ty = if at + 1 < terms.len() {
                            Type::Int {
                                signed: false,
                                bits: 32,
                            }
                        } else {
                            element
                        };
                        let local = self.declare_local(name, LocalKind::Binding, scope, ty);
                        // The checker keeps the index of the element here.
                        self.ix.locals[local as usize].ty = ty;
                    }
                }
                if let Some(filter) = filter {
                    self.header_expr(filter, Type::Bool, true);
                }
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.scope.truncate(mark);
            }
            Stmt::For {
                terms,
                query,
                filter,
                body,
                ..
            } => {
                let mark = self.scope.len();
                let scope = sp(self.ast.block(body).span);
                match query {
                    Some(query) => {
                        let target = self.global(query, Want::Query, |_| Role::Query);
                        let bindings = match target {
                            Target::Def(def) => self.query_binding_types(def),
                            _ => Vec::new(),
                        };
                        let numbered = self
                            .ast
                            .terms(terms)
                            .iter()
                            .filter(|term| term.binding.is_none())
                            .count()
                            == bindings.len() + 1
                            && matches!(target, Target::Def(_));
                        let mut position = 0;
                        for term in self.ast.terms(terms).to_vec() {
                            if let Selector::Name(name) = term.selector {
                                if let Some(alias) = term.binding {
                                    self.note(alias, |_| Role::NewName);
                                    self.note(name, |_| Role::QueryMember);
                                    let local = self.declare_local(
                                        alias,
                                        LocalKind::Binding,
                                        scope,
                                        Type::Int {
                                            signed: false,
                                            bits: 32,
                                        },
                                    );
                                    if let Target::Def(query) = target
                                        && let Some(column) =
                                            self.ix.member(query, self.name_text(name))
                                    {
                                        self.push(
                                            sp(name.span),
                                            Target::Def(column),
                                            Access::Read,
                                            Want::Member,
                                        );
                                        if let Type::Buffer(id) = self.ix.def(column).ty
                                            && let Some(array) = self.ix.arrays.get(id.index())
                                        {
                                            self.ix.locals[local as usize].ty = array.element;
                                        }
                                    }
                                    continue;
                                }
                                let index = position;
                                position += 1;
                                self.note(name, |_| Role::NewName);
                                let fallback = if numbered && index == 0 {
                                    Type::Int {
                                        signed: false,
                                        bits: 32,
                                    }
                                } else {
                                    bindings
                                        .get(index - usize::from(numbered))
                                        .copied()
                                        .unwrap_or(Type::Error)
                                };
                                self.declare_local(name, LocalKind::Binding, scope, fallback);
                            }
                        }
                    }
                    None => self.terms(terms, Some(scope)),
                }
                if let Some(filter) = filter {
                    self.header_expr(filter, Type::Bool, true);
                }
                self.loops += 1;
                self.block(body);
                self.loops -= 1;
                self.scope.truncate(mark);
            }
            Stmt::Return(value) => {
                if let Some(value) = value {
                    let expect = self.def.map_or(Type::Error, |d| self.ix.def(d).ty);
                    self.expr(value, Ctx::value(expect));
                }
            }
            Stmt::Break | Stmt::Continue | Stmt::Stop => {}
            Stmt::Emit { event, args } => {
                let target = self.global(event, Want::Event, |_| Role::Event);
                let args = self.ast.args(args).to_vec();
                let fields: Vec<Type> = match target {
                    Target::Def(def) => self.field_types(def),
                    _ => Vec::new(),
                };
                for (index, &arg) in args.iter().enumerate() {
                    let expect = fields.get(index).copied().unwrap_or(Type::Error);
                    self.expr(arg, Ctx::value(expect));
                }
                if let Target::Def(def) = target {
                    let open = self.find_after(event.span.end, '(');
                    self.call_site(Callee::Record(def), open, node.span.end, &args, None);
                }
            }
            Stmt::Transition { state, variant } => self.state_variant(state, variant),
            Stmt::Despawn(value) => self.expr(value, Ctx::value(Type::Entity)),
        }
    }

    /// The names that a condition binds are visible until `end`.
    fn condition(&mut self, condition: Condition, end: u32) {
        let after = |span: recs::source::Span| model::Span::new(span.end, end.max(span.end));
        match condition {
            Condition::Chain(parts) => {
                for part in self.ast.conditions(parts).to_vec() {
                    self.condition(part, end);
                }
            }
            Condition::Value(value) => self.header_expr(value, Type::Bool, true),
            Condition::Group { source, bindings } => {
                self.expr(source, Ctx::value(Type::Entity));
                for item in self.ast.groups(bindings).to_vec() {
                    self.key(WorldKey::Component(item.component));
                    self.note(item.name, |_| Role::NewName);
                    let ty = self.record_def(item.component).map_or(Type::Error, |id| {
                        Type::Record(DeclId::from_index(id as usize))
                    });
                    self.declare_local(item.name, LocalKind::Alias, after(item.name.span), ty);
                }
            }
            Condition::Let { binding, value, .. } => {
                self.expr(value, Ctx::value(Type::Error));
                // `id.has(A)` binds nothing that the program names.
                if self.ast.expression(value).span == binding.span {
                    return;
                }
                self.note(binding, |_| Role::NewName);
                let ty = self.type_of(value);
                self.declare_local(binding, LocalKind::Alias, after(binding.span), ty);
            }
            Condition::View { binding, value, .. } => {
                self.note(binding, |_| Role::NewName);
                let ty = match self.ast.expression(value).kind {
                    Expr::Member { field, .. } => self.payload(field),
                    _ => Type::Error,
                };
                let local = self.declare_local(binding, LocalKind::Alias, after(binding.span), ty);
                self.ix.locals[local as usize].ty = ty;
            }
            Condition::First { names, search } => {
                self.expr(search, Ctx::value(Type::Error));
                let Expr::Search(index) = self.ast.expression(search).kind else {
                    return;
                };
                let known = self.search_names(index);
                for term in self.ast.terms(names).to_vec() {
                    let Selector::Name(name) = term.selector else {
                        continue;
                    };
                    self.note(name, |_| Role::NewName);
                    let ty = (known.iter())
                        .find(|(known, _)| known.symbol == name.symbol)
                        .map_or(Type::Error, |&(_, ty)| ty);
                    self.declare_local(name, LocalKind::Alias, after(name.span), ty);
                }
            }
        }
    }

    /// The names that the rows of a search bind, with their types.
    fn search_names(&self, index: u32) -> Vec<(Name, Type)> {
        let search = self.ast.searches[index as usize];
        let terms = match search.query {
            None => search.terms,
            Some(query) => {
                let Some(terms) = self
                    .ast
                    .declarations()
                    .find_map(|(_, node)| match node.kind {
                        Decl::Query { name, terms, .. } if name.symbol == query.symbol => {
                            Some(terms)
                        }
                        _ => None,
                    })
                else {
                    return Vec::new();
                };
                terms
            }
        };
        let mut names = Vec::new();
        for term in self.ast.terms(terms) {
            let ty = match term.selector {
                Selector::Name(name) if self.name_text(name) == "entity" => Type::Entity,
                Selector::From(_) => continue,
                Selector::Name(name)
                | Selector::Lookup {
                    component: name, ..
                }
                | Selector::Pair { relation: name, .. } => self.ix.type_name(self.name_text(name)),
            };
            names.extend(term.binding.map(|name| (name, ty)));
            if let Selector::Pair {
                target: QueryTarget::Binding(name),
                ..
            } = term.selector
            {
                names.push((name, Type::Entity));
            }
        }
        names
    }

    fn search(&mut self, index: u32, span: recs::source::Span) {
        let search = self.ast.searches[index as usize];
        let mark = self.scope.len();
        let scope = sp(span);
        match search.query {
            None => self.terms(search.terms, Some(scope)),
            Some(query) => {
                self.global(query, Want::Query, |_| Role::Query);
                // The names belong to the query: they are not declared again.
                for (name, ty) in self.search_names(index) {
                    let id = self.ix.locals.len() as LocalId;
                    self.ix.locals.push(Local {
                        name: self.name_text(name).to_owned(),
                        span: sp(name.span),
                        kind: LocalKind::Binding,
                        ty,
                        scope,
                        owner: self.def,
                    });
                    self.scope.push(id);
                }
            }
        }
        if let Some(filter) = search.filter {
            self.header_expr(filter, Type::Bool, true);
        }
        if let Some(key) = search.key {
            self.header_expr(key, Type::Error, true);
        }
        self.scope.truncate(mark);
    }

    fn query_binding_types(&self, query: DefId) -> Vec<Type> {
        // Bindings are computed after the walk; derive them now from terms.
        let Decl::Query { terms, .. } = self
            .ast
            .declaration(DeclId::from_index(query as usize))
            .kind
        else {
            return Vec::new();
        };
        let mut types = Vec::new();
        for term in self.ast.terms(terms) {
            if term.filter == Filter::Excluded || matches!(term.selector, Selector::From(_)) {
                continue;
            }
            let selector_ty = match term.selector {
                Selector::Name(name)
                | Selector::Lookup {
                    component: name, ..
                } => self.ix.type_name(self.name_text(name)),
                Selector::Pair { relation, .. } => self.ix.type_name(self.name_text(relation)),
                Selector::From(_) => unreachable!("left out above"),
            };
            if term.binding.is_some() {
                types.push(selector_ty);
            }
            if let Selector::Pair {
                target: QueryTarget::Binding(_),
                ..
            } = term.selector
            {
                types.push(Type::Entity);
            }
        }
        types
    }

    fn field_types(&self, def: DefId) -> Vec<Type> {
        self.ix
            .def(def)
            .members
            .iter()
            .map(|&m| self.ix.def(m).ty)
            .collect()
    }

    fn mark_write(&mut self, target: ExprId) {
        let node = self.ast.expression(target);
        let span = match node.kind {
            Expr::Name(name) => name.span,
            Expr::Member { field, .. } => field.span,
            Expr::Group(inner) => return self.mark_write(inner),
            _ => return,
        };
        let span = sp(span);
        if let Some(reference) = self.ix.refs.iter_mut().rev().find(|r| r.span == span) {
            reference.access = Access::Write;
        }
    }

    // ----- expressions ---------------------------------------------------------------

    fn find_after(&self, offset: u32, ch: char) -> u32 {
        self.text
            .get(offset as usize..)
            .and_then(|rest| rest.find(ch))
            .map_or(offset, |i| offset + i as u32)
    }

    fn call_site(
        &mut self,
        callee: Callee,
        open: u32,
        end: u32,
        args: &[ExprId],
        names: Option<Vec<Option<String>>>,
    ) {
        let args = args
            .iter()
            .enumerate()
            .map(|(i, &arg)| {
                let node = self.ast.expression(arg);
                Arg {
                    span: sp(node.span),
                    name: names.as_ref().and_then(|n| n.get(i).cloned().flatten()),
                    plain: match node.kind {
                        Expr::Name(name) => Some(self.name_text(name).to_owned()),
                        Expr::Member { field, .. } => Some(self.name_text(field).to_owned()),
                        _ => None,
                    },
                }
            })
            .collect();
        self.ix.calls.push(CallSite {
            callee,
            span: model::Span::new(open, end),
            args,
        });
    }

    /// An expression that may be a record literal of a type known from context.
    fn expr_record(&mut self, id: ExprId, ctx: Ctx, record: Option<DefId>) {
        let node = *self.ast.expression(id);
        if let Expr::Record { ty: None, fields } = node.kind {
            self.record(node.span, fields, record);
        } else {
            self.expr(id, ctx);
        }
    }

    fn record(
        &mut self,
        span: recs::source::Span,
        fields: List<ValueField>,
        record: Option<DefId>,
    ) {
        self.fold(span);
        let fields = self.ast.values(fields).to_vec();
        let members: Vec<DefId> = record
            .map(|r| self.ix.def(r).members.clone())
            .unwrap_or_default();
        let used: Vec<String> = fields
            .iter()
            .filter_map(|f| f.name.map(|n| self.name_text(n).to_owned()))
            .collect();
        let mut names = Vec::with_capacity(fields.len());
        for (index, field) in fields.iter().enumerate() {
            let member = match field.name {
                Some(name) if self.name_text(name) == ".." => {
                    let ty = record.map_or(Type::Error, |r| {
                        Type::Record(DeclId::from_index(r as usize))
                    });
                    self.expr_record(field.value, Ctx::value(ty), None);
                    names.push(None);
                    continue;
                }
                Some(name) if self.name_text(name) == "__state" => {
                    names.push(None);
                    continue;
                }
                Some(name) if record.is_some_and(|r| self.ix.machines.contains_key(&r)) => {
                    let payload = self.ix.record(self.payload(name));
                    if let Expr::Record { fields, .. } = self.ast.expression(field.value).kind {
                        self.record(self.ast.expression(field.value).span, fields, payload);
                    }
                    names.push(None);
                    continue;
                }
                Some(name) => {
                    let used = used.clone();
                    self.note(name, |_| Role::RecordField { record, used });
                    let text = self.name_text(name);
                    let member = record.and_then(|r| self.ix.member(r, text));
                    let target = member.map_or(Target::Unresolved, Target::Def);
                    self.push(sp(name.span), target, Access::Write, Want::Member);
                    names.push(Some(text.to_owned()));
                    member
                }
                None => {
                    if let Expr::Name(name) = self.ast.expression(field.value).kind {
                        let used = used.clone();
                        self.note(name, |_| Role::RecordField { record, used });
                    }
                    names.push(None);
                    members.get(index).copied()
                }
            };
            let expect = member.map_or(Type::Error, |m| self.ix.def(m).ty);
            let nested = member.and_then(|m| self.ix.record(self.ix.def(m).ty));
            self.expr_record(field.value, Ctx::value(expect), nested);
        }
        if let Some(record) = record {
            let open = self.find_after(span.start, '{');
            let values: Vec<ExprId> = fields.iter().map(|f| f.value).collect();
            self.call_site(Callee::Record(record), open, span.end, &values, Some(names));
        }
    }

    fn expr(&mut self, id: ExprId, ctx: Ctx) {
        // Left-associative and postfix chains can exceed the parser's nesting depth.
        if self.expr_depth >= 384 {
            return;
        }
        self.expr_depth += 1;
        self.expr_inner(id, ctx);
        self.expr_depth -= 1;
    }

    fn expr_inner(&mut self, id: ExprId, ctx: Ctx) {
        if let Some((_, scenes)) = self.ast.editor_scenes()
            && let Some(&(base, field)) = scenes.resolved.get(&id)
        {
            self.member(base, field, ctx);
            return;
        }
        if let Some(scene) = self.spawns.get(&id).copied() {
            self.scene(scene, scene.base);
            return;
        }
        if let Expr::Call { callee, args } = self.ast.expression(id).kind
            && let Expr::Name(function) = self.ast.expression(callee).kind
            && let Some((_, component, path)) = (self.ast.optional.iter())
                .find(|(span, ..)| *span == function.span)
                .cloned()
        {
            let args = self.ast.args(args).to_vec();
            self.expr(args[0], Ctx::value(Type::Entity));
            self.key(WorldKey::Component(component));
            let mut owner = self.record_def(component);
            let mut ty = Type::Error;
            for field in path {
                let text = self.name_text(field);
                let member = owner.and_then(|owner| self.ix.member(owner, text));
                let target = member.map_or(Target::Unresolved, Target::Def);
                self.push(sp(field.span), target, Access::Read, Want::Member);
                ty = member.map_or(Type::Error, |member| self.ix.def(member).ty);
                owner = self.ix.record(ty);
            }
            if let Some(&default) = args.get(1) {
                self.expr(default, Ctx::value(ty));
            }
            return;
        }
        let node = *self.ast.expression(id);
        match node.kind {
            Expr::Name(name) if self.name_text(name) == "_" => {}
            Expr::Name(name) => self.value_name(name, &ctx),
            Expr::Bool(_) | Expr::Number(_) => {}
            Expr::Search(index) => self.search(index, node.span),
            Expr::Extent(index) => {
                let extent = self.ast.extents[index as usize].clone();
                let mesh = match self.global(extent.mesh, Want::Prefab, |_| Role::Prefab) {
                    Target::Def(id) => Some(id),
                    _ => None,
                };
                self.scene_args(&extent.args, mesh);
            }
            Expr::If {
                condition,
                then,
                otherwise,
            } => {
                self.expr(condition, Ctx::value(Type::Bool));
                self.expr(then, Ctx::value(ctx.expect));
                self.expr(otherwise, Ctx::value(ctx.expect));
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee, Ctx::value(Type::Error));
                let ty = self.type_of(scrutinee);
                for arm in self.ast.value_arms(arms).to_vec() {
                    self.patterns(arm.patterns, ty);
                    self.expr(arm.value, Ctx::value(ctx.expect));
                }
            }
            Expr::ArrayFor {
                index,
                start,
                end,
                item,
            } => {
                let u32_type = Type::Int {
                    signed: false,
                    bits: 32,
                };
                self.expr(start, Ctx::value(u32_type));
                self.expr(end, Ctx::value(u32_type));
                let mark = self.scope.len();
                self.declare_local(
                    index,
                    LocalKind::Let,
                    sp(self.ast.expression(item).span),
                    u32_type,
                );
                self.expr(item, Ctx::value(Type::Error));
                self.scope.truncate(mark);
            }
            Expr::String(parts) => {
                for part in self.ast.parts(parts).to_vec() {
                    if let StringPart::Interpolation(inner) = part {
                        self.expr(inner, Ctx::value(Type::Error));
                    }
                }
            }
            Expr::Group(inner) => {
                let ctx = Ctx {
                    statement: false,
                    ..ctx
                };
                self.expr(inner, ctx)
            }
            Expr::Unary { op, arg } => {
                let expect = if op == Unary::Not {
                    Type::Bool
                } else {
                    ctx.expect
                };
                let mut inner = Ctx::value(expect);
                inner.condition = ctx.condition;
                self.expr(arg, inner);
            }
            Expr::Binary { op, left, right } => {
                let logic = matches!(op, Binary::And | Binary::Or);
                let comparison = matches!(
                    op,
                    Binary::Less
                        | Binary::LessEqual
                        | Binary::Greater
                        | Binary::GreaterEqual
                        | Binary::Equal
                        | Binary::NotEqual
                );
                let left_expect = if logic {
                    Type::Bool
                } else if comparison {
                    Type::Error
                } else {
                    ctx.expect
                };
                let mut left_ctx = Ctx::value(left_expect);
                left_ctx.condition = ctx.condition;
                left_ctx.statement = ctx.statement;
                self.expr(left, left_ctx);
                let right_expect = if logic {
                    Type::Bool
                } else {
                    self.type_of(left)
                };
                let mut right_ctx = Ctx::value(right_expect);
                right_ctx.condition = ctx.condition;
                self.expr(right, right_ctx);
            }
            Expr::Cast { value, ty } => {
                self.expr(value, Ctx::value(Type::Error));
                self.global(ty, Want::Type, |_| Role::Type {
                    cast: true,
                    borrow: false,
                });
            }
            Expr::Call { callee, args } => self.call(node.span, callee, args, ctx),
            Expr::Zero => {}
            // What the compiler writes about a machine: the uses of its
            // variants are listed apart.
            Expr::Member { base, field } if self.name_text(field) == "__state" => {
                if !self.hidden(base) {
                    self.expr(base, ctx);
                }
            }
            Expr::Member { base, .. } if self.hidden(base) => {
                let name = self.slice(sp(node.span));
                if let Some(local) = self.find_local(name) {
                    self.push(
                        sp(node.span),
                        Target::Local(local),
                        Access::Read,
                        Want::Value,
                    );
                }
            }
            Expr::Member { base, field }
                if matches!(self.ast.expression(base).kind, Expr::Name(name)
                    if self.twins.contains_key(&name.symbol)) =>
            {
                let Expr::Name(name) = self.ast.expression(base).kind else {
                    unreachable!()
                };
                self.machine_variant(name, field);
            }
            Expr::Member { base, field } => self.member(base, field, ctx),
            Expr::Access { base, key } => {
                self.expr(base, Ctx::value(Type::Error));
                match key {
                    // An array indexed by a name, not a component access.
                    WorldKey::Component(name)
                        if matches!(self.type_of(base), Type::Array(_) | Type::Buffer(_)) =>
                    {
                        self.value_name(name, &Ctx::value(Type::Error))
                    }
                    _ => self.key(key),
                }
            }
            Expr::Index { base, index } => {
                self.expr(base, Ctx::value(Type::Error));
                self.expr(index, Ctx::value(Type::Error));
            }
            Expr::Array(items) => {
                let expect = match ctx.expect {
                    Type::Array(id) | Type::Buffer(id) => self
                        .ix
                        .arrays
                        .get(id.index())
                        .map_or(Type::Error, |a| a.element),
                    _ => Type::Error,
                };
                for &item in self.ast.args(items).to_vec().iter() {
                    self.expr(item, Ctx::value(expect));
                }
            }
            Expr::Repeat { value, count } => {
                self.expr(value, Ctx::value(Type::Error));
                self.expr(count, Ctx::value(Type::Error));
            }
            Expr::Pair { relation, target } => {
                let role = if ctx.command {
                    Role::CommandArg
                } else {
                    Role::PairRelation
                };
                self.global(relation, Want::Relation, |_| role);
                self.expr(target, Ctx::value(Type::Entity));
            }
            Expr::Record { ty, fields } => {
                let text = self.slice(sp(node.span));
                if text.starts_with('#') {
                    return;
                }
                if text.starts_with("place ") {
                    if let [_, path] = self.ast.values(fields) {
                        self.expr(path.value, Ctx::value(Type::Error));
                    }
                    return;
                }
                let record = ty.and_then(|t| {
                    let expect = ctx.expect;
                    self.global(t, Want::Type, |_| Role::Expr {
                        expect,
                        statement: false,
                        condition: false,
                    });
                    self.record_def(t)
                });
                self.record(node.span, fields, record);
            }
            Expr::Spawn { prefab, entries } => {
                if let Some(prefab) = prefab {
                    self.global(prefab, Want::Prefab, |_| Role::Prefab);
                }
                self.entries(entries);
            }
            Expr::Changed(paths) => {
                for &path in self.ast.args(paths).to_vec().iter() {
                    self.changed_path(path);
                }
            }
        }
    }

    fn changed_path(&mut self, id: ExprId) {
        let node = *self.ast.expression(id);
        match node.kind {
            Expr::Name(name) => {
                self.note(name, |_| Role::ChangedPath);
                self.resolve_value(name, Want::Value);
            }
            Expr::Member { base, field } => {
                self.changed_path(base);
                self.member_ref(base, field);
            }
            _ => {}
        }
    }

    fn key(&mut self, key: WorldKey) {
        match key {
            WorldKey::Component(name) => {
                self.global(name, Want::Component, |_| Role::AccessKey);
            }
            WorldKey::Pair { relation, target } => {
                self.global(relation, Want::Relation, |_| Role::PairRelation);
                self.expr(target, Ctx::value(Type::Entity));
            }
        }
    }

    /// Whether an expression is a name that only the compiler wrote.
    fn hidden(&self, id: ExprId) -> bool {
        matches!(self.ast.expression(id).kind, Expr::Name(name) if self.name_text(name) == "_")
    }

    fn value_name(&mut self, name: Name, ctx: &Ctx) {
        let role = if ctx.command {
            Role::CommandArg
        } else {
            Role::Expr {
                expect: ctx.expect,
                statement: ctx.statement,
                condition: ctx.condition,
            }
        };
        self.note(name, |_| role);
        let want = if ctx.command {
            Want::Component
        } else {
            Want::Value
        };
        self.resolve_value(name, want);
    }

    fn resolve_value(&mut self, name: Name, want: Want) -> Target {
        let text = self.name_text(name);
        let target = if let Some(id) = self.ast.persistent_global(name.symbol) {
            Target::Def(id.index() as DefId)
        } else if self.surface && matches!(text, "u" | "v") {
            Target::Builtin(Builtin::SurfaceAxis)
        } else if let Some(local) = self.find_local(text) {
            Target::Local(local)
        } else if let Some(builtin) = Builtin::value(text) {
            Target::Builtin(builtin)
        } else {
            self.ix.lookup(text).map_or(Target::Unresolved, Target::Def)
        };
        self.push(sp(name.span), target, Access::Read, want);
        target
    }

    fn call(&mut self, span: recs::source::Span, callee: ExprId, args: List<ExprId>, ctx: Ctx) {
        let args = self.ast.args(args).to_vec();
        if let Some((path, mix)) = self.ast.editor_tracks.get(&callee) {
            // Generated calls erase the target and repeat it for every key.
            let mut ty = self.ix.type_name(self.name_text(path[0]));
            let mut owner = self.ix.lookup(self.name_text(path[0]));
            for (i, &part) in path.iter().enumerate() {
                if i > 0 {
                    owner = self
                        .ix
                        .record(ty)
                        .and_then(|d| self.ix.member(d, self.name_text(part)));
                    ty = owner.map_or(Type::Error, |d| self.ix.def(d).ty);
                }
                let access = if i + 1 == path.len() {
                    Access::Write
                } else {
                    Access::Read
                };
                self.push(
                    sp(part.span),
                    owner.map_or(Target::Unresolved, Target::Def),
                    access,
                    if i == 0 {
                        Want::Component
                    } else {
                        Want::Member
                    },
                );
            }
            if let Some(mix) = mix {
                self.resolve_value(*mix, Want::Function);
            }
            if self
                .def
                .is_none_or(|d| self.ix.def(d).kind != DefKind::Animation)
            {
                self.expr(args[0], Ctx::value(Type::Entity));
            }
            self.expr(args[1], Ctx::value(ty));
            for &arg in &args[2..4] {
                if self.ast.expression(arg).span != span {
                    self.expr(arg, Ctx::value(Type::Duration));
                }
            }
            return;
        }
        let callee_node = *self.ast.expression(callee);
        let mut expects: Vec<Type> = Vec::new();
        let mut command = false;
        let site = match callee_node.kind {
            Expr::Name(name) => {
                let role = Role::Expr {
                    expect: ctx.expect,
                    statement: ctx.statement,
                    condition: ctx.condition,
                };
                self.note(name, |_| role);
                match self.resolve_value(name, Want::Function) {
                    Target::Def(def) if self.ix.def(def).kind == DefKind::Function => {
                        let signature = if args.len() <= 1 {
                            self.ix.def(def).primary_overload.unwrap_or(def)
                        } else {
                            def
                        };
                        expects = self
                            .ix
                            .def(signature)
                            .params
                            .iter()
                            .map(|&p| self.ix.local(p).ty)
                            .collect();
                        Some(Callee::Function { def, signature })
                    }
                    Target::Builtin(builtin) if builtin.is_function() => {
                        if matches!(builtin, Builtin::Min | Builtin::Max) {
                            expects = vec![ctx.expect, ctx.expect];
                        }
                        Some(Callee::Builtin(builtin))
                    }
                    _ => None,
                }
            }
            Expr::Member { base, field } => {
                let mut base_ctx = Ctx::value(Type::Error);
                base_ctx.statement = ctx.statement;
                self.expr(base, base_ctx);
                let base_ty = self.type_of(base);
                let state = self.state_of(base);
                self.note(field, |_| Role::Member {
                    base: base_ty,
                    state,
                    time: false,
                });
                let builtin = match self.name_text(field) {
                    "add" => Some(Builtin::Add),
                    "remove" => Some(Builtin::Remove),
                    "seconds" => Some(Builtin::Seconds),
                    _ => None,
                };
                let target = builtin.map_or(Target::Unresolved, Target::Builtin);
                self.push(sp(field.span), target, Access::Read, Want::Member);
                command = matches!(builtin, Some(Builtin::Add | Builtin::Remove));
                match builtin {
                    Some(Builtin::Add) => Some(Callee::Add),
                    Some(Builtin::Remove) => Some(Callee::Remove),
                    _ => None,
                }
            }
            _ => {
                self.expr(callee, Ctx::value(Type::Error));
                None
            }
        };
        // `e.add(Data, {..})` and `e.add((Rel, t), {..})` type their record.
        let command_record = if command {
            args.first()
                .and_then(|&first| match self.ast.expression(first).kind {
                    Expr::Name(name) => self.record_def(name),
                    Expr::Pair { relation, .. } => self.record_def(relation),
                    _ => None,
                })
        } else {
            None
        };
        for (index, &arg) in args.iter().enumerate() {
            let mut arg_ctx = Ctx::value(expects.get(index).copied().unwrap_or(Type::Error));
            arg_ctx.command = command && index == 0;
            if command && index == 1 {
                self.expr_record(arg, arg_ctx, command_record);
            } else {
                self.expr(arg, arg_ctx);
            }
        }
        if let Some(site) = site {
            let open = self.find_after(callee_node.span.end, '(');
            self.call_site(site, open, span.end, &args, None);
        }
    }

    fn state_of(&self, base: ExprId) -> Option<DefId> {
        let Expr::Name(name) = self.ast.expression(base).kind else {
            return None;
        };
        let text = self.name_text(name);
        if self.find_local(text).is_some() {
            return None;
        }
        let def = self.ix.lookup(text)?;
        if let Some(&state) = self.ix.machines.get(&def) {
            return Some(state);
        }
        matches!(self.ix.def(def).kind, DefKind::State | DefKind::Enum).then_some(def)
    }

    fn member(&mut self, base: ExprId, field: Name, ctx: Ctx) {
        let mut base_ctx = Ctx::value(Type::Error);
        base_ctx.statement = ctx.statement;
        base_ctx.condition = ctx.condition;
        self.expr(base, base_ctx);
        self.member_ref(base, field);
    }

    fn child_ref(&mut self, owner: DefId, field: Name) -> Target {
        self.note(field, |_| Role::EntityChildren(owner));
        let target = self
            .ix
            .scene_children
            .get(&owner)
            .and_then(|children| children.get(self.name_text(field)))
            .copied()
            .map_or(Target::Unresolved, Target::Def);
        self.push(sp(field.span), target, Access::Read, Want::Member);
        target
    }

    fn member_ref(&mut self, base: ExprId, field: Name) {
        if let Expr::Name(name) = self.ast.expression(base).kind
            && let Some(&owner) = self.entities.get(&name.symbol)
            && self.find_local(self.name_text(name)).is_none()
        {
            self.child_ref(owner, field);
            return;
        }
        if let Expr::Name(name) = self.ast.expression(base).kind {
            let name = self.name_text(name);
            if self.find_local(name).is_none()
                && let Some(query) = self.ix.lookup(name)
                && self.ix.def(query).kind == DefKind::Query
            {
                self.note(field, |_| Role::QueryMember);
                let target = match self.name_text(field) {
                    "count" => Target::Builtin(Builtin::QueryCount),
                    "nth" => Target::Builtin(Builtin::QueryNth),
                    _ => self
                        .ix
                        .member(query, self.name_text(field))
                        .map_or(Target::Unresolved, Target::Def),
                };
                self.push(sp(field.span), target, Access::Read, Want::Member);
                return;
            }
        }
        let base_ty = match (self.type_of(base), self.ast.expression(base).kind) {
            (Type::Error, Expr::Name(name)) => self
                .find_local(self.name_text(name))
                .map_or(Type::Error, |id| self.ix.local(id).ty),
            (ty, _) => ty,
        };
        let state = self.state_of(base);
        let time = matches!(self.ast.expression(base).kind, Expr::Name(n) if self.name_text(n) == "time" && self.find_local("time").is_none());
        self.note(field, |_| Role::Member {
            base: base_ty,
            state,
            time,
        });
        let text = self.name_text(field);
        let target = if let Some(state) = state {
            self.ix
                .member(state, text)
                .map_or(Target::Unresolved, Target::Def)
        } else if time {
            match text {
                "delta" => Target::Builtin(Builtin::Delta),
                "elapsed" => Target::Builtin(Builtin::Elapsed),
                "spent" => Target::Builtin(Builtin::Spent),
                "step" => Target::Builtin(Builtin::Step),
                "dt" => Target::Builtin(Builtin::Dt),
                "since" => Target::Builtin(Builtin::Since),
                _ => Target::Unresolved,
            }
        } else if text == "value"
            && matches!(base_ty, Type::Record(id) if self.ast.hidden.contains(&id))
        {
            return;
        } else if let Some(record) = self.ix.record(base_ty) {
            self.ix
                .member(record, text)
                .map_or(Target::Unresolved, Target::Def)
        } else {
            Target::Unresolved
        };
        self.push(sp(field.span), target, Access::Read, Want::Member);
    }

    // ----- comments ----------------------------------------------------------------------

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
