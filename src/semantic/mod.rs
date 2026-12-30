//! Name resolution, type checking and initial-world preparation.
mod analysis;
pub(crate) mod audio;
mod avatar;
mod body;
pub(crate) mod engine;
pub(crate) mod eval;
mod expr;
mod gltf;
mod graph;
mod instances;
pub(crate) mod numeric;
pub(crate) mod persist;
mod projection;
mod query;
mod search;
pub(crate) mod texture;
mod world;

use crate::hash::HashMap;

use crate::ir::{self, *};
use crate::source::{Diagnostic, Diagnostics, Source, Span};
use crate::syntax::ast::{self, *};

const I32: Type = Type::Int {
    signed: true,
    bits: 32,
};
const F64: Type = Type::Float { bits: 64 };

/// Lower an AST parsed from the supplied source.
pub fn analyze(source: &Source<'_>, ast: &Ast<'_>) -> Result<Hir, Vec<Diagnostic>> {
    let (hir, diagnostics) = analyze_recovering(source, ast);
    if diagnostics.is_empty() {
        Ok(hir)
    } else {
        Err(diagnostics)
    }
}

/// Resolve names and types without the scheduling and effect analyses.
/// Unlike `analyze`, it returns the HIR even when diagnostics are reported,
/// so tools can read types and resolutions from incomplete programs.
/// Erroneous values carry `Type::Error`.
pub fn check(source: &Source<'_>, ast: &Ast<'_>) -> (Hir, Vec<Diagnostic>) {
    if !ast.matches_source(source) {
        return (
            Hir::default(),
            vec![Diagnostic::new(
                "E006",
                start_of(source),
                "AST belongs to different source text",
            )],
        );
    }
    let (hir, diagnostics) = build_hir(source, ast);
    (hir, diagnostics.finish())
}

/// Run the full analysis and retain the HIR for editor features.
/// Use `check` for a partially parsed AST.
pub fn analyze_recovering(source: &Source<'_>, ast: &Ast<'_>) -> (Hir, Vec<Diagnostic>) {
    if !ast.matches_source(source) {
        return (
            Hir::default(),
            vec![Diagnostic::new(
                "E006",
                start_of(source),
                "AST belongs to different source text",
            )],
        );
    }

    let (mut hir, mut diagnostics) = build_hir(source, ast);
    if diagnostics.is_empty() {
        hir.analysis = analysis::run(&hir, &mut diagnostics);
        if !ast.tweens.is_empty() {
            resolve_tween_targets(ast, &mut hir, &mut diagnostics);
        }
        if diagnostics.is_empty() && !ast.ui_bindings.is_empty() {
            check_ui_bindings(ast, &mut hir, &mut diagnostics);
        }
        if let Some(engine) = &hir.engine {
            let mut reported = std::collections::HashSet::new();
            for effect in &hir.analysis.effects {
                if Some(effect.span) != engine.anchor
                    && let EffectKind::Access(path, AccessMode::Write)
                    | EffectKind::Acquire(path, AccessMode::Write, _) = effect.kind
                    && hir.analysis.accesses[path.index()]
                        .root
                        .resource()
                        .is_some_and(|id| engine.snapshot(id))
                    && reported.insert((effect.span.start, effect.span.end))
                {
                    diagnostics.push(Diagnostic::new(
                        "E338",
                        effect.span,
                        "computed engine components are read-only",
                    ));
                }
            }
        }
        if diagnostics.is_empty()
            && let Some(engine) = &hir.engine
            && !engine.surfaces.is_empty()
        {
            match crate::surface::translate(&hir, engine, crate::surface::PLAIN) {
                Ok(shader) => {
                    let engine = hir.engine.as_mut().unwrap();
                    engine.animated = shader.animated;
                    for (surface, sheer) in engine.surfaces.iter_mut().zip(shader.sheer) {
                        surface.sheer = sheer;
                    }
                }
                Err(errors) => errors.into_iter().for_each(|error| diagnostics.push(error)),
            }
        }
    }
    if diagnostics.is_empty()
        && let Err(error) = hir.verify(source)
    {
        diagnostics.push(Diagnostic::new(
            "I001",
            error
                .span
                .filter(|span| {
                    span.file == source.id() && source.text().get(span.range()).is_some()
                })
                .unwrap_or_else(|| start_of(source)),
            format!("internal compiler error: invalid HIR ({error})"),
        ));
    }
    (hir, diagnostics.finish())
}

// Follow the single entity argument of each clip through its play sites.
// A dynamic caller makes the field dynamic, even when other calls are static.
fn resolve_tween_targets(ast: &Ast<'_>, hir: &mut Hir, diagnostics: &mut Diagnostics) {
    let engine = hir.engine.as_mut().unwrap();
    let mut calls = HashMap::<_, Vec<ValueId>>::default();
    for value in &hir.values {
        if let Operation::Call(id, ref args) = value.operation
            && !args.is_empty()
        {
            calls
                .entry(id)
                .or_default()
                .push(hir.operands[args.start as usize]);
        }
    }
    let clips: HashMap<_, _> = ast
        .animations
        .iter()
        .map(|&id| (hir.declarations[id.index()].parameters.start, id))
        .collect();
    for track in &engine.tweens {
        if engine.snapshot(track.component) {
            diagnostics.push(Diagnostic::new(
                "E338",
                track.span,
                "computed engine components are read-only",
            ));
            continue;
        }
        let mut pending = calls.get(&track.start).cloned().unwrap_or_default();
        let mut targets = Vec::new();
        let mut visited = std::collections::HashSet::new();
        while let Some(value) = pending.pop() {
            match hir.values[value.index()].operation {
                Operation::Literal(Constant::Entity(id)) => targets.push(id),
                Operation::Global(id)
                    if matches!(
                        hir.declaration_info[id.index()].kind,
                        DeclarationKind::Entity
                    ) =>
                {
                    targets.push(id)
                }
                Operation::Local(local) if clips.contains_key(&local.0) => {
                    let clip = clips[&local.0];
                    if visited.insert(clip)
                        && let Some(sites) = calls.get(&clip)
                    {
                        pending.extend(sites);
                    }
                }
                _ => {
                    targets.clear();
                    break;
                }
            }
        }
        if !targets.is_empty() {
            targets.sort_unstable_by_key(|id| id.index());
            targets.dedup();
            engine.tween_targets.insert(track.tick, targets);
        }
    }
}

fn check_ui_bindings(ast: &Ast<'_>, hir: &mut Hir, diagnostics: &mut Diagnostics) {
    let ids: HashMap<_, _> = ast
        .declarations()
        .filter_map(|(id, node)| decl_name(node.kind).map(|name| (name.symbol, id)))
        .collect();
    let mut bindings = Vec::new();
    let tags: std::collections::HashSet<_> =
        ast.ui_bindings.iter().map(|(tag, _, _)| ids[tag]).collect();
    let mut owners = HashMap::<_, Vec<DeclId>>::default();
    for (id, node) in ast.declarations() {
        if let Decl::Entity { .. } = node.kind {
            let range = &hir.declarations[id.index()].initial_entries;
            for entry in &hir.initial_entries[range.start as usize..range.end as usize] {
                if let StaticKey::Component(tag) = entry.key
                    && tags.contains(&tag)
                {
                    owners.entry(tag).or_default().push(id);
                }
            }
        }
    }
    let engine = hir.engine.as_ref().unwrap();
    for &(tag, projection, writer) in &ast.ui_bindings {
        let reactive = projection != writer;
        let tag = ids[&tag];
        let writer = ids[&writer];
        let span = hir.declaration_info[writer.index()].span;
        for effect in hir.effects(hir.analysis.bodies[writer.index()].effects.clone()) {
            if let EffectKind::Access(path, AccessMode::Write) = effect.kind {
                let access = &hir.analysis.accesses[path.index()];
                if let AccessRoot::Data { data, .. } = access.root {
                    let field = access.fields.first().copied();
                    bindings.push(UiBinding {
                        writer,
                        reactive,
                        tag,
                        component: data,
                        field,
                        span,
                    });
                }
            }
        }
    }
    let mut destinations: HashMap<_, Vec<usize>> = HashMap::default();
    for (index, b) in bindings.iter().enumerate() {
        for &owner in owners.get(&b.tag).into_iter().flatten() {
            destinations
                .entry((owner, b.component))
                .or_default()
                .push(index);
        }
    }
    let mut edges = Vec::new();
    for (index, &(_, projection, _)) in ast.ui_bindings.iter().enumerate() {
        // A loop evaluates its value in the system that writes it.
        let projection = ids[&projection];
        let info = &hir.declarations[projection.index()];
        let mut pending = vec![if info.fields.is_empty() {
            hir.analysis.bodies[projection.index()].effects.clone()
        } else {
            hir.analysis.projection_bodies[info.fields.start as usize]
                .effects
                .clone()
        }];
        let mut visited = std::collections::HashSet::new();
        while let Some(range) = pending.pop() {
            for effect in hir.effects(range) {
                let (EffectKind::Access(path, AccessMode::Read)
                | EffectKind::Acquire(path, AccessMode::Read, _)) = effect.kind
                else {
                    continue;
                };
                let access = &hir.analysis.accesses[path.index()];
                if let AccessRoot::Global(id) = access.root
                    && visited.insert(id)
                {
                    pending.push(hir.analysis.bodies[id.index()].effects.clone());
                }
                let AccessRoot::Data { data, source, .. } = access.root else {
                    continue;
                };
                if engine.ui_results.contains(&Some(data)) {
                    diagnostics.push(
                        Diagnostic::new(
                            "E339",
                            effect.span,
                            "UI bindings cannot read layout outputs",
                        )
                        .note(
                            hir.declaration_info[projection.index()].span,
                            "binding declared here",
                        ),
                    );
                }
                let reads = match &source {
                    EntityIdentity::Static(owner) => std::slice::from_ref(owner),
                    EntityIdentity::Row(_) => bindings
                        .get(index)
                        .and_then(|b| owners.get(&b.tag))
                        .map_or(&[][..], Vec::as_slice),
                    _ => &[],
                };
                for &owner in reads {
                    let Some(sources) = destinations.get(&(owner, data)) else {
                        continue;
                    };
                    for &dependency in sources {
                        if access.fields.first().is_none_or(|f| {
                            bindings[dependency].field.is_none_or(|bound| *f == bound)
                        }) {
                            edges.push((index, dependency));
                        }
                    }
                }
            }
        }
    }
    let groups = graph::strongly_connected(ast.ui_bindings.len(), edges.iter().copied());
    for (a, b) in edges {
        if groups[a] == groups[b]
            && let Some(binding) = bindings.get(a)
        {
            diagnostics.push(
                Diagnostic::new("E339", binding.span, "cyclic property binding")
                    .note(bindings[b].span, "dependency in this cycle"),
            );
        }
    }
    for effect in &hir.analysis.effects {
        let path = match effect.kind {
            EffectKind::Access(path, AccessMode::Write)
            | EffectKind::Structure(Structural::Remove(path) | Structural::Add(path)) => path,
            _ => continue,
        };
        let access = &hir.analysis.accesses[path.index()];
        let AccessRoot::Data {
            data,
            source: EntityIdentity::Static(owner),
            ..
        } = access.root
        else {
            continue;
        };
        if let Some(fields) = destinations.get(&(owner, data))
            && let Some(binding) = fields.iter().map(|&i| &bindings[i]).find(|b| {
                access
                    .fields
                    .first()
                    .is_none_or(|f| b.field.is_none_or(|bound| *f == bound))
            })
        {
            diagnostics.push(
                Diagnostic::new(
                    "E339",
                    effect.span,
                    "cannot overwrite or remove a bound property",
                )
                .note(binding.span, "binding declared here")
                .note(
                    hir.declaration_info[owner.index()].span,
                    "owner instantiated here",
                ),
            );
        }
    }
    hir.engine.as_mut().unwrap().bindings = bindings;
}

