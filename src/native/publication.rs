//! Bind write notifications to concrete stores and publication stages to invocations.
use super::{ecs, low::*};
use crate::ir::{AccessMode, AccessRoot, DeclarationKind, EffectKind, FieldId, Operation, Type};
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, BTreeSet};

mod writes;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Signal {
    Derivation,
    Reaction(usize),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Path {
    pub global: DeclId,
    pub fields: Vec<FieldId>,
}

impl Ord for Path {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.global
            .index()
            .cmp(&other.global.index())
            .then_with(|| {
                self.fields
                    .iter()
                    .map(|id| id.index())
                    .cmp(other.fields.iter().map(|id| id.index()))
            })
    }
}

impl PartialOrd for Path {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Path {
    fn overlaps(&self, fields: &[FieldId]) -> bool {
        fields.starts_with(&self.fields) || self.fields.starts_with(fields)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Write {
    pub signal: Signal,
    /// Empty when every possible address writes this signal.
    pub compare: Vec<Path>,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Derivation {
    pub id: DeclId,
    pub ty: Type,
    pub reads: bool,
    pub invalidated: bool,
    pub groups: Vec<usize>,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Cadence {
    pub work: DeclId,
    pub period: u64,
    pub span: Span,
    pub guarded: bool,
    pub state_dependent: bool,
    pub elapsed: bool,
}

#[derive(Clone, Default, Debug, Eq, PartialEq)]
pub(super) struct Stages {
    pub structure: bool,
    pub destinations: Vec<u32>,
    pub derive: bool,
    pub groups: Vec<usize>,
}

#[derive(Default, Debug, Eq, PartialEq)]
pub(super) struct Plan {
    pub stages: Vec<Stages>,
    pub guard_publishes: Vec<bool>,
    pub guard_commands: Vec<bool>,
    pub initial: Stages,
    pub transition: Stages,
    pub requests: bool,
    pub conflicts: bool,
    pub derive: Option<Derivation>,
    pub cadence: Option<Cadence>,
    pub tick_period: u64,
    pub reaction: Option<DeclId>,
    pub feedback: bool,
    pub changed: BTreeMap<usize, usize>,
    pub writes: BTreeMap<usize, Vec<Write>>,
    pub global_groups: BTreeSet<usize>,
}

impl Plan {
    pub fn for_work(&self, schedule: &ecs::Schedule<'_>, work: DeclId) -> &Stages {
        &self.stages[schedule
            .publication(ecs::WorkId(work))
            .expect("publication owner")
            .0]
    }

    pub fn bind(ecs: &ecs::Module<'_>, module: &Module<'_>) -> Self {
        let hir = ecs.hir;
        let mut plan = Self {
            tick_period: hir.analysis.defaults.tick_period_ns,
            stages: vec![Stages::default(); ecs.schedule.points.len()],
            guard_publishes: vec![false; hir.declarations.len()],
            guard_commands: vec![false; hir.declarations.len()],
            ..Self::default()
        };
        for (index, function) in module.functions.iter().enumerate() {
            if let Some(function) = function {
                let id = DeclId::from_index(index);
                if matches!(hir.declaration_info[index].kind, DeclarationKind::Derive) {
                    plan.derive = Some(Derivation {
                        id,
                        ty: function.result,
                        reads: false,
                        invalidated: false,
                        groups: Vec::new(),
                    });
                }
                if let Some(c) = hir.analysis.cadences[index] {
                    let period = hir.declarations[index].period.unwrap();
                    plan.cadence = Some(Cadence {
                        work: id,
                        period: c.period_ns,
                        span: hir.values[period.index()].span,
                        guarded: function.expression.is_some(),
                        state_dependent: hir
                            .analysis
                            .state_consumers
                            .iter()
                            .any(|&(_, consumer)| consumer == id),
                        elapsed: false,
                    });
                }
            }
        }
        // Conditions share the regular expression lowering. Associate calls in
        // their temporary ranges with the guard, including short-circuit arms.
        let mut guards = vec![None; module.temps.len()];
        for (index, function) in module.functions.iter().enumerate() {
            if let Some(expression) = function.as_ref().and_then(|f| f.expression.as_ref())
                && hir.declarations[index].condition.is_some()
            {
                guards[expression.temps.clone()].fill(Some(index));
            }
        }
        let subscriptions: BTreeMap<_, _> = hir
            .analysis
            .subscriptions
            .iter()
            .map(|sub| (sub.site.index(), sub))
            .collect();
        let mut watched = BTreeSet::new();
        let mut emitted_commands = std::collections::HashSet::new();
        for step in &module.steps {
            match step.op {
                Op::Observe(_, id) => {
                    if let Operation::Changed(ref range) = hir.values[id.index()].operation {
                        let group = plan.changed.len();
                        plan.changed.insert(id.index(), group);
                        for arg in range.clone() {
                            let source = hir.operands[arg as usize];
                            let sub = subscriptions[&source.index()];
                            plan.reaction = Some(sub.consumer);
                            let access = &hir.analysis.accesses[sub.access.index()];
                            let AccessRoot::Global(global) = access.root else {
                                unreachable!("validated subscription");
                            };
                            match hir.declaration_info[global.index()].kind {
                                DeclarationKind::Derive => {
                                    plan.derive.as_mut().unwrap().groups.push(group);
                                }
                                DeclarationKind::Global { mutable: true } => {
                                    plan.global_groups.insert(group);
                                    watched.insert((
                                        Path {
                                            global,
                                            fields: access.fields.to_vec(),
                                        },
                                        Signal::Reaction(group),
                                    ));
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Op::Command { site, out, .. } => {
                    emitted_commands.insert(site);
                    if let Some(guard) = out.and_then(|out| guards[out.0]) {
                        plan.guard_publishes[guard] = true;
                        plan.guard_commands[guard] = true;
                    }
                }
                Op::Transition(..) => plan.requests = true,
                Op::Call(out, callee, ..) => {
                    if let Some(guard) = guards[out.0] {
                        plan.guard_commands[guard] |= ecs
                            .effects(callee)
                            .any(|kind| matches!(kind, EffectKind::Structure(_)));
                        plan.guard_publishes[guard] |= ecs.effects(callee).any(|kind| {
                            matches!(
                                kind,
                                EffectKind::Transition(..)
                                    | EffectKind::Access(_, AccessMode::Write)
                            )
                        });
                        plan.guard_publishes[guard] |= plan.guard_commands[guard];
                    }
                }
                Op::Derived(..) => plan.derive.as_mut().unwrap().reads = true,
                Op::Time(_, true, _) => {
                    let c = plan.cadence.as_mut().expect("verified time consumer");
                    c.elapsed = true;
                }
                _ => {}
            }
        }
        if let Some(derive) = &mut plan.derive {
            derive.groups.sort_unstable();
            derive.groups.dedup();
            for dep in hir
                .analysis
                .dependencies
                .iter()
                .filter(|_| derive.reads || !derive.groups.is_empty())
            {
                if let EffectKind::Access(access, AccessMode::Read) =
                    hir.analysis.effects[dep.effect.index()].kind
                {
                    let path = &hir.analysis.accesses[access.index()];
                    if let AccessRoot::Global(global) = path.root
                        && matches!(
                            hir.declaration_info[global.index()].kind,
                            DeclarationKind::Global { mutable: true }
                        )
                    {
                        watched.insert((
                            Path {
                                global,
                                fields: path.fields.to_vec(),
                            },
                            Signal::Derivation,
                        ));
                    }
                }
            }
        }
        let mut by_global = vec![Vec::new(); hir.declarations.len()];
        for (path, signal) in &watched {
            by_global[path.global.index()].push((path, *signal));
        }
        let stages = |id| {
            let mut stages = Stages::default();
            for effect in ecs.body_effects(id) {
                match effect.kind {
                    EffectKind::Structure(_) if emitted_commands.contains(&effect.site) => {
                        stages.structure = true;
                    }
                    EffectKind::Transition(_, variant) => {
                        insert(&mut stages.destinations, variant);
                    }
                    EffectKind::Access(access, AccessMode::Write) => {
                        let access = &hir.analysis.accesses[access.index()];
                        if let AccessRoot::Global(global) = access.root {
                            for &(path, signal) in &by_global[global.index()] {
                                if path.overlaps(&access.fields) {
                                    stages.include(signal);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            stages
        };
        for (index, point) in ecs.schedule.points.iter().enumerate() {
            let bound = stages(point.producer.0);
            plan.conflicts |= bound.destinations.len() > 1;
            plan.stages[index] = bound;
        }
        for &id in &hir.analysis.initial_hooks {
            plan.initial
                .merge_observers(plan.for_work(&ecs.schedule, id).clone());
        }
        for route in &hir.analysis.hook_routes {
            plan.transition
                .merge_observers(plan.for_work(&ecs.schedule, route.hook).clone());
        }
        plan.feedback = plan
            .reaction
            .is_some_and(|id| hir.analysis.dynamic_feedback.contains(&id));
        if !watched.is_empty() {
            plan.bind_writes(module, &by_global);
        }
        if let Some(derive) = &mut plan.derive {
            derive.invalidated = plan
                .writes
                .values()
                .flatten()
                .any(|write| write.signal == Signal::Derivation);
        }
        plan
    }
}

fn insert<T: Ord>(set: &mut Vec<T>, value: T) {
    if let Err(at) = set.binary_search(&value) {
        set.insert(at, value);
    }
}

impl Stages {
    fn include(&mut self, signal: Signal) {
        match signal {
            Signal::Derivation => self.derive = true,
            Signal::Reaction(group) => {
                insert(&mut self.groups, group);
            }
        }
    }

    pub fn merge_observers(&mut self, other: Self) {
        self.derive |= other.derive;
        for group in other.groups {
            self.include(Signal::Reaction(group));
        }
    }
}
