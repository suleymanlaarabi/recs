//! Logical sequential execution over the verified HIR schedule.
use super::{Address, Fault, Machine, Result, Root, Value};
use crate::ir::{AccessRoot, Constant, DeclarationKind, EffectKind, Hir, Operation, ValueId};
use crate::native::ecs;
use crate::source::Span;
use crate::syntax::ast::DeclId;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Host {
    pub state: u32,
    pub stopped: bool,
    pub elapsed: u64,
    pub delta: u64,
    pub simulation: u64,
    pub real: u64,
    pub requests: Vec<(u32, Span)>,
    derive: Option<DeclId>,
    cached: Option<Value>,
    published: Option<Value>,
    writes: Vec<Address>,
    reacting: bool,
    groups: Vec<(ValueId, Vec<Address>)>,
    pending: HashSet<ValueId>,
    reaction: Option<DeclId>,
    deadline: Option<u64>,
}

impl Host {
    pub fn new(hir: &Hir) -> Self {
        let mut host = Self {
            derive: hir
                .declaration_info
                .iter()
                .enumerate()
                .find_map(|(i, info)| {
                    matches!(info.kind, DeclarationKind::Derive).then(|| DeclId::from_index(i))
                }),
            reaction: hir.analysis.subscriptions.first().map(|sub| sub.consumer),
            ..Self::default()
        };
        for (raw, value) in hir.values.iter().enumerate() {
            if let Operation::Changed(ref range) = value.operation {
                let id = ValueId(raw as u32);
                let sources: Option<Vec<_>> = range
                    .clone()
                    .map(|arg| {
                        let source = hir.operands[arg as usize];
                        let sub = hir
                            .analysis
                            .subscriptions
                            .iter()
                            .find(|sub| sub.site == source)?;
                        let path = &hir.analysis.accesses[sub.access.index()];
                        let AccessRoot::Global(global) = path.root else {
                            unreachable!()
                        };
                        Some(Address {
                            root: Root::Global(global),
                            fields: path.fields.to_vec(),
                        })
                    })
                    .collect();
                if let Some(sources) = sources {
                    host.pending.insert(id);
                    host.groups.push((id, sources));
                }
            }
        }
        host
    }

    pub fn pending(&self, id: ValueId) -> bool {
        self.pending.contains(&id)
    }
}

pub(in crate::native) enum Time<'a> {
    Finite(u64),
    /// Injected reads at initialization, end of Startup and each attempted tick.
    Injected(&'a [u64]),
}

#[derive(Clone, Copy)]
pub(in crate::native) struct Boundary {
    pub kind: u8,
    pub simulation: u64,
    pub real: u64,
}