fn start_of(source: &Source<'_>) -> Span {
    Span {
        file: source.id(),
        start: 0,
        end: 0,
    }
}

fn build_hir(source: &Source<'_>, ast: &Ast<'_>) -> (Hir, Diagnostics) {
    let mut checker = checker(source, ast);
    checker.collect();
    checker.collect_projections();
    for (id, node) in ast.declarations() {
        if let Decl::Query { terms, locals, .. } = node.kind {
            let query = checker.query(terms, false);
            checker.hir.declarations[id.index()].query = Some(query);
            if locals.start != locals.end {
                if !checker.dense_query_domain(query) {
                    checker.error("E305", node.span, "query locals require a single-entity query without changed, relation or projection terms");
                }
                let mut names = std::collections::HashSet::new();
                for index in locals.start..locals.end {
                    let Decl::QueryLocal { name, .. } =
                        ast.declaration(DeclId::from_index(index as usize)).kind
                    else {
                        unreachable!();
                    };
                    if !names.insert(name.symbol)
                        || matches!(checker.spelling(name), "count" | "nth" | "index")
                    {
                        checker.error("E301", name.span, "duplicate or reserved query local name");
                    }
                }
                checker
                    .hir
                    .query_locals
                    .insert(query.index(), locals.start..locals.end);
            }
        }
    }
    for (event, node) in ast.declarations() {
        if let Decl::MembershipEvent { query, entering } = node.kind
            && let Some(id) = checker.expect_decl(query, "a named query", |kind| {
                matches!(kind, Decl::Query { .. })
            })
            && let Some(id) = checker.hir.declarations[id.index()].query
        {
            if checker.dense_query_domain(id) {
                checker.hir.membership_events.entry(id.index()).or_default()
                    [usize::from(!entering)] = Some(event);
            } else {
                checker.error("E305", query.span, "membership handlers require a single-entity query without changed, relation or projection terms");
            }
        }
    }
    for index in checker.dependency_order() {
        checker.resolve(DeclId::from_index(index));
    }
    checker.check_overloads();
    checker.check_calls();
    checker.check_record_types();
    checker.prepare();
    // A folded call can erase a dependency on an iteration literal.
    #[cfg(feature = "native")]
    eval::bake_spawns(&mut checker);
    eval::fold_calls(&mut checker);
    engine::validate_initial_scene(&checker.hir, &mut checker.diagnostics);
    if checker.diagnostics.is_empty() {
        checker.hir.persist = persist::plan(source, ast, &checker.hir, &mut checker.diagnostics);
    }
    (checker.hir, checker.diagnostics)
}

/// Native types whose literals are paths to embedded files.
fn asset(name: &str) -> Option<Type> {
    Some(match name {
        "AudioClip" => Type::AudioClip,
        "AvatarModel" => Type::AvatarModel,
        "AnimationClip" => Type::AnimationClip,
        "MeshFile" => Type::MeshFile,
        "Texture" => Type::Texture,
        _ => return None,
    })
}

fn checker<'a, 'src>(source: &'a Source<'src>, ast: &'a Ast<'src>) -> Checker<'a, 'src> {
    let count = ast.declarations().len();
    let mut checker = Checker {
        ast,
        source,
        asset_paths: HashMap::default(),
        clip_samples: 0,
        hir: Hir::default(),
        diagnostics: Diagnostics::default(),
        symbols: vec![None; ast.symbol_count()],
        members: HashMap::default(),
        pending_defaults: Vec::new(),
        buffer_fields: Vec::new(),
        parallel_index: None,
        searches: HashMap::default(),
        iterated: Vec::new(),
        body_exit: None,
        projection_exprs: Vec::new(),
        projection_names: HashMap::default(),
        projection_stack: Vec::new(),
        projection: None,
        visits: vec![Visit::New; count],
        scope: Scope::new(ast.symbol_count()),
        depth: 0,
        function: None,
        returns: None,
        pending_returns: Vec::new(),
        return_floor: 0,
        loops: Vec::new(),
        step_owner: None,
        step_reads: Vec::new(),
        initial: Initial::Runtime,
        calls: Vec::new(),
        has_constant_functions: false,
        runtime_defaults: Vec::new(),
        mirrors: Default::default(),
        iterations: Vec::new(),
        entry_values: HashMap::default(),
        active: Vec::new(),
        binary_stack: Vec::new(),
        cast_stack: Vec::new(),
        operators: HashMap::default(),
        overloads: HashMap::default(),
        array_ids: HashMap::default(),
        array_indices: Vec::new(),
        array_items: 0,
        parallel_depth: 0,
        parallel_local_floor: 0,
        placing: false,
        missing: None,
        extents: HashMap::default(),
    };
    checker
        .hir
        .declarations
        .resize_with(count, Default::default);
    if ast.engine.is_some() {
        checker.hir.engine = Some(Engine {
            anchor: ast.engine,
            ..Engine::default()
        });
    }
    checker
}

/// Evaluates the constants that shape a scene expansion: loop bounds and
/// arrays. The program's constants are resolved once per expansion, so each
/// request checks and evaluates only its own expression.
#[derive(Default)]
pub(crate) struct SceneConstants {
    parked: Option<(Parked, eval::Calls)>,
    /// Whether resolving the program's constants reported errors. Every
    /// request then fails, as the errors were reported with the first one.
    failed: bool,
    /// Calls recorded while resolving the program. Calls in a requested
    /// expression are not checked.
    calls: usize,
    /// Steps of every constant function called so far.
    pub(crate) steps: u64,
}

/// Why a scene constant has no value.
pub(crate) enum NoConstant {
    /// It reads the size of a mesh that is not built yet, by extent.
    Extent(u32),
    Invalid(Vec<Diagnostic>),
}

/// The expected type of a constant that describes a mesh.
#[derive(Clone, Copy)]
pub(crate) enum Expect {
    Any,
    F32,
    U32,
    I32,
    Bool,
    Record(Symbol),
}

/// The content of a constant, without its types.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Data {
    Number(f64),
    Bool(bool),
    Items(Vec<Data>),
}

impl Data {
    fn read(hir: &Hir, id: ConstantId) -> Option<Self> {
        Some(match &hir.constants[id.index()] {
            Constant::Int(v) => Self::Number(*v as f64),
            Constant::F32(v) => Self::Number(f64::from(*v)),
            Constant::F64(v) => Self::Number(*v),
            Constant::Bool(v) => Self::Bool(*v),
            Constant::Record { fields: items, .. } | Constant::Array { items, .. } => Self::Items(
                hir.constant_fields[items.start as usize..items.end as usize]
                    .iter()
                    .map(|&id| Self::read(hir, id))
                    .collect::<Option<_>>()?,
            ),
            _ => return None,
        })
    }
}

impl SceneConstants {
    pub(crate) fn bound(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
    ) -> Result<u32, NoConstant> {
        self.constant(
            source,
            ast,
            expression,
            Expect::U32,
            "expected a constant u32 range bound",
            |hir, id| match &hir.constants[id.index()] {
                Constant::Int(number) => u32::try_from(*number).ok(),
                _ => None,
            },
        )
    }

    pub(crate) fn condition(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
    ) -> Result<bool, NoConstant> {
        self.constant(
            source,
            ast,
            expression,
            Expect::Bool,
            "expected a constant bool condition",
            |hir, id| match &hir.constants[id.index()] {
                Constant::Bool(value) => Some(*value),
                _ => None,
            },
        )
    }

