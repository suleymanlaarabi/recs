//! Typed frontend tables. IDs are local to one compilation.
use crate::source::Span;
use crate::syntax::ast::{Assign, Binary, DeclId, Filter, Node, PassMode, Unary};

pub(crate) const U32: Type = Type::Int {
    signed: false,
    bits: 32,
};

macro_rules! ids {
    ($($id:ident),+) => {$(
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub struct $id(pub(crate) u32);
        impl $id {
            pub fn index(self) -> usize { self.0 as usize }
        }
    )+};
}
mod analysis;
mod dump;
mod verify;
pub use analysis::*;
pub use verify::VerificationError;
#[cfg(feature = "native")]
pub(crate) use verify::scope_intervals;

ids!(
    ValueId, FieldId, LocalId, QueryId, FlowId, ConstantId, ArrayId
);

impl ArrayId {
    pub fn new(index: usize) -> Self {
        Self(index as u32)
    }
}

/// A fixed array type. Types are interned, so equal shapes share one id.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ArrayType {
    pub element: Type,
    pub length: u32,
    /// The enum that indexes the array, for `[T; Enum]`.
    pub index: Option<DeclId>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Type {
    Unit,
    Bool,
    String,
    AudioClip,
    AvatarModel,
    AnimationClip,
    /// A 3D model, embedded as the tables of a `MeshData`.
    MeshFile,
    /// A picture that a surface samples.
    Texture,
    Duration,
    Entity,
    Int {
        signed: bool,
        bits: u8,
    },
    Float {
        bits: u8,
    },
    /// Fixed-width `f32` SIMD vector (`f32x4` or `f32x8`).
    Simd {
        lanes: u8,
    },
    Record(DeclId),
    /// One byte holding a variant index. An enum has at most 256 variants.
    Enum(DeclId),
    /// Inline fixed-length storage, see `Hir::arrays`.
    Array(ArrayId),
    Buffer(ArrayId),
    Error,
}

impl Type {
    pub(crate) fn is_formattable(self) -> bool {
        self.is_numeric()
            || matches!(
                self,
                Self::Bool | Self::String | Self::Enum(_) | Self::Entity
            )
    }

    pub(crate) fn is_numeric(self) -> bool {
        matches!(self, Self::Int { .. } | Self::Float { .. } | Self::Duration)
    }

    pub(crate) fn is_integer(self) -> bool {
        matches!(self, Self::Int { .. })
    }

    pub(crate) fn is_simd(self) -> bool {
        matches!(self, Self::Simd { .. })
    }

    pub(crate) fn is_float_like(self) -> bool {
        matches!(self, Self::Float { .. } | Self::Simd { .. })
    }

    /// `as` converts between numbers, and between an enum and an integer
    /// by variant index.
    pub(crate) fn converts_to(self, target: Self) -> bool {
        match (self, target) {
            (Self::Enum(_), Self::Enum(_)) => self == target,
            (Self::Enum(_), other) | (other, Self::Enum(_)) => matches!(other, Self::Int { .. }),
            _ => self.is_numeric() && target.is_numeric(),
        }
    }
}

