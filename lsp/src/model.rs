//! The editor index of one source: declarations, locals, references and
//! types, built from the compiler's AST and HIR by `index::build`.

use std::collections::HashMap;

use recs::ir::Type;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }
    pub fn of(span: recs::source::Span) -> Self {
        Self::new(span.start, span.end)
    }
    pub fn contains(self, offset: u32) -> bool {
        self.start <= offset && offset <= self.end
    }
    pub fn len(self) -> u32 {
        self.end - self.start
    }
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
}

pub type DefId = u32;
pub type LocalId = u32;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DefKind {
    Struct,
    Tag,
    Relation,
    Event,
    Const,
    Mut,
    Entity,
    Prefab,
    Animation,
    Function,
    Query,
    State,
    Enum,
    Phase,
    System,
    Handler,
    Derive,
    Projection,
    Field,
    Variant,
}

impl DefKind {
    pub fn describe(self) -> &'static str {
        match self {
            DefKind::Struct => "component",
            DefKind::Tag => "tag",
            DefKind::Relation => "relation",
            DefKind::Event => "event",
            DefKind::Const => "constant",
            DefKind::Mut => "global",
            DefKind::Entity => "entity",
            DefKind::Prefab => "prefab",
            DefKind::Animation => "animation",
            DefKind::Function => "function",
            DefKind::Query => "query",
            DefKind::State => "state",
            DefKind::Enum => "enum",
            DefKind::Phase => "phase",
            DefKind::System => "system",
            DefKind::Handler => "handler",
            DefKind::Derive => "derive",
            DefKind::Projection => "projection",
            DefKind::Field => "field",
            DefKind::Variant => "variant",
        }
    }

    pub fn is_value(self) -> bool {
        matches!(
            self,
            DefKind::Const | DefKind::Mut | DefKind::Entity | DefKind::Derive
        )
    }

    pub fn is_schedulable(self) -> bool {
        matches!(self, DefKind::System | DefKind::Handler | DefKind::Phase)
    }
}

#[derive(Clone, Debug)]
pub struct Def {
    pub kind: DefKind,
    pub name: String,
    pub name_span: Span,
    /// The whole declaration, or the member itself.
    pub full: Span,
    /// The declaration without its body: used as its signature.
    pub head: Span,
    pub parent: Option<DefId>,
    pub library: bool,
    pub members: Vec<DefId>,
    pub doc: Option<String>,
    /// Value type of globals, derives and fields; result of functions.
    pub ty: Type,
    /// Whether a field declares a default value.
    pub default: bool,
    /// Parameters of functions, in order.
    pub params: Vec<LocalId>,
    /// The one-argument form of a keyboard function.
    pub primary_overload: Option<DefId>,
    /// Loop bindings of a named query, in loop order, with their types.
    pub bindings: Vec<(String, Type)>,
    /// Components and relations listed by an entity or prefab.
    pub listed: Vec<String>,
    /// Where a declaration of an imported file is written. Its spans in
    /// this buffer are then empty.
    pub origin: Option<Origin>,
}

impl Def {
    /// Declared outside this buffer: by the engine or an imported file.
    pub fn external(&self) -> bool {
        self.library || self.origin.is_some()
    }

    /// The declaration without its body.
    pub fn head_text<'a>(&'a self, text: &'a str) -> &'a str {
        match &self.origin {
            Some(origin) => &origin.head,
            None => text
                .get(self.head.start as usize..self.head.end as usize)
                .unwrap_or(""),
        }
    }

    /// The end of the name within `head_text`.
    pub fn name_end(&self) -> u32 {
        self.origin.as_ref().map_or(
            self.name_span.end.saturating_sub(self.head.start),
            |origin| origin.name_end,
        )
    }
}

