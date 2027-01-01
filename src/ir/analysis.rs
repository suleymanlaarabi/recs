//! Frontend facts indexed by typed HIR IDs.
use super::*;

ids!(AccessId, EffectId, SlotId);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EntityIdentity {
    Static(DeclId),
    Row(LocalId),
    /// A row of a known query in a different invocation.
    AnyRow,
    Local(LocalId),
    Value(ValueId),
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AccessRoot {
    Global(DeclId),
    Local(LocalId),
    Parameter(LocalId),
    Data {
        data: DeclId,
        source: EntityIdentity,
        target: Option<EntityIdentity>,
        query: Option<QueryId>,
    },
}

impl AccessRoot {
    pub(crate) fn resource(self) -> Option<DeclId> {
        match self {
            Self::Global(id) | Self::Data { data: id, .. } => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AccessMode {
    Read,
    Write,
    Presence,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AccessPath {
    pub root: AccessRoot,
    pub fields: FieldPath,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub enum FieldPath {
    #[default]
    Whole,
    Field(FieldId),
    Nested(Box<[FieldId]>),
}

impl From<Vec<FieldId>> for FieldPath {
    fn from(fields: Vec<FieldId>) -> Self {
        match *fields.as_slice() {
            [] => Self::Whole,
            [field] => Self::Field(field),
            _ => Self::Nested(fields.into_boxed_slice()),
        }
    }
}

impl std::ops::Deref for FieldPath {
    type Target = [FieldId];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Whole => &[],
            Self::Field(field) => std::slice::from_ref(field),
            Self::Nested(fields) => fields,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Structural {
    Reserve(Option<DeclId>),
    Add(AccessId),
    Remove(AccessId),
    Despawn(EntityIdentity),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EffectKind {
    Access(AccessId, AccessMode),
    Acquire(AccessId, AccessMode, Option<LocalId>),
    Scan(QueryId),
    ChangedQuery(QueryId),
    Observe(AccessId),
    Structure(Structural),
    Emit(DeclId),
    Transition(DeclId, u32),
    State(DeclId),
    Time { elapsed: bool },
    WallClock,
    EngineInput,
    Stop,
    Print,
    Check(RuntimeCheck),
}

impl EffectKind {
    pub(crate) fn may_publish(
        self,
        accesses: &[AccessPath],
        observed: impl FnOnce(DeclId) -> bool,
        routed: impl FnOnce(DeclId) -> bool,
    ) -> bool {
        match self {
            Self::Transition(..) | Self::Structure(_) | Self::Stop => true,
            Self::Access(path, AccessMode::Write) => {
                accesses[path.index()].root.resource().is_none_or(observed)
            }
            Self::Emit(event) => routed(event),
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Site {
    Value(ValueId),
    Flow(FlowId),
    Declaration(DeclId),
}

#[derive(Clone, Copy, Debug)]
pub struct Effect {
    pub kind: EffectKind,
    pub site: Site,
    pub span: Span,
    /// The call and callee effect that introduced this effect into the summary.
    pub via: Option<(ValueId, EffectId)>,
    pub conditional: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Boundary {
    Invocation,
    Rows(QueryId),
    EventBatch(DeclId),
    Hook,
}

#[derive(Clone, Debug, Default)]
pub struct BodyAnalysis {
    pub direct: std::ops::Range<u32>,
    pub effects: std::ops::Range<u32>,
    pub boundary: Option<Boundary>,
    pub publication_empty: bool,
    pub transition_limit: bool,
    pub requires_time: bool,
    pub requires_consumer: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Loan {
    pub alias: Option<LocalId>,
    pub access: AccessId,
    pub mode: AccessMode,
    pub start: Site,
    pub parent: Option<LocalId>,
    pub until_return: Option<ValueId>,
}

#[derive(Clone, Copy, Debug)]
pub struct AliasCheck {
    pub first: Loan,
    pub second: Loan,
    /// Evaluate only if the binding/access exists at the second site.
    pub when_present: bool,
    /// For a transitive access, check at the callee site on this call path.
    pub through_call: Option<(ValueId, EffectId)>,
}

#[derive(Clone, Copy, Debug)]
pub struct LiveLoan {
    /// Alias is live on entry. On an edge, end aliases absent at its destination.
    pub flow: FlowId,
    pub alias: LocalId,
}

#[derive(Clone, Copy, Debug)]
pub struct LoanEnd {
    pub alias: LocalId,
    pub after: Site,
    /// Distinguishes the read and write of a compound assignment.
    pub mode: AccessMode,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Calculation {
    Global(DeclId),
    Field(FieldId),
    Membership(DeclId),
}

#[derive(Clone, Copy, Debug)]
pub struct Dependency {
    pub calculation: Calculation,
    pub effect: EffectId,
    /// Resolve the observed path on execution of the recorded read.
    pub dynamic: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Subscription {
    pub consumer: DeclId,
    pub access: AccessId,
    pub site: ValueId,
}

#[derive(Clone, Copy, Debug)]
pub struct Cadence {
    pub period_ns: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct ExecutionDefaults {
    pub tick_period_ns: u64,
    pub max_catch_up: u32,
    pub max_transition_waves: u32,
}

impl Default for ExecutionDefaults {
    fn default() -> Self {
        Self {
            tick_period_ns: 16_000_000,
            max_catch_up: 8,
            max_transition_waves: 1024,
        }
    }
}

/// Ordered steps of an invocation or event/row batch publication.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicationStage {
    Structure,
    TransitionWaves,
    Cadences,
    Derivations,
    NotificationsAndEvents,
}

pub const PUBLICATION_STAGES: [PublicationStage; 5] = [
    PublicationStage::Structure,
    PublicationStage::TransitionWaves,
    PublicationStage::Cadences,
    PublicationStage::Derivations,
    PublicationStage::NotificationsAndEvents,
];

#[derive(Clone, Copy, Debug)]
pub struct HookRoute {
    pub state: DeclId,
    pub variant: u32,
    pub entering: bool,
    pub hook: DeclId,
    /// Rank within entry or exit hooks, shared across machines.
    pub rank: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlotKind {
    Work(DeclId),
    CadenceGroup,
}

#[derive(Clone, Debug)]
pub struct Slot {
    pub kind: SlotKind,
    pub members: std::ops::Range<u32>,
}

#[derive(Clone, Copy, Debug)]
pub struct OrderEdge {
    pub before: DeclId,
    pub after: DeclId,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct PhaseSchedule {
    pub phase: Phase,
    pub slots: std::ops::Range<u32>,
}

/// Consecutive slots of a phase that run several times before the next ones.
#[derive(Clone, Debug)]
pub struct Repeat {
    pub phase: DeclId,
    pub slots: std::ops::Range<u32>,
    pub times: u32,
}

impl Analysis {
    /// Cuts `slots` where a repeated phase starts or ends.
    pub fn pieces(
        &self,
        slots: std::ops::Range<u32>,
    ) -> Vec<(std::ops::Range<u32>, Option<&Repeat>)> {
        let mut pieces = Vec::new();
        let mut start = slots.start;
        for repeat in &self.repeats {
            if repeat.slots.start < start || repeat.slots.end > slots.end {
                continue;
            }
            if start < repeat.slots.start {
                pieces.push((start..repeat.slots.start, None));
            }
            pieces.push((repeat.slots.clone(), Some(repeat)));
            start = repeat.slots.end;
        }
        if start < slots.end {
            pieces.push((start..slots.end, None));
        }
        pieces
    }
}

#[derive(Default)]
pub struct Analysis {
    pub bodies: Vec<BodyAnalysis>,
    pub projection_bodies: Vec<BodyAnalysis>,
    pub accesses: Vec<AccessPath>,
    pub effects: Vec<Effect>,
    pub effect_lists: Vec<EffectId>,
    pub loans: Vec<Loan>,
    pub live_loans: Vec<LiveLoan>,
    pub loan_ends: Vec<LoanEnd>,
    pub alias_checks: Vec<AliasCheck>,
    pub proven_arithmetic: Vec<FlowId>,
    pub dependencies: Vec<Dependency>,
    pub subscriptions: Vec<Subscription>,
    pub dynamic_cycles: Vec<Calculation>,
    pub cadences: Vec<Option<Cadence>>,
    /// Own cadence or the cadence inherited from the enclosing phase.
    pub cadence_owner: Vec<Option<DeclId>>,
    pub phases: Vec<PhaseSchedule>,
    /// Slots between phases, keyed by the phase immediately preceding them.
    pub adjacent: Vec<(Phase, std::ops::Range<u32>)>,
    /// Repeated phases, in the order of their slots.
    pub repeats: Vec<Repeat>,
    pub slots: Vec<Slot>,
    pub members: Vec<DeclId>,
    pub work_slots: Vec<Option<SlotId>>,
    pub orders: Vec<OrderEdge>,
    pub exit_hooks: Vec<DeclId>,
    pub enter_hooks: Vec<DeclId>,
    pub event_routes: Vec<(DeclId, DeclId)>,
    pub initial_hooks: Vec<DeclId>,
    pub hook_routes: Vec<HookRoute>,
    pub state_consumers: Vec<(DeclId, DeclId)>,
    pub changed_consumers: Vec<(DeclId, QueryId)>,
    pub observed_data: Vec<DeclId>,
    pub defaults: ExecutionDefaults,
}

impl Hir {
    pub fn flow_check(&self, flow: FlowId) -> Option<RuntimeCheck> {
        let check = self.flows[flow.index()].kind.runtime_check(self)?;
        if self
            .analysis
            .proven_arithmetic
            .binary_search_by_key(&flow.index(), |id| id.index())
            .is_ok()
        {
            return None;
        }
        Some(check)
    }

    pub fn effects(&self, range: std::ops::Range<u32>) -> impl Iterator<Item = &Effect> {
        self.analysis.effect_lists[range.start as usize..range.end as usize]
            .iter()
            .map(|id| &self.analysis.effects[id.index()])
    }
}
