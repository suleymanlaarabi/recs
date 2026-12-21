use crate::ir::{
    Builtin, Constant, ConstantId, FieldId, FlowId, LocalId, QueryId, Site, Type, ValueId,
};
use crate::source::Span;
use crate::syntax::ast::{Binary, DeclId, Filter, Unary};
use std::collections::BTreeMap;
use std::ops::Range;

macro_rules! id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(super) struct $name(pub usize);
    };
}
id!(BlockId);
id!(Temp);
id!(PlaceId);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Storage {
    Value,
    Shared,
    Exclusive,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Presence {
    Dynamic(Temp),
    Pair {
        relation: DeclId,
        source: Temp,
        target: Temp,
    },
    OptionalLocal {
        scan: usize,
        source: LocalId,
    },
    Scan {
        scan: usize,
        source: LocalId,
    },
}

#[derive(Debug, PartialEq)]
pub(super) struct Scan {
    pub query: QueryId,
    pub membership_filters: Option<Box<[(DeclId, bool)]>>,
    pub next: FlowId,
    pub tables: std::rc::Rc<[usize]>,
    pub bindings: Box<[(LocalId, super::world::Binding)]>,
    pub pairs: Box<[super::world::PairTerm]>,
    pub projections: Box<[(DeclId, Filter)]>,
    pub pair_driver: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Address {
    Local(LocalId),
    Global(DeclId),
    Field(PlaceId, FieldId),
    /// An array element. The index temp is checked when it is created.
    Index(PlaceId, Temp),
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Place {
    pub address: Address,
    pub origin: ValueId,
    pub span: Span,
    pub ty: Type,
    pub align: u64,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Scalar {
    Unary(Unary, Temp),
    Binary(Binary, Temp, Temp),
    Cast(Temp),
    Builtin(Builtin, Temp, Option<Temp>, Option<Temp>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Guard {
    None,
    Overflow,
    Division { signed_min: Option<u8> },
    Shift(u8),
    Conversion(CastBounds),
    Proven(Site),
    InfallibleCast,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum CastBounds {
    Integer {
        below: Option<i128>,
        above: Option<u64>,
        signed_input: bool,
    },
    Float {
        lower: i128,
        inclusive: bool,
        upper_power: u8,
        narrow: bool,
    },
}

#[derive(Debug)]
pub(super) enum Op {
    Literal(Temp, Constant),
    Prepared(Temp, ConstantId),
    Read {
        out: Temp,
        place: PlaceId,
        old: bool,
    },
    TakeField(Temp, Temp, FieldId),
    /// An element of an owned array value, at a subscripted index.
    TakeIndex(Temp, Temp, Temp),
    /// Consume an index for addressing. With a length, fail unless
    /// `0 <= index < length`; without one, the index is proved in range.
    Subscript(Temp, Option<u32>),
    BufferSubscript(PlaceId, Temp),
    ParallelClaim {
        global: DeclId,
        index: Temp,
        iter: LocalId,
        write: bool,
    },
    Buffer {
        out: Temp,
        base: PlaceId,
        op: crate::ir::BufferOp,
        argument: Option<Temp>,
        site: ValueId,
    },
    Array(Temp, Range<usize>),
    Simd(Temp, Range<usize>),
    Repeat(Temp, Temp),
    Borrow(Temp, PlaceId, ValueId),
    Compute {
        out: Temp,
        scalar: Scalar,
        guard: Guard,
        site: Site,
    },
    ShortCircuit {
        site: ValueId,
        out: Temp,
        left: Temp,
        on: bool,
        right: Range<usize>,
        result: Temp,
        otherwise: Option<(Range<usize>, Temp)>,
    },
    QueryRows {
        out: Temp,
        query: crate::ir::QueryId,
        index: Option<Temp>,
        site: ValueId,
    },
    QueryIndex(Temp, usize, Temp, ValueId),
    Call(Temp, DeclId, Range<usize>, ValueId),
    Interpolate(Temp, Range<usize>),
    Print {
        out: Temp,
        parts: Range<usize>,
        site: ValueId,
        newline: bool,
        interpolation: Option<Span>,
    },
    Record(Temp, Range<usize>),
    Bind(LocalId, Temp),
    Store(PlaceId, Temp),
    Drop(Temp),
    EndLocal(LocalId),
    State(Temp, DeclId, u32, ValueId),
    Time(Temp, bool, Option<DeclId>, ValueId),
    Observe(Temp, ValueId),
    Derived(Temp, DeclId, ValueId),
    NoopCommand {
        site: Site,
        out: Temp,
        target: Temp,
    },
    Command {
        site: Site,
        command: super::commands::CommandId,
        out: Option<Temp>,
        target: Option<Temp>,
        payload: Range<usize>,
    },
    Emit(DeclId, Range<usize>),
    Transition(DeclId, u32),
    Stop,
}

#[derive(Debug)]
pub(super) struct Step {
    pub span: Span,
    pub op: Op,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Exit {
    Jump(BlockId),
    Branch(Temp, BlockId, BlockId),
    StaticPresence {
        entity: DeclId,
        location: Option<super::world::Location>,
        origin: ValueId,
        alias: LocalId,
        next: BlockId,
    },
    Present {
        input: Presence,
        origin: ValueId,
        alias: LocalId,
        yes: BlockId,
        no: BlockId,
    },
    ScanStart {
        scan: usize,
        next: BlockId,
    },
    ScanNext {
        scan: usize,
        row: BlockId,
        end: BlockId,
    },
    EmptyScan {
        scan: usize,
        end: BlockId,
    },
    ParallelFor {
        loop_id: usize,
        start: Temp,
        end: Temp,
        body: BlockId,
        next: BlockId,
    },
    ParallelEnd,
    Return(Option<Temp>),
}

#[derive(Debug)]
pub(super) struct ParallelLoop {
    pub partition: Option<([DeclId; 3], u32)>,
    pub index: LocalId,
    pub captures: Box<[LocalId]>,
    pub claims: Box<[DeclId]>,
    pub writes: Box<[DeclId]>,
}

impl Exit {
    pub fn targets(self) -> [Option<BlockId>; 2] {
        match self {
            Self::Jump(next)
            | Self::StaticPresence { next, .. }
            | Self::ScanStart { next, .. }
            | Self::EmptyScan { end: next, .. } => [Some(next), None],
            Self::Branch(_, yes, no)
            | Self::Present { yes, no, .. }
            | Self::ScanNext {
                row: yes, end: no, ..
            }
            | Self::ParallelFor {
                body: yes,
                next: no,
                ..
            } => [Some(yes), Some(no)],
            Self::Return(_) | Self::ParallelEnd => [None, None],
        }
    }
}

pub(super) struct Block {
    pub owner: DeclId,
    pub origin: FlowId,
    pub code: Range<usize>,
    pub exit: Exit,
}

pub(super) struct Expression {
    pub origin: ValueId,
    pub temps: Range<usize>,
    pub code: Range<usize>,
    pub result: Temp,
}

pub(super) struct Function {
    pub expression: Option<Expression>,
    pub inline: bool,
    pub result: Type,
    pub parameters: Range<u32>,
    pub blocks: Range<usize>,
    pub temps: Range<usize>,
    pub locals: Vec<LocalId>,
    pub scans: Range<usize>,
    pub entry: BlockId,
}

pub(super) struct Global {
    pub ty: Type,
    pub mutable: bool,
    pub initial: ConstantId,
}

pub(super) struct Projection {
    pub bindings: Vec<(LocalId, super::world::Binding)>,
    pub components: Vec<(DeclId, Filter)>,
    pub pairs: Box<[super::world::PairTerm]>,
    pub fields: Vec<(FieldId, Expression)>,
}

#[derive(Default, PartialEq)]
pub(super) struct BufferFacts {
    pub versioned: std::collections::BTreeSet<usize>,
    pub stable_shape: std::collections::HashSet<usize>,
    pub partition_entries: std::collections::HashSet<usize>,
    pub intervals: BTreeMap<usize, (u32, u32)>,
    pub in_range: BTreeMap<usize, DeclId>,
    pub columns: std::collections::HashMap<DeclId, usize>,
    pub packed: std::collections::HashSet<DeclId>,
    pub members: BTreeMap<usize, usize>,
    pub valid: BTreeMap<usize, usize>,
    pub reserved: std::collections::BTreeSet<usize>,
}

impl BufferFacts {
    pub fn proves_index(&self, buffer: DeclId, index: Temp) -> bool {
        self.in_range.get(&index.0) == Some(&buffer)
            || self
                .columns
                .get(&buffer)
                .is_some_and(|q| self.valid.get(&index.0) == Some(q))
    }
}

pub(super) struct DenseQuery {
    /// Fixed membership permits arithmetic or a constant slot-to-row image.
    pub fixed: bool,
    pub first: Option<u64>,
    pub count: u32,
    pub slots: u32,
    pub required: Vec<DeclId>,
    pub excluded: Vec<DeclId>,
    pub columns: Vec<(DeclId, ConstantId)>,
    pub events: [Option<DeclId>; 2],
}

impl DenseQuery {
    pub(in crate::native) fn matches(&self, table: &super::world::Table) -> bool {
        self.required.iter().all(|&id| table.contains(id))
            && self.excluded.iter().all(|&id| !table.contains(id))
    }
}

pub(super) struct Module<'a> {
    pub buffers: BufferFacts,
    pub dense_queries: BTreeMap<usize, DenseQuery>,
    pub engine: Option<&'a crate::ir::Engine>,
    pub engine_graphics: bool,
    pub engine_cells: super::instances::RenderPlan,
    pub engine_effects: u8,
    pub engine_meshes: [bool; crate::ir::Engine::PRIMITIVES.len()],
    pub engine_changes: Vec<u16>,
    pub visual_color: Option<DeclId>,
    pub fixed_meshes: bool,
    pub tint_tables: Option<Vec<bool>>,
    pub pose_tables: Option<(usize, Vec<bool>)>,
    pub engine_pose_sources: Option<Vec<DeclId>>,
    pub engine_snapshots: [bool; 2],
    pub engine_input: u8,
    pub ui_icons: Option<(DeclId, [bool; 256])>,
    pub schedule: super::ecs::Schedule<'a>,
    pub commands: super::commands::Plan,
    pub mutations: super::commands::Mutations,
    pub relations: super::relations::Plan,
    pub payloads: Vec<(super::commands::Payload, Temp)>,
    pub layouts: super::layout::Layouts,
    pub records: Vec<Range<u32>>,
    pub field_types: Vec<Type>,
    pub local_types: Vec<Type>,
    pub storage: Vec<Storage>,
    pub stable_locals: Vec<bool>,
    pub parameter_locals: Vec<bool>,
    pub world: super::world::World,
    pub loans: super::loans::Plan,
    pub world_use: super::world::WorldUse,
    pub scans: Vec<Scan>,
    pub parallel_loops: Vec<ParallelLoop>,
    pub constants: &'a [Constant],
    pub constant_fields: &'a [ConstantId],
    pub variant_names: &'a [Box<str>],
    pub enum_variants: Vec<Range<u32>>,
    pub globals: Vec<Option<Global>>,
    pub functions: Vec<Option<Function>>,
    pub projections: BTreeMap<usize, Projection>,
    pub changes: BTreeMap<(usize, usize), ChangeMode>,
    pub host: super::publication::Plan,
    pub execution: super::execution::Plan,
    pub blocks: Vec<Block>,
    pub steps: Vec<Step>,
    pub temps: Vec<Type>,
    pub references: Vec<Storage>,
    pub places: Vec<Place>,
    pub views: Vec<bool>,
    pub args: Vec<Temp>,
    pub fields: Vec<(FieldId, Temp)>,
    /// Aliases found through the target of a pair term in an enclosing scan.
    pub target_presences: std::collections::HashSet<LocalId>,
}

impl Module<'_> {
    pub fn has_calculation(
        &self,
        hir: &crate::ir::Hir,
        calculation: crate::ir::Calculation,
    ) -> bool {
        match calculation {
            crate::ir::Calculation::Global(id) => self.functions[id.index()].is_some(),
            crate::ir::Calculation::Field(field) => self
                .projections
                .contains_key(&hir.fields[field.index()].owner.index()),
            crate::ir::Calculation::Membership(id) => self.projections.contains_key(&id.index()),
        }
    }

    pub fn stable(&self, mut id: PlaceId) -> bool {
        loop {
            match self.places[id.0].address {
                Address::Local(local) => return self.stable_locals[local.index()],
                Address::Global(id) => {
                    return self.globals[id.index()]
                        .as_ref()
                        .is_some_and(|global| !global.mutable);
                }
                Address::Field(base, _) | Address::Index(base, _) => id = base,
            }
        }
    }

    pub fn ty(&self, temp: Temp) -> Type {
        self.temps[temp.0]
    }
}

impl Module<'_> {
    pub fn feedback_scans(&self) -> impl Iterator<Item = usize> + '_ {
        self.host
            .subscription_blocks
            .iter()
            .filter_map(|&block| match self.blocks[block].exit {
                Exit::ScanStart { scan, .. }
                    if self.world.dynamic
                        && !self.host.feedback.is_empty()
                        && self.scans[scan].membership_filters.is_some()
                        && (!self.scans[scan].tables.is_empty()
                            || self.commands.creates_tables()) =>
                {
                    Some(scan)
                }
                _ => None,
            })
    }

    pub fn feedback_projections(&self, scans: &[usize]) -> std::collections::BTreeSet<usize> {
        let mut pending = Vec::new();
        for &scan in scans {
            pending.extend(
                self.scans[scan]
                    .projections
                    .iter()
                    .filter_map(|&(id, filter)| (filter != Filter::Optional).then_some(id.index())),
            );
        }
        let mut seen = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop() {
            if seen.insert(id) {
                pending.extend(self.projections[&id].components.iter().filter_map(
                    |&(id, filter)| {
                        (filter != Filter::Optional && self.projections.contains_key(&id.index()))
                            .then_some(id.index())
                    },
                ));
            }
        }
        seen
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ChangeMode {
    Untracked,
    Initial,
    Rows,
}