#[derive(Clone, Debug)]
pub struct Origin {
    /// Index into `Index::imports`.
    pub file: u32,
    /// The name, in offsets of that file.
    pub name: Span,
    pub head: String,
    pub name_end: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalKind {
    Let,
    Mut,
    Param,
    ParamRef,
    ParamMut,
    /// `if let` alias.
    Alias,
    /// A query loop or row binding.
    Binding,
    /// An iteration variable in a compile-time scene loop.
    SceneIteration,
    /// An event handler binding.
    Event,
}

impl LocalKind {
    pub fn describe(self) -> &'static str {
        match self {
            LocalKind::Let => "let",
            LocalKind::Mut => "mut",
            LocalKind::Param | LocalKind::ParamRef | LocalKind::ParamMut => "parameter",
            LocalKind::Alias => "if let alias",
            LocalKind::Binding => "query binding",
            LocalKind::SceneIteration => "scene loop binding",
            LocalKind::Event => "event binding",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Local {
    pub name: String,
    pub span: Span,
    pub kind: LocalKind,
    pub ty: Type,
    /// Where the local is visible.
    pub scope: Span,
    pub owner: Option<DefId>,
}

/// Built-in names with fixed meaning.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Builtin {
    Engine,
    WindowSize,
    LookAtProperty,
    SurfaceAxis,
    Min,
    Max,
    Sqrt,
    Abs,
    Clamp,
    Floor,
    Fract,
    Hash,
    Rand01,
    TrailingZeros,
    LeadingZeros,
    CountOnes,
    Fma,
    Select,
    QueryCount,
    QueryNth,
    Copy,
    Print,
    Println,
    Time,
    Delta,
    Elapsed,
    Spent,
    Step,
    Dt,
    Since,
    Seconds,
    Add,
    Remove,
    Startup,
    Update,
    Shutdown,
    /// A primitive type such as `u32` or `entity`.
    Type,
}

impl Builtin {
    pub fn value(name: &str) -> Option<Builtin> {
        Some(match name {
            "min" => Builtin::Min,
            "max" => Builtin::Max,
            "sqrt" => Builtin::Sqrt,
            "abs" => Builtin::Abs,
            "clamp" => Builtin::Clamp,
            "floor" => Builtin::Floor,
            "fract" => Builtin::Fract,
            "hash" => Builtin::Hash,
            "rand01" => Builtin::Rand01,
            "trailing_zeros" => Builtin::TrailingZeros,
            "leading_zeros" => Builtin::LeadingZeros,
            "count_ones" => Builtin::CountOnes,
            "fma" => Builtin::Fma,
            "select" => Builtin::Select,
            "copy" => Builtin::Copy,
            "print" => Builtin::Print,
            "println" => Builtin::Println,
            "time" => Builtin::Time,
            _ => return None,
        })
    }

    pub fn phase(name: &str) -> Option<Builtin> {
        Some(match name {
            "Startup" => Builtin::Startup,
            "Update" => Builtin::Update,
            "Shutdown" => Builtin::Shutdown,
            _ => return None,
        })
    }