    pub(crate) fn array(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
    ) -> Result<(u32, Option<DeclId>), NoConstant> {
        self.constant(
            source,
            ast,
            expression,
            Expect::Any,
            "expected a constant array",
            |hir, value| {
                let Constant::Array { ty, .. } = &hir.constants[value.index()] else {
                    return None;
                };
                let array = hir.arrays[ty.index()];
                Some((array.length, array.index))
            },
        )
    }

    pub(crate) fn data(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
        expect: Expect,
    ) -> Result<Data, NoConstant> {
        self.constant(
            source,
            ast,
            expression,
            expect,
            "expected a constant value",
            Data::read,
        )
    }

    /// The value of an expression at many points. `axes` are constants of
    /// the program that take the coordinates of each point.
    pub(crate) fn samples<const N: usize>(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
        expect: Expect,
        axes: [Symbol; N],
        points: &[[Constant; N]],
    ) -> Result<Vec<Data>, NoConstant> {
        self.with(
            source,
            ast,
            expression,
            expect,
            |checker, evaluator, value| {
                let axes = axes.map(|axis| checker.symbols[axis.index()]);
                if axes.contains(&None) {
                    return None;
                }
                evaluator.samples(checker, value, axes.map(Option::unwrap), points)
            },
        )
    }

    fn constant<T>(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
        expect: Expect,
        message: &'static str,
        extract: impl FnOnce(&Hir, ConstantId) -> Option<T>,
    ) -> Result<T, NoConstant> {
        self.with(
            source,
            ast,
            expression,
            expect,
            |checker, evaluator, value| {
                let result = evaluator
                    .evaluate(checker, value)
                    .and_then(|result| extract(&checker.hir, result));
                if result.is_none() && checker.diagnostics.is_empty() && checker.missing.is_none() {
                    checker.error("E209", ast.expression(expression).span, message);
                }
                result
            },
        )
    }

    fn with<T>(
        &mut self,
        source: &Source<'_>,
        ast: &Ast<'_>,
        expression: ExprId,
        expect: Expect,
        evaluate: impl FnOnce(&mut Checker<'_, '_>, &mut eval::Calls, ValueId) -> Option<T>,
    ) -> Result<T, NoConstant> {
        let (mut checker, mut evaluator) = match self.parked.take() {
            Some((parked, evaluator)) => {
                let mut checker = Checker::resume(parked, source, ast);
                checker.admit();
                (checker, evaluator)
            }
            None => {
                let mut checker = checker(source, ast);
                checker.placing = true;
                checker.collect();
                for index in checker.dependency_order() {
                    let id = DeclId::from_index(index);
                    if matches!(
                        ast.declaration(id).kind,
                        Decl::Global { mutable: false, .. } | Decl::Function { constant: true, .. }
                    ) {
                        checker.resolve(id);
                    }
                }
                checker.check_calls();
                checker.initial = Initial::Const;
                checker.lower_defaults();
                self.failed = !checker.diagnostics.is_empty();
                self.calls = checker.calls.len();
                let evaluator = eval::Calls::new(checker.hir.values.len());
                (checker, evaluator)
            }
        };
        let expected = match expect {
            Expect::Any => None,
            Expect::F32 => Some(Type::Float { bits: 32 }),
            Expect::U32 => Some(U32),
            Expect::I32 => Some(I32),
            Expect::Bool => Some(Type::Bool),
            Expect::Record(symbol) => checker.symbols[symbol.index()].map(Type::Record),
        };
        let value = checker.owned(expression, expected, true);
        checker.lower_defaults();
        checker.calls.truncate(self.calls);
        let mut result = None;
        if !self.failed && checker.diagnostics.is_empty() {
            evaluator.extend(checker.hir.values.len());
            result = evaluate(&mut checker, &mut evaluator, value);
            self.steps += evaluator.take_steps();
        }
        let missing = checker.missing.take();
        let diagnostics = std::mem::take(&mut checker.diagnostics).finish();
        self.parked = Some((checker.park(), evaluator));
        match (result, missing) {
            (_, Some(extent)) => Err(NoConstant::Extent(extent)),
            (Some(result), _) => Ok(result),
            _ => Err(NoConstant::Invalid(diagnostics)),
        }
    }
}