pub(crate) fn integer_bounds(signed: bool, bits: u8) -> (i128, i128) {
    if signed {
        let bound = 1i128 << (bits - 1);
        (-bound, bound - 1)
    } else {
        (0, (1i128 << bits) - 1)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Place {
    Owned,
    Addressable { mutable: bool, alias: bool },
    Optional { mutable: bool },
    Reference { mutable: bool },
}

impl Place {
    pub(crate) fn read_only(self) -> Self {
        match self {
            Self::Addressable { alias, .. } => Self::Addressable {
                mutable: false,
                alias,
            },
            Self::Optional { .. } => Self::Optional { mutable: false },
            Self::Reference { .. } => Self::Reference { mutable: false },
            Self::Owned => Self::Owned,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Constant {
    Unit,
    EmptyBuffer,
    Bool(bool),
    Int(i128),
    F32(f32),
    F64(f64),
    Simd4([f32; 4]),
    Simd8([f32; 8]),
    Duration(u64),
    String(Box<str>),
    Entity(DeclId),
    Record {
        owner: DeclId,
        fields: std::ops::Range<u32>,
    },
    /// Items in `constant_fields`.
    Array {
        ty: ArrayId,
        items: std::ops::Range<u32>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Builtin {
    Min,
    Max,
    Sqrt,
    Sin,
    Cos,
    Tan,
    Atan2,
    Copy,
    Seconds,
    Abs,
    Clamp,
    Floor,
    Fract,
    Hash,
    /// One round of a hash, for the noise of surfaces.
    Stir,
    Rand01,
    TrailingZeros,
    LeadingZeros,
    CountOnes,
    Fma,
    Select,
    /// The number that the caller of the program chose, or its argument.
    Chosen,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Key {
    Component(DeclId),
    Pair { relation: DeclId, target: ValueId },
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub key: Key,
    pub value: Option<ValueId>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BufferOp {
    CheckedEnd,
    Count,
    Capacity,
    Reserve,
    Push,
    Clear,
    Truncate,
    Append,
    Insert,
    Remove,
    SwapRemove,
}

impl BufferOp {
    pub fn writes(self) -> bool {
        !matches!(self, Self::Count | Self::Capacity | Self::CheckedEnd)
    }

    /// The types of the arguments of a buffer of `element`.
    pub fn arguments(self, buffer: ArrayId, element: Type) -> [Option<Type>; 2] {
        match self {
            Self::Count | Self::Capacity | Self::Clear => [None; 2],
            Self::CheckedEnd | Self::Reserve | Self::Truncate | Self::Remove | Self::SwapRemove => {
                [Some(U32), None]
            }
            Self::Push => [Some(element), None],
            Self::Insert => [Some(U32), Some(element)],
            Self::Append => [Some(Type::Buffer(buffer)), None],
        }
    }

    /// Whether an index that was in range can leave it.
    pub fn shrinks(self) -> bool {
        matches!(
            self,
            Self::Clear | Self::Truncate | Self::Remove | Self::SwapRemove
        )
    }

    /// Whether the operation checks an index or a length given by the program.
    pub fn checks_index(self) -> bool {
        matches!(
            self,
            Self::CheckedEnd | Self::Insert | Self::Remove | Self::SwapRemove
        )
    }
}

#[derive(Clone, Debug)]
pub enum Operation {
    Error,
    Literal(Constant),
    Local(LocalId),
    Global(DeclId),
    Variant {
        state: DeclId,
        index: u32,
    },
    /// `time.delta`, `time.elapsed`, or with `since`, the simulation time
    /// since the last deadline of a periodic system.
    Time {
        elapsed: bool,
        since: Option<DeclId>,
    },
    /// `time.spent`, the wall time since the frame started.
    Spent,
    Field(ValueId, FieldId),
    /// An array element. `checked` marks an integer index not proved in range.
    Index {
        base: ValueId,
        index: ValueId,
        checked: bool,
    },
    Buffer {
        base: ValueId,
        op: BufferOp,
        arguments: [Option<ValueId>; 2],
    },
    Access(ValueId, Key),
    /// The target of the entity's pair of an exclusive relation, or a handle
    /// that no entity has.
    Follow(ValueId, DeclId),
    Unary(Unary, ValueId),
    Binary(Binary, ValueId, ValueId),
    /// Evaluate left, then evaluate right only when left equals this flag.
    ShortCircuit {
        left: ValueId,
        right: ValueId,
        evaluate_right_on: bool,
        otherwise: Option<ValueId>,
    },
    QueryRows {
        query: QueryId,
        index: Option<ValueId>,
    },
    QueryIndex {
        query: QueryId,
        entity: ValueId,
    },
    Cast(ValueId),
    Call(DeclId, std::ops::Range<u32>),
    Builtin(Builtin, std::ops::Range<u32>),
    String(std::ops::Range<u32>),
    Print {
        input: ValueId,
        newline: bool,
    },
    Record(std::ops::Range<u32>),
    /// Array items, in `operands`.
    Array(std::ops::Range<u32>),
    /// SIMD vector construction: 1 operand splats, `lanes` operands fill lanes.
    Simd(std::ops::Range<u32>),
    /// One value copied into every element.
    Repeat(ValueId),
    Default(FieldId),
    /// Evaluate overrides and reserve a handle before deferred insertion.
    Spawn(Option<DeclId>, std::ops::Range<u32>),
    /// At publication, verify source and pair target liveness and check
    /// relation constraints against the preceding commands before replacement.
    Add(ValueId, Entry),
    Remove(ValueId, Key),
    Changed(std::ops::Range<u32>),
}

#[derive(Clone, Debug)]
pub struct Value {
    pub ty: Type,
    pub place: Place,
    pub span: Span,
    pub operation: Operation,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub owner: DeclId,
    pub ty: Type,
    pub span: Span,
    pub default: Option<ValueId>,
    pub has_default: bool,
    pub prepared: Option<ConstantId>,
    pub projection_value: Option<ValueId>,
}

#[derive(Clone, Copy, Debug)]
pub struct Local {
    /// Previous active local in lexical order within this body.
    pub previous: Option<LocalId>,
    pub ty: Type,
    pub place: Place,
    pub span: Span,
    pub origin: Origin,
}

#[derive(Clone, Copy, Debug)]
pub enum Origin {
    Owned,
    Parameter(PassMode),
    Presence(ValueId),
    Query(QueryId, u32),
    Event(DeclId),
}

#[derive(Clone, Copy, Debug)]
pub enum Match {
    Source,
    Component(DeclId),
    Pair {
        relation: DeclId,
        target: Option<DeclId>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Term {
    pub filter: Filter,
    pub selector: Match,
    pub span: Span,
}

#[derive(Clone, Copy, Debug)]
pub enum BindingKind {
    Source,
    Data,
    Target,
}

/// A loop binding that reads a component of a pair target. The target is a
/// hidden binding of the query. A row whose target lacks the component is
/// skipped.
#[derive(Clone, Copy, Debug)]
pub struct Lookup {
    pub component: DeclId,
    /// The hidden target binding.
    pub binding: u32,
    /// The position among the bindings a loop names.
    pub slot: u32,
    pub mutable: bool,
    /// Items in `paths`: the relations between the target and the entity read.
    pub path: (u32, u32),
    pub span: Span,
}

#[derive(Clone, Copy, Debug)]
pub struct Binding {
    pub ty: Type,
    pub place: Place,
    pub kind: BindingKind,
    pub term: u32,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Query {
    pub terms: std::ops::Range<u32>,
    pub bindings: std::ops::Range<u32>,
    /// Items in `lookups`.
    pub lookups: std::ops::Range<u32>,
    pub multiple_rows: bool,
    pub changed: bool,
    /// An entity computed before the loop. The query then has one pair term,
    /// open, and only yields its rows with this target.
    pub seek: Option<LocalId>,
    /// `seek` is the source of the pairs instead of their target.
    pub outgoing: bool,
}

/// One instruction or terminator per node. Assignment prepares its place
/// and reads the old value before evaluating the RHS of a compound update.
/// It computes and checks the result before writing to the prepared place.
#[derive(Clone, Debug)]
pub enum Flow {
    End,
    Evaluate(ValueId, FlowId),
    Bind(LocalId, ValueId, FlowId),
    Assign {
        target: ValueId,
        op: Assign,
        value: ValueId,
        next: FlowId,
    },
    Branch {
        condition: ValueId,
        yes: FlowId,
        no: FlowId,
    },
    Present {
        value: ValueId,
        alias: LocalId,
        yes: FlowId,
        no: FlowId,
    },
    QueryStart {
        query: QueryId,
        next: FlowId,
    },
    QueryNext {
        query: QueryId,
        locals: std::ops::Range<u32>,
        row: FlowId,
        end: FlowId,
    },
    ParallelFor {
        index: LocalId,
        start: ValueId,
        end: ValueId,
        partition: Option<[ValueId; 3]>,
        body: FlowId,
        next: FlowId,
    },
    ParallelEnd,
    Jump(FlowId),
    Leave {
        from: LocalId,
        until: Option<LocalId>,
        next: FlowId,
    },
    /// Evaluate the value before releasing the active locals.
    Return(Option<ValueId>, Option<LocalId>),
    Emit(DeclId, std::ops::Range<u32>, FlowId),
    Transition(DeclId, u32, FlowId),
    Despawn(ValueId, FlowId),
    Stop(FlowId),
}

impl Flow {
    pub fn successors(&self) -> [Option<FlowId>; 2] {
        match *self {
            Self::Branch { yes, no, .. }
            | Self::Present { yes, no, .. }
            | Self::QueryNext {
                row: yes, end: no, ..
            }
            | Self::ParallelFor {
                body: yes,
                next: no,
                ..
            } => [Some(yes), Some(no)],
            Self::Evaluate(_, next)
            | Self::Bind(_, _, next)
            | Self::Assign { next, .. }
            | Self::QueryStart { next, .. }
            | Self::Jump(next)
            | Self::Leave { next, .. }
            | Self::Emit(_, _, next)
            | Self::Transition(_, _, next)
            | Self::Despawn(_, next)
            | Self::Stop(next) => [Some(next), None],
            Self::Return(..) | Self::End | Self::ParallelEnd => [None, None],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StaticKey {
    Component(DeclId),
    Pair(DeclId, DeclId),
}

#[derive(Clone, Copy, Debug, PartialEq)]
/// Prepared values are immutable templates. Each entity materializes its own data.
pub struct InitialEntry {
    pub key: StaticKey,
    pub value: Option<ConstantId>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Startup,
    Update,
    Shutdown,
    Custom(DeclId),
}

#[derive(Clone, Copy, Debug)]
pub enum OrderTarget {
    Declaration(DeclId),
    Startup,
    Update,
    Shutdown,
}

#[derive(Clone, Copy, Debug)]
pub enum DeclarationKind {
    Component,
    Tag,
    Relation { exclusive: bool, acyclic: bool },
    Event,
    Global { mutable: bool },
    Entity,
    Prefab,
    Function,
    Query,
    State,
    Enum,
    Phase,
    System,
    Handler,
    Derive,
    Projection,
}

#[derive(Clone, Debug, Default)]
pub struct Declaration {
    pub name: Option<Span>,
    pub variants: std::ops::Range<u32>,
    pub fields: std::ops::Range<u32>,
    pub parameters: std::ops::Range<u32>,
    pub constant_function: bool,
    pub inline_function: bool,
    pub result: Option<Type>,
    pub root: Option<FlowId>,
    pub condition: Option<ValueId>,
    pub period: Option<ValueId>,
    pub prepared_period: Option<ConstantId>,
    pub phase: Option<Phase>,
    pub order: std::ops::Range<u32>,
    pub value: Option<ValueId>,
    pub initial_value: Option<ConstantId>,
    pub query_local_default: Option<ValueId>,
    pub prepared_query_local: Option<ConstantId>,
    pub query: Option<QueryId>,
    pub row_locals: std::ops::Range<u32>,
    pub base: Option<DeclId>,
    pub initial_entries: std::ops::Range<u32>,
    pub trigger: Option<Trigger>,
}

#[derive(Clone, Copy, Debug)]
pub enum Trigger {
    Event(DeclId, LocalId),
    State {
        state: DeclId,
        variant: u32,
        entering: bool,
    },
}

/// Entities repeated by a root scene loop. The declarations hold the first
/// instance. Columns hold the initial values that change between instances.
#[derive(Clone, Debug)]
#[cfg_attr(
    not(feature = "native"),
    allow(dead_code, reason = "shared frontend data used by native lowering")
)]
pub(crate) struct InstanceSet {
    pub span: Span,
    pub declarations: std::ops::Range<u32>,
    pub count: u32,
    pub ranges: Vec<(u32, u32)>,
    /// Sorted by initial entry for column and transform lookups.
    pub varying: Vec<Varying>,
}

/// An initial component value with one plan per scalar field.
#[derive(Clone, Debug)]
#[cfg_attr(
    not(feature = "native"),
    allow(dead_code, reason = "shared frontend data used by native lowering")
)]
pub(crate) struct Varying {
    pub entry: u32,
    pub columns: Vec<Vec<u64>>,
    pub expressions: Vec<SceneFloat>,
}

/// A finite f32 expression with bounds proved for the entire loop domain.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SceneFloat {
    pub bounds: [f32; 2],
    pub expression: SceneExpr,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SceneExpr {
    Constant(f32),
    Index(usize, bool),
    Negate(Box<SceneFloat>),
    Binary(crate::syntax::ast::Binary, Box<SceneFloat>, Box<SceneFloat>),
}

impl SceneFloat {
    pub fn constant(value: f32) -> Self {
        Self {
            bounds: [value; 2],
            expression: SceneExpr::Constant(value),
        }
    }
}

#[derive(Default)]
pub struct Hir {
    /// Reports that do not prevent the program from running.
    pub warnings: Vec<crate::source::Diagnostic>,
    /// The variable that the host multiplies the length of a frame by.
    pub(crate) time_scale: Option<DeclId>,
    pub(crate) persist: crate::semantic::persist::Plan,
    pub(crate) audio_clips: Vec<crate::semantic::audio::Clip>,
    /// Validated file contents, by constant value.
    pub(crate) avatar_models: Vec<Vec<u8>>,
    pub(crate) animation_clips: Vec<Vec<u8>>,
    pub(crate) mesh_files: Vec<Vec<u8>>,
    pub(crate) textures: Vec<std::sync::Arc<crate::semantic::texture::Picture>>,
    pub(crate) instances: Vec<InstanceSet>,
    #[cfg(feature = "native")]
    pub(crate) spawn_batches: std::collections::BTreeMap<usize, Vec<SpawnRecipe>>,
    /// A set cannot be evaluated from one template. Expand the source instead.
    pub needs_expansion: bool,
    pub(crate) expansion_ranges: Vec<Span>,
    pub(crate) engine: Option<Engine>,
    pub analysis: Analysis,
    pub declarations: Vec<Declaration>,
    pub fields: Vec<Field>,
    pub locals: Vec<Local>,
    pub local_lists: Vec<LocalId>,
    pub values: Vec<Value>,
    pub operands: Vec<ValueId>,
    pub record_fields: Vec<(FieldId, ValueId)>,
    pub flows: Vec<Node<Flow>>,
    pub terms: Vec<Term>,
    pub bindings: Vec<Binding>,
    pub lookups: Vec<Lookup>,
    /// Relations followed by lookups, all exclusive.
    pub paths: Vec<DeclId>,
    pub queries: Vec<Query>,
    pub query_locals: std::collections::BTreeMap<usize, std::ops::Range<u32>>,
    pub membership_events: std::collections::BTreeMap<usize, [Option<DeclId>; 2]>,
    pub entries: Vec<Entry>,
    pub initial_entries: Vec<InitialEntry>,
    pub constants: Vec<Constant>,
    pub constant_fields: Vec<ConstantId>,
    pub declaration_info: Vec<Node<DeclarationKind>>,
    /// Names of the declarations that the engine libraries add to the program.
    pub library_names: std::collections::BTreeMap<usize, Box<str>>,
    pub variants: Vec<Span>,
    /// Variant spellings, parallel to `variants`; formatting an enum prints them.
    pub variant_names: Vec<Box<str>>,
    pub arrays: Vec<ArrayType>,
    pub orders: Vec<Node<(crate::syntax::ast::Direction, OrderTarget)>>,
    pub call_groups: Vec<u32>,
}

#[cfg(feature = "native")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpawnInput {
    Constant(ConstantId),
    Root,
}

#[cfg(feature = "native")]
pub(crate) struct SpawnRecipe {
    pub site: ValueId,
    /// Each pair's target precedes its optional value, in entry order.
    pub inputs: Vec<SpawnInput>,
    pub count: usize,
    /// Only scalar leaves which change from the first payload are stored.
    pub columns: Vec<SpawnColumn>,
}

#[cfg(feature = "native")]
pub(crate) struct SpawnColumn {
    pub input: usize,
    pub leaf: usize,
    pub bits: Vec<u64>,
}

#[derive(Clone, Copy)]
#[cfg_attr(
    not(feature = "native"),
    allow(dead_code, reason = "shared frontend data used by native lowering")
)]
pub(crate) struct UiBinding {
    pub writer: DeclId,
    /// The writer reacts to a projection. Otherwise it is a loop that
    /// evaluates the value itself.
    pub reactive: bool,
    pub tag: DeclId,
    pub component: DeclId,
    pub field: Option<FieldId>,
    pub span: Span,
}

/// A component whose entities are shaded by a function of the program.
#[derive(Clone, Copy)]
pub(crate) struct Surface {
    pub component: DeclId,
    pub shade: DeclId,
    /// Hands the values of one entity to the renderer.
    #[cfg_attr(not(feature = "native"), allow(dead_code, reason = "native output"))]
    pub paint: DeclId,
    /// Writes `Material.alpha`.
    pub sheer: bool,
    /// The systems that paint every row, then the changed ones.
    pub works: [DeclId; 2],
}

#[derive(Default)]
pub(crate) struct Engine {
    pub canvas: Option<DeclId>,
    pub burst: Option<DeclId>,
    pub play_sound: Option<DeclId>,
    pub spatial_sound: Option<DeclId>,
    pub audio_listener: Option<DeclId>,
    pub tween_targets: std::collections::HashMap<DeclId, Vec<DeclId>>,
    pub curves: Vec<[f64; 3]>,
    pub tweens: Vec<crate::syntax::ast::Tween>,
    pub surfaces: Vec<Surface>,
    /// Some surface reads the time.
    pub animated: bool,
    /// The surfaces of mesh parts, by number, with their values.
    pub materials: Vec<(usize, crate::semantic::Data)>,
    /// `__color_lerp` and `__color_scale`: exact on the GPU.
    pub color_math: [Option<DeclId>; 2],
    /// Reads a texture, for the GPU and for the CPU.
    pub texel: Option<DeclId>,
    /// What a surface answers.
    pub material: Option<DeclId>,
    pub bindings: Vec<UiBinding>,
    pub window: Option<DeclId>,
    pub meshes: [Option<DeclId>; Self::PRIMITIVES.len()],
    /// The component that names a mesh of the program.
    pub shape: Option<DeclId>,
    /// The meshes of the program. Their numbers follow the primitives.
    pub shapes: std::rc::Rc<[std::rc::Rc<crate::geometry::Custom>]>,
    pub transform: Option<DeclId>,
    pub visible: Option<DeclId>,
    pub text3d: Option<DeclId>,
    pub parent: Option<DeclId>,
    pub camera: Option<DeclId>,
    pub view: Option<DeclId>,
    pub light: Option<DeclId>,
    pub point_light: Option<DeclId>,
    pub water: Option<DeclId>,
    pub particles: Option<DeclId>,
    pub volume: Option<DeclId>,
    pub shelter: Option<DeclId>,
    pub fog: Option<DeclId>,
    pub contact: Option<DeclId>,
    pub trail: Option<DeclId>,
    pub avatar: Option<DeclId>,
    /// The points and faces a program writes. Its last field tells which
    /// tables changed, see `Gen::mark_mesh`.
    pub mesh_data: Option<DeclId>,
    pub mesh_pose: Option<DeclId>,
    pub outline: Option<DeclId>,
    pub shape_of: Option<DeclId>,
    pub spot_light: Option<DeclId>,
    pub bloom: Option<DeclId>,
    pub no_shadow_cast: Option<DeclId>,
    pub color: Option<DeclId>,
    pub layers: Option<DeclId>,
    pub anchor: Option<Span>,
    pub host_work: [Option<DeclId>; 16],
    pub ui_flex: Option<DeclId>,
    pub ui_position: Option<DeclId>,
    pub ui_node: Option<DeclId>,
    pub ui_root: Option<DeclId>,
    pub ui_length: Option<DeclId>,
    pub ui_paint: Option<DeclId>,
    pub pixels: Option<DeclId>,
    pub paint: Option<DeclId>,
    pub ui_results: [Option<DeclId>; 2],
    pub ui_hover_events: [Option<DeclId>; 2],
    pub ui_sites: Vec<Span>,
    pub ui_row_source: Option<DeclId>,
    pub ui_scroll: Option<DeclId>,
    pub ui_control: Option<DeclId>,
    pub ui_widget: Option<DeclId>,
    pub ui_text: Option<DeclId>,
    pub ui_image: Option<DeclId>,
    pub ui_icon: Option<DeclId>,
    pub window_input: Option<DeclId>,
    pub window_size: Option<DeclId>,
    pub resources: std::collections::HashMap<DeclId, u16>,
    pub functions: std::collections::HashMap<DeclId, &'static str>,
    pub primary_keys: std::collections::HashMap<&'static str, DeclId>,
}

#[cfg_attr(
    not(feature = "native"),
    allow(dead_code, reason = "shared frontend data used by native lowering")
)]
impl Engine {
    /// The mesh that a `__Shape` value names.
    pub fn shape_of(
        &self,
        constants: &[Constant],
        fields: &[ConstantId],
        value: ConstantId,
    ) -> Option<usize> {
        let Constant::Record { fields: range, .. } = &constants[value.index()] else {
            return None;
        };
        match constants[fields[range.start as usize].index()] {
            Constant::Int(id) => usize::try_from(id).ok(),
            _ => None,
        }
    }

    /// The bounding sphere of a mesh of the program, zero for primitives.
    pub fn sphere(&self, mesh: usize) -> [f32; 4] {
        mesh.checked_sub(Self::PRIMITIVES.len())
            .and_then(|index| self.shapes.get(index))
            .map_or([0.; 4], |shape| {
                let [x, y, z] = shape.fine.center;
                [x, y, z, shape.fine.radius]
            })
    }

    pub const LOCAL_LIGHTS: u16 = 1;
    pub const SHADOWS: u16 = 2;
    pub const WATER: u16 = 8;
    pub const PARTICLES: u16 = 32;
    pub const CANVAS: u16 = 64;
    pub const VISIBLE: u16 = 128;
    pub const TRAIL: u16 = 16;
    pub const BLOOM: u16 = 4;
    pub const FOG: u16 = 256;
    pub const CONTACTS: u16 = 512;
    pub const PRIMITIVES: [(&str, &str); 6] = [
        ("Cube", "BoxMesh"),
        ("Cylinder", "CylinderMesh"),
        ("Sphere", "SphereMesh"),
        ("Torus", "TorusMesh"),
        ("Cone", "ConeMesh"),
        ("TriangularPrism", "TriangularPrismMesh"),
    ];

    // Window, meshes, lights, views, local transforms and tree topology.
    pub const SYNC_MASK: u16 = 1;
    pub const LOCAL: u16 = 16;
    pub const TREE: u16 = 32 | Self::LOCAL | 14 | Self::SURFACES_DIRTY;
    /// Water, trails and particles: rebuilt apart from mesh instances.
    pub const SURFACES_DIRTY: u16 = 256;
    pub const SYNC: usize = 0;
    pub const MESHES: usize = 1;
    pub const LIGHTS: usize = 2;
    pub const VIEWS: usize = 3;
    pub const EVENTS: usize = 4;
    pub const CLOSE: usize = 5;
    pub const INPUT: usize = 6;
    pub const SIZE: usize = 7;
    pub const TOPOLOGY: usize = 8;
    pub const TRANSFORMS: usize = 9;
    pub const RESTYLE: usize = 10;
    pub const SURFACES: usize = 11;
    pub const UI: usize = 12;
    pub const UI_DISPATCH: usize = 14;
    pub const UI_RESULTS: usize = 13;
    pub const VISIBILITY: usize = 15;
    /// A store into Visible: refresh flags, then propagate them.
    pub const VISIBLE_DIRTY: u16 = 4096;
    /// A surface: send its values to the table of materials.
    pub const PAINT: u16 = 8192;
    pub const UI_COLLECTION: u16 = 2048;
    pub const UI_DIRTY: u16 = 512;
    /// A store into Color or Bloom: patch the instance's style in place.
    pub const STYLE: u16 = 128;

    /// Whether the renderer runs this system itself.
    pub fn is_host_work(&self, id: DeclId) -> bool {
        self.host_work.contains(&Some(id)) || self.surfaces.iter().any(|s| s.works.contains(&id))
    }

    /// The surface with this component, by number.
    pub fn surface(&self, component: DeclId) -> Option<usize> {
        self.surfaces.iter().position(|s| s.component == component)
    }

    pub fn hierarchy(&self) -> bool {
        self.host_work[Self::TOPOLOGY].is_some()
    }

    pub fn snapshot(&self, id: DeclId) -> bool {
        self.window_input == Some(id)
            || self.window_size == Some(id)
            || self.ui_row_source == Some(id)
            || self.ui_results.contains(&Some(id))
    }

    pub fn snapshot_observed(&self, hir: &Hir, work: usize) -> bool {
        let id = if work == Self::INPUT {
            self.window_input
        } else {
            self.window_size
        };
        self.component_observed(hir, id)
    }

    pub fn component_observed(&self, hir: &Hir, id: Option<DeclId>) -> bool {
        if id.is_none() {
            return false;
        }
        hir.terms.iter().any(|term| {
            Some(term.span) != self.anchor
                && matches!(term.selector, Match::Component(component) if Some(component) == id)
        }) || hir.analysis.effects.iter().any(|effect| {
            Some(effect.span) != self.anchor
                && matches!(effect.kind, EffectKind::Access(index, _) | EffectKind::Observe(index)
                    if hir.analysis.accesses[index.index()].root.resource() == id)
        })
    }

    pub fn changes(&self, hir: &Hir, work: DeclId) -> u16 {
        hir.effects(hir.analysis.bodies[work.index()].effects.clone())
            .fold(0, |flags, effect| {
                let EffectKind::Access(path, AccessMode::Write) = effect.kind else {
                    return flags;
                };
                let resource = hir.analysis.accesses[path.index()].root.resource();
                let mask = resource
                    .and_then(|id| self.resources.get(&id))
                    .copied()
                    .unwrap_or(0);
                flags
                    | if mask == Self::TREE {
                        Self::LOCAL
                    } else {
                        mask
                    }
            })
    }

    pub fn math(&self, id: DeclId) -> Option<&'static str> {
        self.functions
            .get(&id)
            .copied()
            .filter(|name| matches!(*name, "rotation_euler" | "look_at"))
    }

    pub fn input_kind(&self, function: DeclId) -> u8 {
        match self.functions.get(&function).copied() {
            Some(
                "key_down"
                | "key_pressed"
                | "key_released"
                | "__engine_primary_key_down"
                | "__engine_primary_key_pressed"
                | "__engine_primary_key_released",
            ) => 1,
            Some(
                "mouse_down" | "mouse_pressed" | "mouse_released" | "scene_down" | "scene_pressed"
                | "scene_released",
            ) => 2,
            Some("window_input" | "scene_wheel") => 4,
            Some("window_size") => 8,
            _ => 0,
        }
    }

    /// The input that functions of the engine library read for the program,
    /// such as the window size in `project_to_view`.
    pub fn library_input(&self, hir: &Hir) -> u8 {
        let effects = &hir.analysis.effects;
        effects.iter().fold(0, |bits, effect| {
            let (EffectKind::EngineInput, Some((call, mut from))) = (effect.kind, effect.via)
            else {
                return bits;
            };
            if Some(hir.values[call.index()].span) == self.anchor {
                return bits;
            }
            while let Some((_, next)) = effects[from.index()].via {
                from = next;
            }
            let Site::Value(site) = effects[from.index()].site else {
                return bits;
            };
            match hir.values[site.index()].operation {
                Operation::Call(function, _) => bits | self.input_kind(function),
                _ => bits,
            }
        })
    }

    /// Whether a component or relation belongs to the program alone: adding or
    /// removing it changes no link, pose, material or view.
    pub fn ignores(&self, hir: &Hir, id: DeclId) -> bool {
        self.resources.get(&id).is_none_or(|&mask| mask == 0)
            && !hir.library_names.contains_key(&id.index())
    }

    pub fn can_open_window(&self, hir: &Hir) -> bool {
        let Some(window) = self.window else {
            return false;
        };
        Self::can_have_component(hir, window)
    }

    pub fn render_effects(&self, hir: &Hir) -> u16 {
        let local = [self.point_light, self.spot_light]
            .into_iter()
            .flatten()
            .any(|id| Self::can_have_component(hir, id));
        let shadows = [(self.light, 3), (self.spot_light, 5)]
            .into_iter()
            .any(|(id, field)| {
                id.is_some_and(|id| {
                    Self::field_can_match(hir, id, field, |value| {
                        !matches!(value, Constant::Bool(false))
                    })
                })
            });
        let bloom = self.bloom.is_some_and(|id| {
            Self::field_can_match(hir, id, 1, |value| !matches!(value, Constant::F32(0.0)))
        });
        (u16::from(local) * Self::LOCAL_LIGHTS)
            | (u16::from(shadows) * Self::SHADOWS)
            | (u16::from(
                self.water
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::WATER)
            | (u16::from(
                self.trail
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::TRAIL)
            | (u16::from(
                self.burst.is_some_and(|id| {
                    hir.flows
                        .iter()
                        .any(|node| matches!(node.kind, Flow::Emit(event, _, _) if event == id))
                }) || [self.particles, self.volume]
                    .into_iter()
                    .flatten()
                    .any(|id| Self::can_have_component(hir, id)),
            ) * Self::PARTICLES)
            | (u16::from(
                self.visible
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::VISIBLE)
            | (u16::from(
                self.canvas
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::CANVAS)
            | (u16::from(
                self.contact
                    .is_some_and(|id| Self::can_have_component(hir, id)),
            ) * Self::CONTACTS)
            | (u16::from(self.fog.is_some_and(|id| Self::can_have_component(hir, id))) * Self::FOG)
            | (u16::from(bloom) * Self::BLOOM)
    }

    fn field_can_match(
        hir: &Hir,
        component: DeclId,
        offset: usize,
        matches: impl Fn(&Constant) -> bool,
    ) -> bool {
        let field = FieldId(hir.declarations[component.index()].fields.start + offset as u32);
        Self::can_have_matching_component(hir, component, Some(field), |entry| {
            let Some(value) = entry.value else {
                return true;
            };
            let Constant::Record { fields, .. } = &hir.constants[value.index()] else {
                return true;
            };
            matches(&hir.constants[hir.constant_fields[fields.start as usize + offset].index()])
        })
    }

    pub fn can_have_component(hir: &Hir, component: DeclId) -> bool {
        Self::can_have_matching_component(hir, component, None, |_| true)
    }

    fn can_have_matching_component(
        hir: &Hir,
        component: DeclId,
        field: Option<FieldId>,
        matches: impl Fn(&InitialEntry) -> bool,
    ) -> bool {
        let has_component = |index: usize| {
            let entries = hir.declarations[index].initial_entries.clone();
            hir.initial_entries[entries.start as usize..entries.end as usize]
                .iter()
                .any(|entry| entry.key == StaticKey::Component(component) && matches(entry))
        };
        hir.declaration_info.iter().enumerate().any(|(index, decl)| {
            matches!(decl.kind, DeclarationKind::Entity) && has_component(index)
        }) || hir.analysis.bodies.iter()
            .filter(|body| body.boundary.is_some())
            .flat_map(|body| hir.effects(body.effects.clone()))
            .any(|effect| match effect.kind {
                EffectKind::Structure(Structural::Reserve(prefab)) => {
                    prefab.is_some_and(|id| has_component(id.index()))
                        || matches!(effect.site, Site::Value(value) if
                            matches!(&hir.values[value.index()].operation, Operation::Spawn(_, entries) if
                                hir.entries[entries.start as usize..entries.end as usize]
                                    .iter().any(|entry| entry.key == Key::Component(component))))
                }
                EffectKind::Structure(Structural::Add(access)) => {
                    hir.analysis.accesses[access.index()].root.resource() == Some(component)
                }
                EffectKind::Access(access, AccessMode::Write) if field.is_some() => {
                    let path = &hir.analysis.accesses[access.index()];
                    path.root.resource() == Some(component)
                        && path.fields.first().is_none_or(|written| Some(*written) == field)
                }
                _ => false,
            })
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RuntimeCheck {
    Presence,
    CheckedArithmetic,
    NumericConversion,
    AddAtPublication,
    SpawnAtPublication,
    IndexBounds,
}

impl Value {
    /// Checks still required before range, liveness and presence analysis.
    pub fn runtime_check(&self) -> Option<RuntimeCheck> {
        match &self.operation {
            Operation::Access(..) => Some(RuntimeCheck::Presence),
            Operation::Builtin(Builtin::Abs, _)
                if matches!(self.ty, Type::Int { signed: true, .. }) =>
            {
                Some(RuntimeCheck::CheckedArithmetic)
            }
            Operation::Unary(Unary::Negate, _)
            | Operation::Binary(
                Binary::Add
                | Binary::Subtract
                | Binary::Multiply
                | Binary::Divide
                | Binary::Remainder
                | Binary::Shl
                | Binary::Shr,
                ..,
            ) if matches!(self.ty, Type::Int { .. } | Type::Duration) => {
                Some(RuntimeCheck::CheckedArithmetic)
            }
            Operation::Cast(_)
                if matches!(self.ty, Type::Int { .. } | Type::Duration | Type::Enum(_)) =>
            {
                Some(RuntimeCheck::NumericConversion)
            }
            Operation::Buffer { op, .. } if op.checks_index() => Some(RuntimeCheck::IndexBounds),
            Operation::Index { checked: true, .. }
            | Operation::QueryRows { index: Some(_), .. } => Some(RuntimeCheck::IndexBounds),
            Operation::Add(..) => Some(RuntimeCheck::AddAtPublication),
            Operation::Spawn(..) => Some(RuntimeCheck::SpawnAtPublication),
            _ => None,
        }
    }
}

impl Flow {
    pub fn runtime_check(&self, hir: &Hir) -> Option<RuntimeCheck> {
        if let Self::Assign { target, op, .. } = *self
            && !matches!(
                op,
                Assign::Set | Assign::BitAnd | Assign::BitOr | Assign::BitXor
            )
            && matches!(
                hir.values[target.index()].ty,
                Type::Int { .. } | Type::Duration
            )
        {
            return Some(RuntimeCheck::CheckedArithmetic);
        }
        None
    }
}

impl Hir {
    pub fn partition_shape(&self, args: [ValueId; 3]) -> Option<([DeclId; 3], u32)> {
        let mut buffers = Vec::new();
        for arg in args {
            let v = self.values.get(arg.index())?;
            let Operation::Global(id) = v.operation else {
                return None;
            };
            let Type::Buffer(shape) = v.ty else {
                return None;
            };
            buffers.push((id, self.arrays.get(shape.index())?.element));
        }
        let [(rows, Type::Array(array)), (ends, U32), (dst, _)] = buffers[..] else {
            return None;
        };
        let shape = self.arrays.get(array.index())?;
        (shape.element == U32 && shape.length > 0 && rows != ends && rows != dst && ends != dst)
            .then_some(([rows, ends, dst], shape.length))
    }

    /// Whether `id` is a global buffer. Other buffers are fields of components.
    pub(crate) fn global_buffer(&self, id: ValueId) -> bool {
        let value = &self.values[id.index()];
        matches!(value.ty, Type::Buffer(_)) && matches!(value.operation, Operation::Global(_))
    }

    pub(crate) fn owns_buffer(&self, ty: Type) -> bool {
        match ty {
            Type::Buffer(_) => true,
            Type::Array(id) => self.owns_buffer(self.arrays[id.index()].element),
            Type::Record(id) => self.declarations[id.index()]
                .fields
                .clone()
                .any(|field| self.owns_buffer(self.fields[field as usize].ty)),
            _ => false,
        }
    }

    pub fn partition_row(&self, id: ValueId, rows: DeclId, iter: LocalId) -> bool {
        let op = |id: ValueId| &self.values[id.index()].operation;
        let Operation::Index { base, .. } = *op(id) else {
            return false;
        };
        let Operation::Index { base, index, .. } = *op(base) else {
            return false;
        };
        matches!(*op(base),Operation::Global(g) if g==rows)
            && matches!(*op(index),Operation::Local(i) if i==iter)
    }

    pub fn is_snapshot(&self, id: DeclId) -> bool {
        self.engine
            .as_ref()
            .is_some_and(|engine| engine.snapshot(id))
    }

    /// The spelling of an enum variant.
    pub fn variant_name(&self, id: DeclId, index: i128) -> &str {
        let range = &self.declarations[id.index()].variants;
        &self.variant_names[range.start as usize + index as usize]
    }

    /// Integer bounds of an integer, duration or enum type.
    pub fn integer_range(&self, ty: Type) -> Option<(i128, i128)> {
        Some(match ty {
            Type::Int { signed, bits } => integer_bounds(signed, bits),
            Type::Duration => (0, u64::MAX as i128),
            Type::Enum(id) => (0, self.declarations[id.index()].variants.len() as i128 - 1),
            _ => return None,
        })
    }

    /// The one-argument form of an engine keyboard function.
    pub fn primary_key_overload(&self, name: &str) -> Option<DeclId> {
        self.engine.as_ref()?.primary_keys.get(name).copied()
    }

    /// Whether a spawn at `site` creates an entity with this component or relation.
    pub(crate) fn spawns_component(
        &self,
        prefab: Option<DeclId>,
        site: Site,
        component: DeclId,
    ) -> bool {
        self.spawn_template(prefab).iter().any(|entry| {
            let (StaticKey::Component(key) | StaticKey::Pair(key, _)) = entry.key;
            key == component
        }) || matches!(site, Site::Value(value) if
        matches!(&self.values[value.index()].operation, Operation::Spawn(_, entries) if
            self.entries[entries.start as usize..entries.end as usize].iter().any(|entry| {
                let (Key::Component(key) | Key::Pair { relation: key, .. }) = entry.key;
                key == component
            })))
    }

    pub(crate) fn spawn_template(&self, prefab: Option<DeclId>) -> &[InitialEntry] {
        let Some(prefab) = prefab else { return &[] };
        let entries = &self.declarations[prefab.index()].initial_entries;
        &self.initial_entries[entries.start as usize..entries.end as usize]
    }

    #[cfg(feature = "native")]
    pub(crate) fn membership_filters(
        &self,
        query: QueryId,
    ) -> Option<impl Iterator<Item = (DeclId, bool)> + '_> {
        let terms = self.queries[query.index()].terms.clone();
        let terms = &self.terms[terms.start as usize..terms.end as usize];
        if terms.iter().any(|term| term.filter == Filter::Changed) {
            return None;
        }
        Some(
            terms
                .iter()
                .filter_map(|term| match (term.selector, term.filter) {
                    (Match::Component(key), Filter::Required) => Some((key, true)),
                    (Match::Component(key), Filter::Excluded) => Some((key, false)),
                    _ => None,
                }),
        )
    }

    pub(crate) fn known_bool(&self, mut id: ValueId) -> Option<bool> {
        let mut negate = false;
        loop {
            let flag = match self.values[id.index()].operation {
                Operation::Literal(Constant::Bool(flag)) => flag,
                Operation::Global(decl)
                    if matches!(
                        self.declaration_info[decl.index()].kind,
                        DeclarationKind::Global { mutable: false }
                    ) =>
                {
                    let initial = self.declarations[decl.index()].initial_value?;
                    let Constant::Bool(flag) = self.constants[initial.index()] else {
                        return None;
                    };
                    flag
                }
                Operation::Unary(Unary::Not, operand) => {
                    id = operand;
                    negate = !negate;
                    continue;
                }
                _ => return None,
            };
            return Some(flag ^ negate);
        }
    }

    pub(crate) fn reachable_successors(&self, id: FlowId) -> [Option<FlowId>; 2] {
        let flow = &self.flows[id.index()].kind;
        if let Flow::Branch { condition, yes, no } = *flow
            && let Some(flag) = self.known_bool(condition)
        {
            [Some(if flag { yes } else { no }), None]
        } else {
            flow.successors()
        }
    }

    /// Compare prepared values as expression equality would. Both IDs must
    /// refer to values of the same type.
    pub fn equal(&self, left: ConstantId, right: ConstantId) -> bool {
        self.compare(left, right, false)
    }

    /// Compare prepared derivation results, preserving floating-point bit patterns.
    pub fn same_derived_value(&self, left: ConstantId, right: ConstantId) -> bool {
        self.compare(left, right, true)
    }

    fn compare(&self, left: ConstantId, right: ConstantId, derived: bool) -> bool {
        let mut pair = Some((left, right));
        let mut fields = Vec::new();
        let mut records = std::collections::HashSet::new();
        while let Some((left, right)) = pair {
            let equal = if derived && left == right {
                true
            } else {
                match (
                    &self.constants[left.index()],
                    &self.constants[right.index()],
                ) {
                    (
                        Constant::Record {
                            owner: left_owner,
                            fields: a,
                        },
                        Constant::Record {
                            owner: right_owner,
                            fields: b,
                        },
                    ) if left_owner == right_owner => {
                        let a = &self.constant_fields[a.start as usize..a.end as usize];
                        let b = &self.constant_fields[b.start as usize..b.end as usize];
                        if a.len() != b.len() {
                            return false;
                        }
                        if records.insert((left, right)) {
                            fields.push(a.iter().copied().zip(b.iter().copied()));
                        }
                        true
                    }
                    (Constant::F32(a), Constant::F32(b)) if derived => a.to_bits() == b.to_bits(),
                    (Constant::F64(a), Constant::F64(b)) if derived => a.to_bits() == b.to_bits(),
                    (a, b) => a == b,
                }
            };
            if !equal {
                return false;
            }
            pair = loop {
                let Some(children) = fields.last_mut() else {
                    break None;
                };
                if let Some(child) = children.next() {
                    break Some(child);
                }
                fields.pop();
            };
        }
        true
    }
}