    pub fn is_function(self) -> bool {
        matches!(
            self,
            Builtin::Min
                | Builtin::Max
                | Builtin::Sqrt
                | Builtin::Abs
                | Builtin::Clamp
                | Builtin::Floor
                | Builtin::Fract
                | Builtin::Hash
                | Builtin::Rand01
                | Builtin::TrailingZeros
                | Builtin::LeadingZeros
                | Builtin::CountOnes
                | Builtin::Fma
                | Builtin::Select
                | Builtin::QueryNth
                | Builtin::Copy
                | Builtin::Print
                | Builtin::Println
        )
    }
}

pub const PRIMITIVES: &[&str] = &[
    "bool", "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64", "f32x4", "f32x8",
    "string", "duration", "entity",
];

pub const NUMERIC: &[&str] = &[
    "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64",
];

pub fn primitive(name: &str) -> Option<Type> {
    Some(match name {
        "bool" => Type::Bool,
        "string" => Type::String,
        "duration" => Type::Duration,
        "entity" => Type::Entity,
        "unit" => Type::Unit,
        "f32" => Type::Float { bits: 32 },
        "f64" => Type::Float { bits: 64 },
        "f32x4" => Type::Simd { lanes: 4 },
        "f32x8" => Type::Simd { lanes: 8 },
        "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" => Type::Int {
            signed: name.starts_with('i'),
            bits: name[1..].parse().ok()?,
        },
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Def(DefId),
    Local(LocalId),
    Builtin(Builtin),
    Unresolved,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Read,
    Write,
    Decl,
}

/// What a name position accepts: used to explain and fix unresolved names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Want {
    Value,
    Function,
    Type,
    Component,
    Relation,
    Event,
    State,
    Phase,
    Schedulable,
    Prefab,
    Query,
    Member,
    /// A pair target in a query: a global entity or a new binding.
    PairTarget,
}

#[derive(Clone, Debug)]
pub struct Ref {
    pub span: Span,
    pub target: Target,
    pub access: Access,
    pub want: Want,
}

impl Ref {
    /// Resolved references win over built-ins, built-ins over unresolved names.
    pub fn rank(&self) -> u8 {
        match self.target {
            Target::Def(_) | Target::Local(_) => 2,
            Target::Builtin(_) => 1,
            Target::Unresolved => 0,
        }
    }
}

/// A call or initializer whose arguments get signature help and hints.
#[derive(Clone, Debug)]
pub struct CallSite {
    pub callee: Callee,
    /// From the opening delimiter to the closing one.
    pub span: Span,
    pub args: Vec<Arg>,
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub span: Span,
    /// Field name for named initializers.
    pub name: Option<String>,
    /// The argument is a plain name equal to this text.
    pub plain: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Callee {
    Function {
        def: DefId,
        signature: DefId,
    },
    Builtin(Builtin),
    Add,
    Remove,
    /// Event arguments or record initializer fields.
    Record(DefId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeaderKind {
    System,
    Handler,
    Hook,
    Phase,
}

#[derive(Clone, Debug)]
pub enum Role {
    DeclStart,
    Import,
    /// A name being declared: nothing to complete.
    NewName,
    EventBinding {
        event: String,
    },
    LoopStart,
    Clause {
        kind: HeaderKind,
        next: u8,
    },
    Phase,
    OrderTarget,
    Type {
        cast: bool,
        borrow: bool,
    },
    Prefab,
    MeshPart,
    PartProperty {
        properties: Vec<&'static str>,
    },
    OnTrigger,
    EntityTrigger,
    EntityChildren(DefId),
    State,
    Variant {
        state: Option<DefId>,
    },
    Event,
    Query,
    QueryMember,
    Term,
    PairRelation,
    PairTarget,
    PropertyValue {
        expect: Type,
    },
    WorldKey {
        properties: Vec<(String, DefId, Option<String>)>,
        listed: Vec<String>,
    },
    RecordField {
        record: Option<DefId>,
        used: Vec<String>,
    },
    Expr {
        expect: Type,
        statement: bool,
        condition: bool,
    },
    Member {
        base: Type,
        state: Option<DefId>,
        time: bool,
    },
    AccessKey,
    CommandArg,
    ChangedPath,
    RelationModifier,
}

#[derive(Clone, Debug)]
pub struct Completion {
    pub role: Role,
    /// The identifier being completed, from its start to the cursor.
    pub span: Span,
    pub locals: Vec<LocalId>,
    pub def: Option<DefId>,
    pub in_loop: bool,
    pub in_function: bool,
}

#[derive(Default, Debug)]
pub struct Index {
    pub persist: bool,
    pub persistent: HashMap<DefId, String>,
    pub clips: HashMap<DefId, String>,
    /// Size and triangles of each mesh.
    pub meshes: HashMap<DefId, String>,
    /// Components declared by `surface`, which the parts of a mesh take too.
    pub surfaces: std::collections::HashSet<DefId>,
    /// The enum that holds the variants of each machine.
    pub machines: HashMap<DefId, DefId>,
    pub snapshots: std::collections::HashSet<DefId>,
    pub const_functions: std::collections::HashSet<DefId>,
    pub defs: Vec<Def>,
    pub locals: Vec<Local>,
    pub refs: Vec<Ref>,
    pub calls: Vec<CallSite>,
    pub folds: Vec<Span>,
    pub globals: HashMap<String, DefId>,
    /// Types of expressions, keyed by span, from the compiler.
    pub types: HashMap<Span, Type>,
    pub completion: Option<Completion>,
    pub engine_import: Option<Span>,
    pub scene_ranges: Vec<Span>,
    pub scene_children: HashMap<DefId, HashMap<String, DefId>>,
    pub scene_bases: HashMap<DefId, DefId>,
    pub generated: std::ops::Range<usize>,
    /// Array types, indexed like `Type::Array` ids from the compiler.
    pub arrays: Vec<recs::ir::ArrayType>,
    /// The files linked after this buffer, in link order.
    pub imports: Vec<std::path::PathBuf>,
    pub direct_imports: Vec<(Span, std::path::PathBuf)>,
}

impl Index {
    pub fn def(&self, id: DefId) -> &Def {
        &self.defs[id as usize]
    }
    pub fn local(&self, id: LocalId) -> &Local {
        &self.locals[id as usize]
    }
    pub fn lookup(&self, name: &str) -> Option<DefId> {
        self.globals.get(name).copied()
    }
    pub fn member(&self, owner: DefId, name: &str) -> Option<DefId> {
        self.def(owner)
            .members
            .iter()
            .copied()
            .find(|&m| self.def(m).name == name)
    }
    pub fn type_at(&self, span: Span) -> Type {
        self.types.get(&span).copied().unwrap_or(Type::Error)
    }

    /// The reference at `offset`; a resolved reference wins over others.
    pub fn ref_at(&self, offset: u32) -> Option<usize> {
        // Names never overlap, so the candidates are the last references
        // starting at or before `offset` (several when they share a span).
        let end = self.refs.partition_point(|r| r.span.start <= offset);
        let mut best: Option<usize> = None;
        for index in (0..end).rev() {
            let reference = &self.refs[index];
            if reference.span.is_empty() {
                continue;
            }
            if !reference.span.contains(offset) {
                break;
            }
            if best.is_none_or(|b| reference.rank() > self.refs[b].rank()) {
                best = Some(index);
            }
        }
        best
    }

    /// The top-level declaration containing `offset`.
    pub fn def_at(&self, offset: u32) -> Option<DefId> {
        self.defs
            .iter()
            .enumerate()
            .find(|(i, d)| {
                !self.generated.contains(i)
                    && !d.external()
                    && d.parent.is_none()
                    && d.full.start <= offset
                    && offset < d.full.end.max(d.full.start + 1)
            })
            .map(|(i, _)| i as DefId)
    }

    pub fn top_level(&self) -> impl Iterator<Item = (DefId, &Def)> {
        self.defs
            .iter()
            .enumerate()
            .filter(|(i, d)| d.parent.is_none() && !self.generated.contains(i))
            .map(|(i, d)| (i as DefId, d))
    }

    pub fn source_declarations(&self) -> impl Iterator<Item = (DefId, &Def)> {
        self.top_level().filter(|(_, d)| !d.external())
    }

    pub fn parameter_label(&self, id: LocalId) -> String {
        let local = self.local(id);
        let borrow = match local.kind {
            LocalKind::ParamRef => "&",
            LocalKind::ParamMut => "&mut ",
            _ => "",
        };
        format!("{}: {borrow}{}", local.name, self.display(local.ty))
    }

    pub fn function_result(&self, ty: Type) -> String {
        if matches!(ty, Type::Error | Type::Unit) {
            String::new()
        } else {
            format!(" -> {}", self.display(ty))
        }
    }

    pub fn display(&self, ty: Type) -> String {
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
            Type::Int { signed, bits } => format!("{}{bits}", if signed { 'i' } else { 'u' }),
            Type::Float { bits } => format!("f{bits}"),
            Type::Simd { lanes } => format!("f32x{lanes}"),
            Type::Record(id) | Type::Enum(id) => self
                .defs
                .get(id.index())
                .map_or_else(|| "record".into(), |d| d.name.clone()),
            Type::Array(id) => match self.arrays.get(id.index()) {
                Some(array) => {
                    let element = self.display(array.element);
                    match array.index {
                        Some(index) => format!("[{element}; {}]", self.display(Type::Enum(index))),
                        None => format!("[{element}; {}]", array.length),
                    }
                }
                None => "array".into(),
            },
            Type::Buffer(id) => self.arrays.get(id.index()).map_or_else(
                || "Buffer".into(),
                |shape| format!("Buffer<{}>", self.display(shape.element)),
            ),
            Type::Error => "_".into(),
        }
    }

    /// The declaration of a record type.
    pub fn record(&self, ty: Type) -> Option<DefId> {
        match ty {
            Type::Record(id) if id.index() < self.defs.len() => Some(id.index() as DefId),
            _ => None,
        }
    }

    pub fn type_name(&self, name: &str) -> Type {
        primitive(name).unwrap_or_else(|| match self.lookup(name) {
            Some(def)
                if matches!(
                    self.def(def).kind,
                    DefKind::Struct | DefKind::Relation | DefKind::Event | DefKind::Projection
                ) =>
            {
                Type::Record(recs::syntax::ast::DeclId::from_index(def as usize))
            }
            Some(def) if self.def(def).kind == DefKind::Enum => {
                Type::Enum(recs::syntax::ast::DeclId::from_index(def as usize))
            }
            _ => Type::Error,
        })
    }
}

/// Whether two types match for ranking.
pub fn fits(actual: Type, expected: Type) -> bool {
    actual != Type::Error && expected != Type::Error && actual == expected
}