fn declaration_kind(decl: Decl) -> DeclarationKind {
    match decl {
        Decl::Struct { .. } => DeclarationKind::Component,
        Decl::Tag { .. } => DeclarationKind::Tag,
        Decl::Relation {
            exclusive, acyclic, ..
        } => DeclarationKind::Relation { exclusive, acyclic },
        Decl::Event { .. } | Decl::MembershipEvent { .. } => DeclarationKind::Event,
        Decl::Global { mutable, .. } => DeclarationKind::Global { mutable },
        Decl::QueryLocal { .. } => DeclarationKind::Global { mutable: true },
        Decl::Entity { .. } => DeclarationKind::Entity,
        Decl::Prefab { .. } => DeclarationKind::Prefab,
        Decl::Function { .. } => DeclarationKind::Function,
        Decl::Query { .. } => DeclarationKind::Query,
        Decl::State { .. } => DeclarationKind::State,
        Decl::Enum { .. } => DeclarationKind::Enum,
        Decl::Phase { .. } => DeclarationKind::Phase,
        Decl::System { .. } => DeclarationKind::System,
        Decl::Handler { .. } => DeclarationKind::Handler,
        Decl::Derive { .. } => DeclarationKind::Derive,
        Decl::Projection { .. } => DeclarationKind::Projection,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Visit {
    New,
    Active,
    Done,
}

#[derive(Clone, Copy, PartialEq)]
enum Initial {
    Runtime,
    Static,
    Const,
    Function,
}

type ScopedLocal = (LocalId, usize);

struct Scope {
    columns: HashMap<LocalId, DeclId>,
    /// Locals that hold the index of an element and are read as the element:
    /// the buffer or array, and whether it can be written.
    elements: HashMap<LocalId, (ValueId, bool)>,
    /// Locals that stand for a place: the place, and whether it can be written.
    views: HashMap<LocalId, (ValueId, bool)>,
    /// Locals that hold the index of a loop. Alone where a float is expected,
    /// they convert to it.
    counters: std::collections::HashSet<LocalId>,
    names: Vec<Option<ScopedLocal>>,
    changes: Vec<(Symbol, LocalId, Option<ScopedLocal>)>,
    floor: usize,
    marks: Vec<usize>,
}

impl Scope {
    fn new(symbols: usize) -> Self {
        Self {
            columns: HashMap::default(),
            elements: HashMap::default(),
            views: HashMap::default(),
            counters: Default::default(),
            // The last one is the name that no program can write.
            names: vec![None; symbols + 1],
            changes: Vec::new(),
            marks: Vec::new(),
            floor: 0,
        }
    }
    fn point(&self, end: usize) -> Option<LocalId> {
        (end > self.floor).then(|| self.changes[end - 1].1)
    }

    fn get(&self, symbol: Symbol) -> Option<LocalId> {
        self.names[symbol.index()]
            .filter(|&(_, index)| index >= self.floor)
            .map(|(id, _)| id)
    }
    fn enter(&mut self) {
        self.marks.push(self.changes.len());
    }
    fn leave(&mut self) {
        for (name, _, previous) in self.changes.drain(self.marks.pop().unwrap()..).rev() {
            self.names[name.index()] = previous;
        }
    }
}

type BinaryFrame = (Span, Binary, ExprId, Option<Type>, Option<ValueId>);

/// Declares the checker and the state it keeps between scene constants.
macro_rules! checker {
    ($($(#[$meta:meta])* $field:ident: $ty:ty,)*) => {
        struct Checker<'a, 's> {
            ast: &'a Ast<'a>,
            source: &'a Source<'s>,
            $($(#[$meta])* $field: $ty,)*
        }

        /// A checker without its borrow of the AST, which the scene
        /// expansion keeps extending between two constants.
        struct Parked {
            $($field: $ty,)*
        }

        impl<'a, 's> Checker<'a, 's> {
            fn park(self) -> Parked {
                Parked { $($field: self.$field,)* }
            }

            fn resume(parked: Parked, source: &'a Source<'s>, ast: &'a Ast<'a>) -> Self {
                let Parked { $($field,)* } = parked;
                Self { ast, source, $($field,)* }
            }
        }
    };
}

checker! {
    asset_paths: HashMap<(Type, std::path::PathBuf, Option<String>), u32>,
    clip_samples: u32,
    hir: Hir,
    diagnostics: Diagnostics,
    symbols: Vec<Option<DeclId>>,
    members: HashMap<(DeclId, Symbol), u32>,
    pending_defaults: Vec<(FieldId, ExprId)>,
    buffer_fields: Vec<FieldId>,
    parallel_index: Option<LocalId>,
    /// The results of the searches that run before the current statement.
    searches: HashMap<ExprId, LocalId>,
    /// Buffers that the enclosing loops go through.
    iterated: Vec<ValueId>,
    /// Where `return;` leads in a system or a handler, and its scope.
    body_exit: Option<(FlowId, usize)>,
    projection_exprs: Vec<Option<ExprId>>,
    projection_names: HashMap<DeclId, Vec<Name>>,
    projection_stack: Vec<FieldId>,
    projection: Option<DeclId>,
    visits: Vec<Visit>,
    scope: Scope,
    depth: usize,
    function: Option<DeclId>,
    returns: Option<Type>,
    pending_returns: Vec<(ValueId, ExprId)>,
    return_floor: usize,
    loops: Vec<body::Loop>,
    step_owner: Option<DeclId>,
    step_reads: Vec<(ValueId, DeclId)>,
    initial: Initial,
    calls: Vec<(DeclId, DeclId, Span)>,
    has_constant_functions: bool,
    runtime_defaults: Vec<FieldId>,
    /// The fields whose default is another field of their record.
    mirrors: HashMap<u32, u32>,
    /// Literals bound to a scene loop, with their slot and sign.
    iterations: Vec<(ValueId, u16, bool)>,
    /// The value of each initial entry by component and expression. Scene
    /// expansion shares the expressions of equal entries.
    entry_values: HashMap<(DeclId, ExprId), ValueId>,
    /// Scenes still expand: mesh sizes can be unknown.
    placing: bool,
    /// The unknown mesh size that stopped an evaluation.
    missing: Option<u32>,
    /// Mesh sizes read while scenes expand, by value.
    extents: HashMap<ValueId, u32>,
    active: Vec<DeclId>,
    binary_stack: Vec<BinaryFrame>,
    cast_stack: Vec<(Span, Name)>,
    /// Operator overloads by operator and operand types. Negation has no
    /// right operand.
    operators: HashMap<(Binary, Type, Option<Type>), DeclId>,
    /// Functions sharing one name, in declaration order. Calls choose by
    /// argument types.
    overloads: HashMap<Symbol, Vec<DeclId>>,
    array_ids: HashMap<ArrayType, ArrayId>,
    array_indices: Vec<(LocalId, u32)>,
    array_items: usize,
    parallel_depth: u32,
    parallel_local_floor: usize,
}

impl Checker<'_, '_> {
    #[cold]
    fn error(
        &mut self,
        code: &'static str,
        span: Span,
        message: impl Into<std::borrow::Cow<'static, str>>,
    ) {
        self.diagnostics
            .push(Diagnostic::new(code, span, message.into()));
    }

    #[cold]
    fn duplicate(&mut self, span: Span, previous: Span) {
        self.diagnostics.push(
            Diagnostic::new("E301", span, "duplicate name or entry")
                .note(previous, "first declared here"),
        );
    }

    /// Parameter types and pass modes of a function.
    fn signature(&self, id: DeclId) -> Vec<(Type, Origin)> {
        self.hir.declarations[id.index()]
            .parameters
            .clone()
            .map(|param| {
                let local = &self.hir.locals[param as usize];
                (local.ty, local.origin)
            })
            .collect()
    }

    /// Functions of one name need distinct parameter types.
    fn check_overloads(&mut self) {
        let mut sets: Vec<_> = self.overloads.values().cloned().collect();
        sets.sort_by_key(|set| set[0].index());
        for set in sets {
            for (index, &id) in set.iter().enumerate() {
                let types: Vec<_> = self.signature(id).into_iter().map(|(ty, _)| ty).collect();
                if let Some(&first) = set[..index].iter().find(|&&other| {
                    self.signature(other)
                        .into_iter()
                        .map(|(ty, _)| ty)
                        .eq(types.iter().copied())
                }) {
                    let span = self.hir.declarations[id.index()].name.unwrap();
                    let previous = self.hir.declarations[first.index()].name.unwrap();
                    self.diagnostics.push(
                        Diagnostic::new(
                            "E301",
                            span,
                            "a function of this name already takes these parameter types",
                        )
                        .note(previous, "first declared here"),
                    );
                }
            }
        }
    }

    fn spelling(&self, name: Name) -> &str {
        // Only the hidden source of a query has no text.
        self.ast
            .spelling(self.source, name.symbol)
            .unwrap_or("entity")
    }

    fn find(&self, name: Name) -> Option<DeclId> {
        let id = (*self.symbols.get(name.symbol.index())?)?;
        if self.ast.engine.is_some()
            && id.index() >= self.ast.engine_start
            && self.spelling(name).starts_with("__engine_")
            && name.span != self.ast.engine.unwrap()
        {
            return None;
        }
        Some(id)
    }

    pub(super) fn unknown_name(&mut self, name: Name) {
        let text = self.spelling(name);
        let mut diagnostic = Diagnostic::new("E302", name.span, format!("unknown name `{text}`"));
        let mut privates = self.ast.privates.iter();
        if let Some(&symbol) = privates.find(|&&symbol| {
            self.source
                .text()
                .get(self.ast.symbols[symbol.index()].range())
                == Some(text)
        }) {
            diagnostic = diagnostic.note(
                self.ast.symbols[symbol.index()],
                "this one is private to its file",
            );
        }
        self.diagnostics.push(diagnostic);
    }

    fn expect_decl(
        &mut self,
        name: Name,
        category: &str,
        accepts: impl FnOnce(Decl) -> bool,
    ) -> Option<DeclId> {
        if let Some(id) = self.find(name) {
            if accepts(self.ast.declaration(id).kind) {
                return Some(id);
            }
            self.error("E303", name.span, format!("expected {category}"));
        } else {
            self.unknown_name(name);
        }
        None
    }

    fn type_name(&mut self, name: Name) -> Type {
        if self.ast.engine.is_some()
            && let Some(ty) = asset(self.spelling(name))
        {
            return ty;
        }
        if let Some(ty) = primitive(self.spelling(name)) {
            return ty;
        }
        if let Some(id) = self.find(name)
            && matches!(self.ast.declaration(id).kind, Decl::Enum { .. })
        {
            return Type::Enum(id);
        }
        self.expect_decl(name, "a value type", |decl| {
            matches!(
                decl,
                Decl::Struct { .. }
                    | Decl::Event { .. }
                    | Decl::Relation { .. }
                    | Decl::Projection { .. }
            )
        })
        .map_or(Type::Error, Type::Record)
    }

    /// The declared type of a constant, which can be a table of text.
    fn constant_type(&mut self, ty: TypeRef) -> Type {
        let initial = std::mem::replace(&mut self.initial, Initial::Const);
        let ty = self.type_ref(ty, false);
        self.initial = initial;
        ty
    }

    fn type_ref(&mut self, ty: TypeRef, allow_reference: bool) -> Type {
        if ty.buffer {
            if !allow_reference || matches!(ty.mode, PassMode::Value) {
                self.error(
                    "E304",
                    ty.span,
                    "Buffer is only allowed on a mutable variable, a struct field or a borrowed parameter",
                );
                return Type::Error;
            }
            let element = self.value_type_ref(ty, true);
            return self.plain_buffer(ty.span, element);
        }
        self.value_type_ref(ty, allow_reference)
    }

    fn value_type_ref(&mut self, ty: TypeRef, allow_reference: bool) -> Type {
        if !allow_reference && !matches!(ty.mode, PassMode::Value) {
            self.error(
                "E304",
                ty.span,
                "references are allowed only in parameter types",
            );
        }
        let mut result = self.type_name(ty.name);
        for &dim in self.ast.args(ty.dims) {
            let Some((length, index)) = self.array_dim(dim) else {
                result = Type::Error;
                continue;
            };
            result = self.array_type(ty.span, result, length, index);
        }
        result
    }

    /// A buffer of elements that are already declared.
    fn plain_buffer(&mut self, span: Span, element: Type) -> Type {
        if element != Type::Error && !self.plain_buffer_element(element) {
            self.error(
                "E304",
                span,
                "buffer elements must have a fixed layout without owned values",
            );
            return Type::Error;
        }
        self.buffer_type(span, element)
    }

    fn buffer_type(&mut self, span: Span, element: Type) -> Type {
        match self.array_type(span, element, 1, None) {
            Type::Array(shape) => Type::Buffer(shape),
            _ => Type::Error,
        }
    }

    fn plain_buffer_element(&self, ty: Type) -> bool {
        let mut pending = vec![ty];
        let mut records = std::collections::HashSet::new();
        while let Some(ty) = pending.pop() {
            match ty {
                Type::Unit | Type::String | Type::Buffer(_) | Type::Error => return false,
                Type::Array(id) => pending.push(self.hir.arrays[id.index()].element),
                Type::Record(id) if records.insert(id) => {
                    let fields = self.hir.declarations[id.index()].fields.clone();
                    pending.extend(
                        self.hir.fields[fields.start as usize..fields.end as usize]
                            .iter()
                            .map(|f| f.ty),
                    );
                }
                _ => {}
            }
        }
        true
    }

    /// The value of an integer constant. Array types are resolved before the
    /// constants are prepared, so the constant is evaluated on demand.
    fn constant_int(&mut self, id: DeclId) -> Option<i128> {
        if self.hir.declarations[id.index()].initial_value.is_none() {
            self.resolve_constant(id);
            let value = self.hir.declarations[id.index()].value?;
            let mut evaluator =
                eval::Evaluator::new(self.hir.values.len(), self.has_constant_functions);
            self.hir.declarations[id.index()].initial_value = evaluator.evaluate(self, value);
        }
        let value = self.hir.declarations[id.index()].initial_value?;
        match self.hir.constants[value.index()] {
            Constant::Int(value) => Some(value),
            _ => None,
        }
    }

    /// Resolves a constant early, with its declared type.
    fn resolve_constant(&mut self, id: DeclId) {
        if let Decl::Global { ty: Some(ty), .. } = self.ast.declaration(id).kind
            && self.hir.declarations[id.index()].result.is_none()
        {
            self.hir.declarations[id.index()].result = Some(self.constant_type(ty));
        }
        self.resolve(id);
    }

    /// An array length: an integer literal, an integer constant or an enum.
    fn array_dim(&mut self, dim: ExprId) -> Option<(u32, Option<DeclId>)> {
        let node = *self.ast.expression(dim);
        let length = match node.kind {
            Expr::Name(name) => match self.find(name) {
                Some(id) if matches!(self.ast.declaration(id).kind, Decl::Enum { .. }) => {
                    let count = self.hir.declarations[id.index()].variants.len();
                    return Some((count as u32, Some(id)));
                }
                Some(id)
                    if matches!(
                        self.ast.declaration(id).kind,
                        Decl::Global { mutable: false, .. }
                    ) =>
                {
                    self.constant_int(id)
                }
                _ => None,
            },
            Expr::Number(number) => crate::syntax::engine::literal_text(self.source, node.span)
                .and_then(|text| {
                    numeric::literal(
                        text,
                        number,
                        Type::Int {
                            signed: false,
                            bits: 32,
                        },
                        false,
                    )
                })
                .and_then(|value| match value {
                    Constant::Int(value) => Some(value),
                    _ => None,
                }),
            _ => None,
        };
        match length {
            Some(length @ 1..=65536) => Some((length as u32, None)),
            _ => {
                self.error(
                    "E347",
                    node.span,
                    "an array length is an integer from 1 to 65536 or an enum",
                );
                None
            }
        }
    }

    /// Intern an array type. Elements are plain data, so arrays copy by value.
    /// Only a constant can be a table of text: nobody writes or frees it.
    fn array_type(
        &mut self,
        span: Span,
        element: Type,
        length: u32,
        index: Option<DeclId>,
    ) -> Type {
        if element == Type::Error {
            return Type::Error;
        }
        if self.owns_storage(element)
            && (self.initial != Initial::Const || self.hir.owns_buffer(element))
        {
            self.diagnostics.push(
                Diagnostic::new(
                    "E347",
                    span,
                    "array and buffer elements cannot own a string or a buffer",
                )
                .help("a table of text must be a const"),
            );
            return Type::Error;
        }
        let key = ArrayType {
            element,
            length,
            index,
        };
        if let Some(&id) = self.array_ids.get(&key) {
            return Type::Array(id);
        }
        let id = ArrayId(self.hir.arrays.len() as u32);
        self.hir.arrays.push(key);
        self.array_ids.insert(key, id);
        Type::Array(id)
    }

    /// Admits the declarations that the scene expansion added since the
    /// checker last saw the AST. They are generated constants, entities and
    /// spawn functions, resolved on demand.
    fn admit(&mut self) {
        let ast = self.ast;
        let symbols = ast.symbol_count();
        self.symbols.resize(symbols, None);
        self.scope.names.resize(symbols, None);
        let start = self.visits.len();
        let count = ast.declarations().len();
        self.visits.resize(count, Visit::New);
        self.hir.declarations.resize_with(count, Default::default);
        for index in start..count {
            let id = DeclId::from_index(index);
            let node = ast.declaration(id);
            self.hir.declaration_info.push(Node {
                span: node.span,
                kind: declaration_kind(node.kind),
            });
            if let Some(name) = decl_name(node.kind) {
                self.hir.declarations[id.index()].name = Some(name.span);
                if self.find(name).is_none() {
                    self.symbols[name.symbol.index()] = Some(id);
                }
            }
        }
    }

    fn collect(&mut self) {
        let ast = self.ast;
        self.hir.warnings.clone_from(&ast.warnings);
        if let Some(engine) = self.hir.engine.as_mut() {
            engine.curves.clone_from(&ast.curves);
            engine.tweens.clone_from(&ast.tweens);
            engine.shapes = ast.meshes.clone();
            engine.surfaces = ast
                .surfaces
                .iter()
                .map(|surface| {
                    let next = |offset| DeclId::from_index(surface.paint.index() + offset);
                    crate::ir::Surface {
                        component: DeclId::from_index(surface.shade.index() - 1),
                        shade: surface.shade,
                        paint: surface.paint,
                        sheer: false,
                        works: [next(3), next(4)],
                    }
                })
                .collect();
            engine.materials.clone_from(&ast.materials);
            for surface in &engine.surfaces {
                let passes = 2 | Engine::SURFACES_DIRTY | Engine::PAINT;
                engine.resources.insert(surface.component, passes);
            }
        }
        for (id, node) in ast.declarations() {
            let kind = declaration_kind(node.kind);
            self.hir.declaration_info.push(Node {
                span: node.span,
                kind,
            });
            if let Decl::Function {
                name,
                operator: Some(_),
                ..
            } = node.kind
            {
                // Operators are found by their operand types, never by name.
                self.hir.declarations[id.index()].name = Some(name.span);
                continue;
            }
            if let Some(name) = decl_name(node.kind) {
                self.hir.declarations[id.index()].name = Some(name.span);
                let builtin = ast.spelling(self.source, name.symbol).unwrap();
                if self.source.text().get(name.span.range()) != Some(builtin) {
                    let track = ast.tweens.iter().find(|tween| tween.tick == id);
                    let name = track.map_or(builtin.into(), |tween| {
                        let path = tween
                            .path
                            .iter()
                            .filter_map(|&s| ast.spelling(self.source, s));
                        format!("animate {}", path.collect::<Vec<_>>().join("."))
                    });
                    self.hir.library_names.insert(id.index(), name.into());
                }
                if self.ast.engine.is_some()
                    && id.index() < self.ast.engine_start
                    && builtin.starts_with("__engine_")
                {
                    self.error("E301", name.span, "name is reserved by the engine");
                    continue;
                }
                if self.ast.engine.is_some() && id.index() >= self.ast.engine_start {
                    let function = crate::syntax::engine::native_function(builtin);
                    let work = match builtin {
                        "__engine_ui_dispatch" => Some(Engine::UI_DISPATCH),
                        "__engine_ui" => Some(Engine::UI),
                        "__engine_ui_results_work" => Some(Engine::UI_RESULTS),
                        "__engine_sync" => Some(Engine::SYNC),
                        "__engine_topology" => Some(Engine::TOPOLOGY),
                        "__engine_transforms" => Some(Engine::TRANSFORMS),
                        "__engine_visibility" => Some(Engine::VISIBILITY),
                        "__engine_restyle" => Some(Engine::RESTYLE),
                        "__engine_surfaces" => Some(Engine::SURFACES),
                        "__engine_meshes" => Some(Engine::MESHES),
                        "__engine_lights" => Some(Engine::LIGHTS),
                        "__engine_views" => Some(Engine::VIEWS),
                        "__engine_events" => Some(Engine::EVENTS),
                        "__engine_close" => Some(Engine::CLOSE),
                        "__engine_snapshot_input" => Some(Engine::INPUT),
                        "__engine_snapshot_size" => Some(Engine::SIZE),
                        _ => None,
                    };
                    let window = builtin == "Window";
                    let engine = self.hir.engine.as_mut().unwrap();
                    if window {
                        engine.window = Some(id);
                    }
                    if let Some(function) = function {
                        engine.functions.insert(id, function);
                        if let Some(key) = function.strip_prefix("__engine_primary_") {
                            engine.primary_keys.insert(key, id);
                        }
                    }
                    if let Some(index) = work {
                        engine.host_work[index] = Some(id);
                    }
                    if let Some(index) = Engine::PRIMITIVES
                        .iter()
                        .position(|&(_, tag)| tag == builtin)
                    {
                        engine.meshes[index] = Some(id);
                        engine.resources.insert(id, 2);
                    }
                    match builtin {
                        "__color_lerp" => engine.color_math[0] = Some(id),
                        "__color_scale" => engine.color_math[1] = Some(id),
                        "__engine_texel" => engine.texel = Some(id),
                        "Material" => engine.material = Some(id),
                        "__Shape" => engine.shape = Some(id),
                        "SpawnParticleBurst" => engine.burst = Some(id),
                        "PlaySound" => engine.play_sound = Some(id),
                        "SpatialSound" => engine.spatial_sound = Some(id),
                        "AudioListener" => engine.audio_listener = Some(id),
                        "Transform3d" => engine.transform = Some(id),
                        "Text3d" => engine.text3d = Some(id),
                        "Visible" => engine.visible = Some(id),
                        "CameraCanvas" => engine.canvas = Some(id),
                        "Camera3d" => engine.camera = Some(id),
                        "View" => engine.view = Some(id),
                        "DirectionalLight" => engine.light = Some(id),
                        "PointLight" => engine.point_light = Some(id),
                        "Water" => engine.water = Some(id),
                        "ParticleEmitter" => engine.particles = Some(id),
                        "ParticleVolume" => engine.volume = Some(id),
                        "ShelterBox" => engine.shelter = Some(id),
                        "Fog" => engine.fog = Some(id),
                        "ContactShadow" => engine.contact = Some(id),
                        "Trail" => engine.trail = Some(id),
                        "Avatar" => engine.avatar = Some(id),
                        "MeshData" => engine.mesh_data = Some(id),
                        "MeshPose" => engine.mesh_pose = Some(id),
                        "Outline" => engine.outline = Some(id),
                        "ShapeOf" => engine.shape_of = Some(id),
                        "SpotLight" => engine.spot_light = Some(id),
                        "Bloom" => engine.bloom = Some(id),
                        "NoShadowCast" => engine.no_shadow_cast = Some(id),
                        "Color" => engine.color = Some(id),
                        "RenderLayers" => engine.layers = Some(id),
                        "UiFlex" => engine.ui_flex = Some(id),
                        "UiPosition" => engine.ui_position = Some(id),
                        "UiNode" => engine.ui_node = Some(id),
                        "UiRoot" => engine.ui_root = Some(id),
                        "UiLength" => engine.ui_length = Some(id),
                        "UiPaint" => engine.ui_paint = Some(id),
                        "__engine_pixels" => engine.pixels = Some(id),
                        "__engine_paint" => engine.paint = Some(id),
                        "UiLayout" => engine.ui_results[0] = Some(id),
                        "UiClip" => engine.ui_results[1] = Some(id),
                        "HoverEnter" => engine.ui_hover_events[0] = Some(id),
                        "HoverLeave" => engine.ui_hover_events[1] = Some(id),
                        "UiRowSource" => engine.ui_row_source = Some(id),
                        "UiScroll" => engine.ui_scroll = Some(id),
                        "UiControl" => engine.ui_control = Some(id),
                        "__UiWidget" => engine.ui_widget = Some(id),
                        "UiText" => engine.ui_text = Some(id),
                        "UiImage" => engine.ui_image = Some(id),
                        "UiIcon" => engine.ui_icon = Some(id),
                        "WindowInput" => engine.window_input = Some(id),
                        "WindowSize" => engine.window_size = Some(id),
                        _ => {}
                    }
                    let flags = match builtin {
                        "Window" | "KeepAlive" => 1,
                        "UiLayout" | "UiClip" => 0,
                        "__UiLook" | "__UiExplicit" | "__UiWidget" | "__UiTablePort" => {
                            Engine::UI_DIRTY
                        }
                        name if name.starts_with("Ui") => Engine::UI_DIRTY,
                        "Visible" => Engine::VISIBLE_DIRTY,
                        "Color" | "Bloom" | "NoShadowCast" | "Text3d" | "__Shape" => 2,
                        "Water" | "Trail" | "ParticleEmitter" | "ParticleVolume" | "ShelterBox"
                        | "Avatar" | "Animator" | "MeshData" | "MeshPose" | "Outline"
                        | "ShapeOf" => Engine::SURFACES_DIRTY,
                        "DirectionalLight" | "PointLight" | "SpotLight" | "Fog"
                        | "ContactShadow" => 4,
                        "View" | "CameraDisplay" => 8,
                        "CameraCanvas" | "Camera3d" => 9,
                        "RenderLayers" => 2 | 4 | 8 | Engine::SURFACES_DIRTY,
                        "Transform3d" => 2 | 4 | 8 | Engine::SURFACES_DIRTY,
                        _ => 0,
                    };
                    if flags != 0 {
                        engine.resources.insert(id, flags);
                    }
                }
                if (self.ast.engine.is_some() && asset(builtin).is_some())
                    || primitive(builtin).is_some()
                    || matches!(
                        builtin,
                        "min"
                            | "max"
                            | "sqrt"
                            | "sin"
                            | "cos"
                            | "atan2"
                            | "copy"
                            | "print"
                            | "println"
                            | "time"
                            | "Startup"
                            | "Update"
                            | "Shutdown"
                    )
                {
                    self.error("E301", name.span, "name is reserved by the language");
                } else if let Some(first) = self.find(name)
                    && let Decl::Function { operator: None, .. } = node.kind
                    && let Decl::Function { operator: None, .. } = ast.declaration(first).kind
                {
                    self.overloads
                        .entry(name.symbol)
                        .or_insert_with(|| vec![first])
                        .push(id);
                } else if let Some(first) = self.find(name)
                    && self.ast.engine.is_some()
                    && first.index() < self.ast.engine_start
                    && id.index() >= self.ast.engine_start
                {
                    // The engine keeps its name, so only the other one is wrong.
                    let taken = decl_name(ast.declaration(first).kind).unwrap().span;
                    self.error(
                        "E301",
                        taken,
                        format!("`{builtin}` is a name of the engine: choose another one"),
                    );
                    self.symbols[name.symbol.index()] = Some(id);
                } else if let Some(first) = self.find(name) {
                    self.duplicate(
                        name.span,
                        decl_name(ast.declaration(first).kind).unwrap().span,
                    );
                } else {
                    self.symbols[name.symbol.index()] = Some(id);
                }
            }
        }
        self.hir.time_scale = ast
            .time_scale
            .and_then(|symbol| self.symbols[symbol.index()]);
        for &(alias, ty) in &ast.place_aliases {
            self.symbols[alias.index()] = self.symbols[ty.index()];
        }
        if let Some(engine) = self.hir.engine.as_mut().filter(|e| e.hierarchy()) {
            for (id, node) in ast.declarations() {
                if let Some(name) = decl_name(node.kind)
                    && matches!(
                        ast.spelling(self.source, name.symbol),
                        Some("ChildOf" | "Transform3d")
                    )
                {
                    if matches!(node.kind, Decl::Relation { .. }) {
                        engine.parent = Some(id);
                    }
                    engine.resources.insert(id, Engine::TREE);
                }
            }
        }
        if let Some(engine) = self.hir.engine.as_mut() {
            engine.ui_sites.clone_from(&ast.ui_sites);
            for (id, node) in ast.declarations() {
                if let Some(name) = decl_name(node.kind)
                    && ast.ui_sources.contains(&name.symbol)
                {
                    *engine.resources.entry(id).or_default() |= Engine::UI_COLLECTION;
                }
            }
        }
        // Variants come first: a field type such as `[T; Enum]` needs their count.
        for (id, node) in ast.declarations() {
            let (Decl::Enum { variants, .. } | Decl::State { variants, .. }) = node.kind else {
                continue;
            };
            let variants = ast.variants(variants);
            if matches!(node.kind, Decl::Enum { .. }) && variants.len() > 256 {
                self.error(
                    "E345",
                    variants[256].span,
                    "an enum has at most 256 variants",
                );
            }
            let start = self.hir.variants.len() as u32;
            for (index, name) in variants.iter().enumerate() {
                self.member(id, *name, index as u32);
                self.hir.variants.push(name.span);
                let text = self.spelling(*name).into();
                self.hir.variant_names.push(text);
            }
            self.hir.declarations[id.index()].variants = start..self.hir.variants.len() as u32;
        }
        for (id, node) in ast.declarations() {
            let start = self.hir.fields.len() as u32;
            match node.kind {
                Decl::Struct { fields, .. }
                | Decl::Relation { fields, .. }
                | Decl::Event { fields, .. } => {
                    for (at, field) in ast.fields(fields).iter().enumerate() {
                        // A buffer belongs to its component and starts empty.
                        let ty = if field.ty.buffer && matches!(node.kind, Decl::Struct { .. }) {
                            let element = self.value_type_ref(field.ty, false);
                            self.buffer_type(field.ty.span, element)
                        } else {
                            self.type_ref(field.ty, false)
                        };
                        let fid = self.field(id, field.name, ty);
                        if matches!(ty, Type::Buffer(_)) {
                            self.hir.fields[fid.index()].has_default = true;
                            self.buffer_fields.push(fid);
                        }
                        if let Some(mut expr) = field.default {
                            // `most: f32 = value` takes what the record gives to `value`.
                            while let Expr::Name(name) = ast.expression(expr).kind
                                && let Some(from) = ast.fields(fields)[..at]
                                    .iter()
                                    .position(|other| other.name.symbol == name.symbol)
                            {
                                let first = fid.index() - at;
                                self.mirrors
                                    .entry(fid.index() as u32)
                                    .or_insert((first + from) as u32);
                                let Some(default) = ast.fields(fields)[from].default else {
                                    self.diagnostics.push(
                                        Diagnostic::new(
                                            "E304",
                                            name.span,
                                            "this field has no default to fall back on",
                                        )
                                        .help("give it one: value: f32 = 3, most: f32 = value"),
                                    );
                                    break;
                                };
                                expr = default;
                            }
                            self.pending_defaults.push((fid, expr));
                            self.hir.fields[fid.index()].has_default = true;
                        }
                    }
                }
                Decl::Projection { fields, .. } => {
                    for field in ast.values(fields) {
                        let id = self.field(id, field.name.unwrap(), Type::Error);
                        self.projection_exprs[id.index()] = Some(field.value);
                    }
                }
                // An array length may have resolved a constant already.
                Decl::Function { result, .. } | Decl::Global { ty: result, .. }
                    if self.hir.declarations[id.index()].result.is_none() =>
                {
                    self.hir.declarations[id.index()].result = result.map(|ty| {
                        if ty.buffer && matches!(node.kind, Decl::Global { mutable: true, .. }) {
                            let element = self.value_type_ref(ty, false);
                            self.buffer_type(ty.span, element)
                        } else if matches!(node.kind, Decl::Global { mutable: false, .. }) {
                            self.constant_type(ty)
                        } else {
                            self.type_ref(ty, false)
                        }
                    });
                }
                _ => {}
            }
            if let Decl::MembershipEvent { query, .. } = node.kind {
                self.field(id, query, Type::Entity);
            }
            self.hir.declarations[id.index()].fields = start..self.hir.fields.len() as u32;
            if let Decl::QueryLocal { name, ty, .. } = node.kind {
                let element = self.type_ref(ty, false);
                self.hir.declarations[id.index()].name = Some(name.span);
                self.hir.declarations[id.index()].result = Some(self.buffer_type(ty.span, element));
            }
        }
        for (id, node) in ast.declarations() {
            if let Decl::Function {
                params,
                constant,
                inline,
                ..
            } = node.kind
            {
                self.hir.declarations[id.index()].constant_function = constant;
                self.has_constant_functions |= constant;
                self.hir.declarations[id.index()].inline_function = inline;
                let start = self.hir.locals.len() as u32;
                self.scope.enter();
                for param in ast.fields(params) {
                    if constant && !matches!(param.ty.mode, PassMode::Value) {
                        self.error(
                            "E311",
                            param.ty.name.span,
                            "constant functions take parameters by value",
                        );
                    }
                    let ty = self.type_ref(param.ty, true);
                    let place = Place::Addressable {
                        mutable: matches!(param.ty.mode, PassMode::Exclusive),
                        alias: !matches!(param.ty.mode, PassMode::Value),
                    };
                    self.bind(param.name, ty, place, Origin::Parameter(param.ty.mode));
                }
                self.scope.leave();
                self.hir.declarations[id.index()].parameters = start..self.hir.locals.len() as u32;
            }
        }
        for (id, node) in ast.declarations() {
            if let Decl::Function {
                name,
                operator: Some(op),
                params,
                result,
                ..
            } = node.kind
            {
                self.declare_operator(id, name, op, ast.fields(params), result.is_some());
            }
        }
    }

    fn declare_operator(
        &mut self,
        id: DeclId,
        name: Name,
        op: Binary,
        params: &[ast::Field],
        has_result: bool,
    ) {
        let types: Vec<Type> = self.hir.declarations[id.index()]
            .parameters
            .clone()
            .map(|param| self.hir.locals[param as usize].ty)
            .collect();
        if !has_result {
            self.error("E343", name.span, "an operator needs a result type")
        }
        for param in params {
            if !matches!(param.ty.mode, PassMode::Value) {
                self.error(
                    "E343",
                    param.ty.name.span,
                    "operator parameters are passed by value",
                );
            }
        }
        let (left, right) = match (op, types.as_slice()) {
            (Binary::Subtract, &[operand]) => (operand, None),
            (_, &[left, right]) => (left, Some(right)),
            _ => {
                let expected = if op == Binary::Subtract {
                    "one or two parameters"
                } else {
                    "two parameters"
                };
                self.error("E343", name.span, format!("this operator takes {expected}"));
                return;
            }
        };
        if left == Type::Error || right == Some(Type::Error) {
            return;
        }
        let user_type = |ty: Type| matches!(ty, Type::Record(_));
        if !user_type(left) && !right.is_some_and(user_type) {
            self.error(
                "E343",
                name.span,
                "an operator needs a struct operand; built-in operators cannot be redefined",
            );
            return;
        }
        let op = if right.is_none() {
            Binary::Subtract
        } else {
            op
        };
        if let Some(&first) = self.operators.get(&(op, left, right)) {
            let previous = self.hir.declarations[first.index()].name.unwrap();
            self.duplicate(name.span, previous);
            return;
        }
        self.operators.insert((op, left, right), id);
    }

    fn member(&mut self, id: DeclId, name: Name, index: u32) {
        use std::collections::hash_map::Entry;
        match self.members.entry((id, name.symbol)) {
            Entry::Vacant(entry) => {
                entry.insert(index);
            }
            Entry::Occupied(entry) => {
                let previous = if let Decl::State { variants, .. } | Decl::Enum { variants, .. } =
                    self.ast.declaration(id).kind
                {
                    self.ast.variants(variants)[*entry.get() as usize].span
                } else {
                    self.hir.fields[*entry.get() as usize].span
                };
                self.duplicate(name.span, previous);
            }
        }
    }

    fn field(&mut self, id: DeclId, name: Name, ty: Type) -> FieldId {
        let index = self.hir.fields.len() as u32;
        self.member(id, name, index);
        self.hir.fields.push(ir::Field {
            owner: id,
            ty,
            span: name.span,
            default: None,
            has_default: false,
            prepared: None,
            projection_value: None,
        });
        self.projection_exprs.push(None);
        FieldId(index)
    }

    fn bind(&mut self, name: Name, ty: Type, place: Place, origin: Origin) -> LocalId {
        let id = LocalId(self.hir.locals.len() as u32);
        self.hir.locals.push(Local {
            previous: None,
            ty,
            place,
            origin,
            span: name.span,
        });
        self.install(name, id);
        id
    }

    /// Chains a local into the current scope without making it visible by
    /// name, so it ends with its block like a `let`.
    pub(super) fn install_hidden(&mut self, symbol: Symbol, id: LocalId) {
        let index = self.scope.changes.len();
        self.hir.locals[id.index()].previous = self.scope.point(index);
        let visible = self.scope.names[symbol.index()];
        self.scope.changes.push((symbol, id, visible));
    }

    fn install(&mut self, name: Name, id: LocalId) {
        let index = self.scope.changes.len();
        self.hir.locals[id.index()].previous = self.scope.point(index);
        let previous = self.scope.names[name.symbol.index()].replace((id, index));
        if name.symbol.index() != self.ast.symbol_count()
            && let Some((prior, index)) = previous
            && index >= *self.scope.marks.last().unwrap()
        {
            self.duplicate(name.span, self.hir.locals[prior.index()].span);
        }
        self.scope.changes.push((name.symbol, id, previous));
    }

    fn value(&mut self, span: Span, ty: Type, place: Place, operation: Operation) -> ValueId {
        let id = ValueId(self.hir.values.len() as u32);
        self.hir.values.push(Value {
            ty,
            place,
            span,
            operation,
        });
        id
    }
    fn get(&self, id: ValueId) -> &Value {
        &self.hir.values[id.index()]
    }
    fn bad(&mut self, span: Span) -> ValueId {
        self.value(span, Type::Error, Place::Owned, Operation::Error)
    }

    fn require(&mut self, span: Span, actual: Type, expected: Type) {
        if actual != expected && actual != Type::Error && expected != Type::Error {
            let (wanted, given) = (self.type_label(expected), self.type_label(actual));
            let mut found =
                Diagnostic::new("E305", span, format!("expected {wanted}, got {given}"));
            if wanted == "Color" && given == "UiPaint" {
                found = found
                    .help("a mesh is opaque: write `#rrggbb`, without the two digits of alpha");
            }
            self.diagnostics.push(found);
        }
    }

    fn type_label(&self, ty: Type) -> std::borrow::Cow<'_, str> {
        match ty {
            Type::Unit => "unit".into(),
            Type::Bool => "bool".into(),
            Type::String => "string".into(),
            Type::AudioClip => "AudioClip".into(),
            Type::AvatarModel => "AvatarModel".into(),
            Type::AnimationClip => "AnimationClip".into(),
            Type::MeshFile => "MeshFile".into(),
            Type::Texture => "Texture".into(),
            Type::Duration => "duration".into(),
            Type::Entity => "entity".into(),
            Type::Int { signed, bits } => {
                format!("{}{bits}", if signed { 'i' } else { 'u' }).into()
            }
            Type::Float { bits } => format!("f{bits}").into(),
            Type::Simd { lanes } => format!("f32x{lanes}").into(),
            Type::Record(id) | Type::Enum(id) => self
                .spelling(decl_name(self.ast.declaration(id).kind).unwrap())
                .into(),
            Type::Buffer(id) => format!(
                "Buffer<{}>",
                self.type_label(self.hir.arrays[id.index()].element)
            )
            .into(),
            Type::Array(id) => {
                let array = self.hir.arrays[id.index()];
                let element = self.type_label(array.element);
                match array.index {
                    Some(index) => format!("[{element}; {}]", self.type_label(Type::Enum(index))),
                    None => format!("[{element}; {}]", array.length),
                }
                .into()
            }
            Type::Error => "<invalid type>".into(),
        }
    }

    fn operands(&mut self, values: impl IntoIterator<Item = ValueId>) -> std::ops::Range<u32> {
        let start = self.hir.operands.len() as u32;
        self.hir.operands.extend(values);
        start..self.hir.operands.len() as u32
    }

    #[cold]
    fn world_read(&mut self, span: Span) {
        if self.initial == Initial::Function {
            self.error(
                "E311",
                span,
                "world access is forbidden in a constant function",
            );
            return;
        }
        self.diagnostics.push(
            Diagnostic::new("E311", span, "world access is forbidden in an initializer")
                .help("compute the value in a system in Startup"),
        );
    }
}

fn decl_name(decl: Decl) -> Option<Name> {
    Some(match decl {
        Decl::Struct { name, .. }
        | Decl::Tag { name }
        | Decl::Relation { name, .. }
        | Decl::Event { name, .. }
        | Decl::Global { name, .. }
        | Decl::Entity { name, .. }
        | Decl::Prefab { name, .. }
        | Decl::Function { name, .. }
        | Decl::Query { name, .. }
        | Decl::State { name, .. }
        | Decl::Enum { name, .. }
        | Decl::Phase { name, .. }
        | Decl::System { name, .. }
        | Decl::Derive { name, .. }
        | Decl::Projection { name, .. } => name,
        Decl::Handler { name, .. } => return name,
        Decl::QueryLocal { .. } | Decl::MembershipEvent { .. } => return None,
    })
}

fn primitive(name: &str) -> Option<Type> {
    Some(match name {
        "bool" => Type::Bool,
        "string" => Type::String,
        "duration" => Type::Duration,
        "entity" => Type::Entity,
        "unit" => Type::Unit,
        "f32" => Type::Float { bits: 32 },
        "f64" => F64,
        "f32x4" => Type::Simd { lanes: 4 },
        "f32x8" => Type::Simd { lanes: 8 },
        "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" => Type::Int {
            signed: name.starts_with('i'),
            bits: name[1..].parse().unwrap(),
        },
        _ => return None,
    })
}

impl Checker<'_, '_> {
    fn result(&mut self, id: DeclId) -> Type {
        if let Some(ty) = self.hir.declarations[id.index()].result {
            return ty;
        }
        self.resolve(id);
        self.hir.declarations[id.index()]
            .result
            .unwrap_or(Type::Error)
    }

    fn resolve(&mut self, id: DeclId) {
        let node = *self.ast.declaration(id);
        match self.visits[id.index()] {
            Visit::Done => return,
            Visit::Active => {
                let mut diagnostic = Diagnostic::new(
                    "E312",
                    node.span,
                    "cyclic type inference needs an annotation",
                );
                for &parent in self.active.iter().rev().take(8) {
                    diagnostic = diagnostic.note(
                        self.ast.declaration(parent).span,
                        "type depends on this declaration",
                    );
                    if parent == id {
                        break;
                    }
                }
                self.diagnostics.push(diagnostic);
                return;
            }
            Visit::New => {}
        }
        if self.active.len() >= 64 {
            self.error("E315", node.span, "type dependency nesting limit exceeded");
            return;
        }
        self.visits[id.index()] = Visit::Active;
        self.active.push(id);
        self.in_declaration_scope(|checker| checker.resolve_declaration(id, node));
        self.active.pop();
        self.visits[id.index()] = Visit::Done;
    }

    fn in_declaration_scope<T>(&mut self, work: impl FnOnce(&mut Self) -> T) -> T {
        let old_floor = std::mem::replace(&mut self.scope.floor, self.scope.changes.len());
        let old_projection = self.projection.take();
        let old_function = self.function.take();
        let old_returns = self.returns.take();
        let old_step_owner = self.step_owner.take();
        let old_return_floor =
            std::mem::replace(&mut self.return_floor, self.pending_returns.len());
        let old_loops = std::mem::take(&mut self.loops);
        let old_parallel = std::mem::take(&mut self.parallel_depth);
        let old_initial = std::mem::replace(&mut self.initial, Initial::Runtime);
        self.scope.enter();
        let result = work(self);
        self.scope.leave();
        self.scope.floor = old_floor;
        self.projection = old_projection;
        self.function = old_function;
        self.returns = old_returns;
        self.step_owner = old_step_owner;
        self.return_floor = old_return_floor;
        self.loops = old_loops;
        self.parallel_depth = old_parallel;
        self.initial = old_initial;
        result
    }

    fn resolve_declaration(&mut self, id: DeclId, node: Node<Decl>) {
        let index = id.index();
        match node.kind {
            Decl::Function {
                params,
                body,
                constant,
                ..
            } => {
                if constant {
                    self.initial = Initial::Function;
                }
                let params = self.ast.fields(params);
                for (param, local) in params
                    .iter()
                    .zip(self.hir.declarations[index].parameters.clone())
                {
                    self.install(param.name, LocalId(local));
                }
                self.function = Some(id);
                self.returns = self.hir.declarations[index].result;
                let end = self.flow(
                    self.ast.block(body).span,
                    Flow::Return(None, self.scope.point(self.scope.changes.len())),
                );
                let start = self.flow(node.span, Flow::End);
                self.block(body, start, end);
                self.finish_returns();
                self.hir.declarations[index].root = Some(start);
                self.hir.declarations[index].result = Some(self.returns.unwrap_or(Type::Unit));
            }
            Decl::QueryLocal { default, .. } => {
                self.initial = Initial::Const;
                if let Some(ty @ Type::Buffer(shape)) = self.hir.declarations[index].result {
                    let element = self.hir.arrays[shape.index()].element;
                    if !self.plain_buffer_element(element) {
                        self.error(
                            "E304",
                            node.span,
                            "query local values must have a fixed layout without owned values",
                        );
                    }
                    let default = self.owned(default, Some(element), true);
                    self.hir.declarations[index].query_local_default = Some(default);
                    let empty = self.value(
                        node.span,
                        ty,
                        Place::Owned,
                        Operation::Literal(Constant::EmptyBuffer),
                    );
                    self.hir.declarations[index].value = Some(empty);
                }
            }
            Decl::Global { value, mutable, .. } => {
                self.initial = if mutable {
                    Initial::Static
                } else {
                    Initial::Const
                };
                let value = if let Some(ty @ Type::Buffer(shape)) =
                    self.hir.declarations[index].result
                {
                    let span = self.ast.expression(value).span;
                    if !matches!(self.ast.expression(value).kind, Expr::Array(items) if self.ast.args(items).is_empty())
                    {
                        self.error("E304", span, "a buffer must start with []");
                    }
                    if !self.plain_buffer_element(self.hir.arrays[shape.index()].element) {
                        self.error(
                            "E304",
                            span,
                            "buffer elements must have a fixed layout without owned values",
                        );
                    }
                    self.value(
                        span,
                        ty,
                        Place::Owned,
                        Operation::Literal(Constant::EmptyBuffer),
                    )
                } else {
                    self.owned(value, self.hir.declarations[index].result, true)
                };
                self.hir.declarations[index].result = Some(self.get(value).ty);
                self.hir.declarations[index].value = Some(value);
            }
            Decl::Derive { value, .. } => {
                let value = self.owned(value, None, true);
                self.hir.declarations[index].result = Some(self.get(value).ty);
                self.hir.declarations[index].value = Some(value);
            }
            Decl::Projection { .. } => {
                self.install_projection(id);
                for field in self.hir.declarations[index].fields.clone() {
                    self.resolve_projection_field(FieldId(field));
                }
            }
            Decl::System { schedule, body, .. } | Decl::Handler { schedule, body, .. } => {
                self.schedule(id, schedule);
                let owner = if self.hir.declarations[index].period.is_some() {
                    Some(id)
                } else if let Some(Phase::Custom(phase)) = self.hir.declarations[index].phase {
                    self.resolve(phase);
                    self.hir.declarations[phase.index()].period.map(|_| phase)
                } else {
                    None
                };
                self.step_owner = owner;
                if let Decl::Handler { trigger, .. } = node.kind {
                    self.hir.declarations[index].trigger = match trigger {
                        ast::Trigger::Event { event, binding, .. } => self
                            .expect_decl(event, "an event", |kind| {
                                matches!(kind, Decl::Event { .. })
                            })
                            .map(|event| {
                                let local = self.bind(
                                    binding,
                                    Type::Record(event),
                                    Place::Addressable {
                                        mutable: false,
                                        alias: false,
                                    },
                                    Origin::Event(event),
                                );
                                ir::Trigger::Event(event, local)
                            }),
                        ast::Trigger::Membership { event, binding, .. } => {
                            let local = self.bind(
                                binding,
                                Type::Record(event),
                                Place::Addressable {
                                    mutable: false,
                                    alias: false,
                                },
                                Origin::Event(event),
                            );
                            Some(ir::Trigger::Event(event, local))
                        }
                        ast::Trigger::State {
                            state,
                            variant,
                            entering,
                        } => self.state_variant(state, variant).map(|(state, variant)| {
                            ir::Trigger::State {
                                state,
                                variant,
                                entering,
                            }
                        }),
                    };
                }
                let end = self.flow(node.span, Flow::End);
                let end = match self.hir.declarations[index].trigger {
                    Some(ir::Trigger::Event(_, local)) => self.flow(
                        node.span,
                        Flow::Leave {
                            from: local,
                            until: self.hir.locals[local.index()].previous,
                            next: end,
                        },
                    ),
                    _ => end,
                };
                let start = if let Some(query) = self.hir.declarations[index].query {
                    let locals = self.hir.declarations[index].row_locals.clone();
                    self.system_rows(node.span, body, query, locals, end)
                } else {
                    let start = self.flow(node.span, Flow::End);
                    self.body_exit = Some((end, self.scope.marks.len()));
                    self.block(body, start, end);
                    start
                };
                self.body_exit = None;
                self.hir.declarations[index].root = Some(start);
            }
            Decl::Phase { cadence, order, .. } => self.schedule(
                id,
                Schedule {
                    cadence,
                    order,
                    ..Schedule::default()
                },
            ),
            _ => {}
        }
    }

    fn schedule(&mut self, id: DeclId, schedule: Schedule) {
        let index = id.index();
        if let Some(terms) = schedule.query {
            let (query, names) = self.query_with_names(self.ast.terms(terms), false);
            let (locals, lookups) = self.bind_query(query, names);
            if !lookups.is_empty() {
                let span = self.hir.values[lookups[0].0.index()].span;
                self.error(
                    "E314",
                    span,
                    "a per-entity system cannot read a pair target: write the loop in the body of the system",
                );
            }
            self.hir.declarations[index].query = Some(query);
            self.hir.declarations[index].row_locals = locals;
        }
        if let Some(condition) = schedule.condition {
            self.hir.declarations[index].condition =
                Some(self.owned(condition, Some(Type::Bool), false));
        }
        if let Some(name) = schedule.phase {
            self.hir.declarations[index].phase = match self.spelling(name) {
                "Startup" => Some(Phase::Startup),
                "Update" => Some(Phase::Update),
                "Shutdown" => Some(Phase::Shutdown),
                _ => self
                    .expect_decl(name, "a phase", |kind| matches!(kind, Decl::Phase { .. }))
                    .map(Phase::Custom),
            };
        }
        if let Some(cadence) = schedule.cadence {
            self.initial = Initial::Const;
            self.hir.declarations[index].period =
                Some(self.owned(cadence.period, Some(Type::Duration), false));
            self.initial = Initial::Runtime;
        }
        let start = self.hir.orders.len() as u32;
        for order in self.ast.orders(schedule.order) {
            let target = match self.spelling(order.target) {
                "Startup" => Some(OrderTarget::Startup),
                "Update" => Some(OrderTarget::Update),
                "Shutdown" => Some(OrderTarget::Shutdown),
                _ => self
                    .expect_decl(order.target, "a phase, system, or named handler", |kind| {
                        matches!(
                            kind,
                            Decl::Phase { .. } | Decl::System { .. } | Decl::Handler { .. }
                        )
                    })
                    .map(OrderTarget::Declaration),
            };
            if let Some(target) = target {
                self.hir.orders.push(Node {
                    span: order.span,
                    kind: (order.direction, target),
                });
            }
        }
        self.hir.declarations[index].order = start..self.hir.orders.len() as u32;
    }
}