impl Machine<'_> {
    pub(in crate::native) fn run(
        &mut self,
        module: &ecs::Module<'_>,
        time: Time<'_>,
        period: u64,
        budget: u32,
        mut observe: impl FnMut(Boundary, &Self),
    ) -> Result<()> {
        let mut samples = match time {
            Time::Injected(times) => times.iter().copied(),
            Time::Finite(_) => [].iter().copied(),
        };
        let initial = samples.next().unwrap_or(0);
        self.startup(module)?;
        observe(self.boundary(0), self);
        let mut previous = samples.next().unwrap_or(0);
        let mut ticks = match time {
            Time::Finite(n) => n,
            Time::Injected(_) => u64::MAX,
        };
        while !self.host.stopped && ticks != 0 {
            ticks -= 1;
            if let Time::Injected(_) = time {
                let Some(start) = samples.next() else {
                    break;
                };
                let target = self.add_clock(previous, period)?;
                assert!(
                    start >= target,
                    "injected clock must reach the requested tick"
                );
                self.host.simulation = self.add_clock(self.host.simulation, start - previous)?;
                self.host.real = start - initial;
                previous = start;
            } else {
                self.host.simulation = self.add_clock(self.host.simulation, period)?;
                self.host.real = self.host.simulation;
            }
            for id in module.schedule.in_stage(crate::native::ecs::Stage::Tick) {
                if let Some(cadence) = self.hir.analysis.cadences[id.index()] {
                    self.host.delta = cadence.period_ns;
                    for _ in 0..budget {
                        let Some(deadline) = self.host.deadline else {
                            break;
                        };
                        if deadline > self.host.simulation {
                            break;
                        }
                        self.host.elapsed = deadline;
                        self.invoke(module, id, !self.state_cadence(id))?;
                        if self.host.deadline == Some(deadline) {
                            self.host.deadline = Some(self.next_deadline(id, deadline)?);
                        }
                    }
                } else {
                    self.invoke(module, id, true)?;
                }
            }
            observe(self.boundary(1), self);
        }
        for id in module
            .schedule
            .in_stage(crate::native::ecs::Stage::Shutdown)
        {
            self.invoke(module, id, true)?;
        }
        observe(self.boundary(2), self);
        Ok(())
    }

    pub(super) fn initialize(&mut self, module: &ecs::Module<'_>) -> Result<()> {
        if self.host.derive.is_some() {
            let value = self.derived()?;
            self.host.published = Some(value);
        }
        for &id in &module.schedule.facts.initial_hooks {
            self.call(id, Vec::new(), None)?;
            self.publish_commands()?;
        }
        self.update_cadence(true)?;
        self.notify()
    }

    fn boundary(&self, kind: u8) -> Boundary {
        Boundary {
            kind,
            simulation: self.host.simulation,
            real: self.host.real,
        }
    }

    fn add_clock(&self, clock: u64, period: u64) -> Result<u64> {
        clock.checked_add(period).ok_or(Fault {
            code: "R010",
            span: Span {
                file: crate::source::FileId(0),
                start: 0,
                end: 0,
            },
        })
    }

    fn next_deadline(&self, id: DeclId, origin: u64) -> Result<u64> {
        let period = self.hir.analysis.cadences[id.index()].unwrap().period_ns;
        let source = self.hir.declarations[id.index()].period.unwrap();
        origin.checked_add(period).ok_or(Fault {
            code: "R011",
            span: self.hir.values[source.index()].span,
        })
    }

    fn state_cadence(&self, id: DeclId) -> bool {
        self.hir
            .analysis
            .state_consumers
            .iter()
            .any(|&(_, consumer)| consumer == id)
    }

    fn update_cadence(&mut self, initial: bool) -> Result<()> {
        let Some(raw) = self.hir.analysis.cadences.iter().position(Option::is_some) else {
            return Ok(());
        };
        let id = DeclId::from_index(raw);
        if self.state_cadence(id) {
            let active = self.guard(id)?;
            self.publish_commands()?;
            if !active {
                self.host.deadline = None;
                return Ok(());
            }
        } else if !initial {
            return Ok(());
        }
        if self.host.deadline.is_none() {
            self.host.deadline = Some(self.next_deadline(id, self.host.simulation)?);
        }
        Ok(())
    }

    fn guard(&mut self, id: DeclId) -> Result<bool> {
        let Some(condition) = self.hir.declarations[id.index()].condition else {
            return Ok(true);
        };
        self.standalone(condition).map(|value| value.truth())
    }

    pub(super) fn invoke(
        &mut self,
        module: &ecs::Module<'_>,
        id: DeclId,
        guard: bool,
    ) -> Result<()> {
        let reaction = self.host.reaction == Some(id);
        if reaction && self.host.pending.is_empty() {
            return Ok(());
        }
        self.host.reacting = reaction;
        if !guard || self.guard(id)? {
            self.call(id, Vec::new(), None)?;
            if reaction {
                self.host.pending.clear();
            }
        }
        self.publish(module)?;
        self.host.reacting = false;
        Ok(())
    }

    fn publish(&mut self, module: &ecs::Module<'_>) -> Result<()> {
        self.publish_commands()?;
        let mut destinations = std::mem::take(&mut self.host.requests).into_iter();
        if let Some((destination, _)) = destinations.next() {
            if let Some((_, span)) = destinations.find(|&(variant, _)| variant != destination) {
                return Err(Fault { code: "R012", span });
            }
            for route in module
                .schedule
                .facts
                .hook_routes
                .iter()
                .filter(|route| !route.entering)
            {
                let (variant, id) = (route.variant, route.hook);
                if variant == self.host.state {
                    self.call(id, Vec::new(), None)?;
                    self.publish_commands()?;
                }
            }
            self.host.state = destination;
            for route in module
                .schedule
                .facts
                .hook_routes
                .iter()
                .filter(|route| route.entering)
            {
                let (variant, id) = (route.variant, route.hook);
                if variant == destination {
                    self.call(id, Vec::new(), None)?;
                    self.publish_commands()?;
                }
            }
            self.update_cadence(false)?;
        }
        self.notify()
    }

    fn notify(&mut self) -> Result<()> {
        let mut derived_subscribed = false;
        let mut affected = Vec::new();
        for (group, sources) in &self.host.groups {
            for source in sources {
                if self.host.writes.iter().any(|write| write.overlaps(source)) {
                    affected.push(*group);
                    break;
                }
            }
            derived_subscribed |= sources.iter().any(|source| self.is_derived(source));
        }
        if derived_subscribed {
            let next = self.derived()?;
            let previous = self.host.published.as_ref().unwrap();
            if !equal(&next, previous) {
                self.host.published = Some(next);
                for (group, sources) in &self.host.groups {
                    if sources.iter().any(|source| self.is_derived(source)) {
                        affected.push(*group);
                    }
                }
            }
        }
        self.host.writes.clear();
        self.host.pending.extend(affected);
        Ok(())
    }

    fn is_derived(&self, source: &Address) -> bool {
        self.host
            .derive
            .is_some_and(|id| source.root == Root::Global(id))
    }

    pub(super) fn derived(&mut self) -> Result<Value> {
        if let Some(value) = &self.host.cached {
            return Ok(value.clone());
        }
        let id = self.host.derive.expect("derive declaration");
        let result = self.standalone(self.hir.declarations[id.index()].value.unwrap())?;
        self.host.cached = Some(result.clone());
        Ok(result)
    }

    pub(super) fn record_write(&mut self, address: Address, span: Span) -> Result<()> {
        if !matches!(address.root, Root::Global(_)) {
            return Ok(());
        }
        let invalidated = self.hir.analysis.dependencies.iter().any(|dep| {
            let EffectKind::Access(access, _) = self.hir.analysis.effects[dep.effect.index()].kind else { return false; };
            let read = &self.hir.analysis.accesses[access.index()];
            matches!(read.root, AccessRoot::Global(id)
                if address.root == Root::Global(id)
                    && (address.fields.starts_with(&read.fields) || read.fields.starts_with(&address.fields)))
        });
        if self.host.reacting
            && self
                .host
                .groups
                .iter()
                .flat_map(|(_, sources)| sources)
                .any(|source| address.overlaps(source) || invalidated && self.is_derived(source))
        {
            return Err(Fault { code: "R013", span });
        }
        if invalidated {
            self.host.cached = None;
        }
        self.host.writes.push(address);
        Ok(())
    }
}

fn equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Scalar(Constant::F32(a)), Value::Scalar(Constant::F32(b))) => {
            a.to_bits() == b.to_bits()
        }
        (Value::Scalar(Constant::F64(a)), Value::Scalar(Constant::F64(b))) => {
            a.to_bits() == b.to_bits()
        }
        _ => left == right,
    }
}
