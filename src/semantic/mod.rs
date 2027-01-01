//! Name resolution, type checking and initial-world preparation.
mod analysis;
pub(crate) mod audio;
mod avatar;
mod bindings;
mod body;
mod collect;
mod constants;
mod declarations;
pub(crate) mod engine;
mod exclusion;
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
mod types;
mod world;

use bindings::check_ui_bindings;
use collect::decl_name;
pub(crate) use constants::{Data, Expect, NoConstant, SceneConstants};
use types::{asset, primitive};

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
                    engine.world = shader.world;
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
    checker.exclusions();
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
                        || matches!(checker.spelling(name), "count" | "rows" | "nth" | "index")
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
        if let Decl::MembershipEvent {
            query,
            entering,
            old,
        } = node.kind
            && let Some(id) = checker.expect_decl(query, "a named query", |kind| {
                matches!(kind, Decl::Query { .. })
            })
            && let Some(id) = checker.hir.declarations[id.index()].query
        {
            let rows = checker.hir.query_locals.contains_key(&id.index());
            if let Some(old) = old
                && !rows
            {
                let fields = checker.hir.declarations[event.index()].fields.clone();
                let ty = checker.hir.fields[fields.start as usize + 1].ty;
                if ty != Type::Error && !checker.plain_buffer_element(ty) {
                    checker.error(
                        "E304",
                        old.span,
                        "only a component without text or buffer is kept for its exit handler",
                    );
                }
            }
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
    checker.validate_exclusions();
    if checker.diagnostics.is_empty() {
        checker.hir.persist = persist::plan(source, ast, &checker.hir, &mut checker.diagnostics);
    }
    (checker.hir, checker.diagnostics)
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
        leaving: None,
        array_items: 0,
        parallel_depth: 0,
        parallel_local_floor: 0,
        elsewhere: Vec::new(),
        placing: false,
        missing: None,
        extents: HashMap::default(),
    };
    checker
        .hir
        .declarations
        .resize_with(count, Default::default);
    if ast.engine.is_some() {
        checker.hir.engine = Some(Engine::new(ast.engine));
    }
    checker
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
    /// The body of a surface: pure like a constant function, and it reads
    /// what the whole world shares, such as a resource field.
    Surface,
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
    /// The name of the component that left, in an exit handler.
    leaving: Option<Symbol>,
    array_items: usize,
    parallel_depth: u32,
    parallel_local_floor: usize,
    /// Values of the declarations checked on demand, between those of a body.
    elsewhere: Vec<std::ops::Range<usize>>,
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

    /// Resolves a constant early, with its declared type.
    fn resolve_constant(&mut self, id: DeclId) {
        if let Decl::Global { ty: Some(ty), .. } = self.ast.declaration(id).kind
            && self.hir.declarations[id.index()].result.is_none()
        {
            self.hir.declarations[id.index()].result = Some(self.constant_type(ty));
        }
        self.resolve(id);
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

    /// Another name of the last local, for as long as it lives.
    fn rename(&mut self, name: Name, id: LocalId) {
        let index = self.scope.changes.len();
        let previous = self.scope.names[name.symbol.index()].replace((id, index));
        self.scope.changes.push((name.symbol, id, previous));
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
            // `_` takes a value that nothing reads, as many times as needed.
            && self.spelling(name) != "_"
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

    fn operands(&mut self, values: impl IntoIterator<Item = ValueId>) -> std::ops::Range<u32> {
        let start = self.hir.operands.len() as u32;
        self.hir.operands.extend(values);
        start..self.hir.operands.len() as u32
    }

    fn is_surface(&self, id: DeclId) -> bool {
        self.ast.surfaces.iter().any(|surface| surface.shade == id)
    }

    #[cold]
    fn world_read(&mut self, span: Span) {
        if self.initial == Initial::Surface {
            self.error(
                "E311",
                span,
                "a surface reads only its values, its point and resource fields",
            );
            return;
        }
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
