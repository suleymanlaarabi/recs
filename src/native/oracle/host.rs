//! Logical sequential execution over the verified HIR schedule.
mod cadences;
mod reactions;
use super::{Binding, Fault, Machine, Publication, QueryId, Result, Root, Value};
use crate::ir::{EffectKind, Hir, Trigger};
use crate::native::ecs;
use crate::source::Span;
use crate::syntax::ast::DeclId;
pub(super) use reactions::equal;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

struct Emission {
    reaction: Option<DeclId>,
    values: Vec<Value>,
    rows: Vec<Vec<super::world::Row>>,
}

struct Batch {
    reaction: Option<DeclId>,
    values: Rc<[Value]>,
    rows: Vec<Vec<super::world::Row>>,
}

struct Request {
    machine: DeclId,
    destination: u32,
    span: Span,
    rows: Vec<super::world::Row>,
}

#[derive(Default)]
pub(super) struct Host {
    states: Vec<u32>,
    effective: Vec<u32>,
    pub stopped: bool,
    pub elapsed: u64,
    pub delta: u64,
    pub simulation: u64,
    pub real: u64,
    requests: Vec<Request>,
    hook_rows: Vec<super::world::Row>,
    emissions: Vec<(DeclId, Emission)>,
    queues: HashMap<DeclId, Vec<Rc<Batch>>>,
    reactions: reactions::Reactions,
    timers: Vec<cadences::Timer>,
    consumer: Option<DeclId>,
    reacting: Option<DeclId>,
    traversed: HashSet<QueryId>,
    cursors: HashMap<(DeclId, QueryId), u64>,
    version: u64,
    versions: HashMap<Root, u64>,
    dirty: HashSet<Root>,
}

fn host_fault(code: &'static str) -> Fault {
    Fault {
        code,
        span: Span {
            file: crate::source::FileId(0),
            start: 0,
            end: 0,
        },
    }
}

impl Host {
    pub fn new(hir: &Hir) -> Self {
        Self {
            states: vec![0; hir.declarations.len()],
            effective: vec![0; hir.declarations.len()],
            timers: vec![cadences::Timer::default(); hir.declarations.len()],
            reactions: reactions::Reactions::new(hir),
            ..Self::default()
        }
    }

    pub fn state(&self, id: DeclId) -> u32 {
        self.states[id.index()]
    }

    pub fn request(
        &mut self,
        machine: DeclId,
        destination: u32,
        span: Span,
        rows: Vec<super::world::Row>,
    ) {
        if self.effective[machine.index()] != destination {
            self.requests.push(Request {
                machine,
                destination,
                span,
                rows,
            });
        }
    }

    pub fn emit(&mut self, event: DeclId, value: Value, rows: Vec<super::world::Row>) {
        if let Some((_, batch)) = self.emissions.iter_mut().find(|(id, _)| *id == event) {
            batch.values.push(value);
            batch.rows.push(rows);
        } else {
            self.emissions.push((
                event,
                Emission {
                    reaction: self.reacting,
                    values: vec![value],
                    rows: vec![rows],
                },
            ));
        }
    }

    pub fn traverse(&mut self, hir: &Hir, query: QueryId) {
        if hir.queries[query.index()].changed {
            self.traversed.insert(query);
        }
    }

    pub fn changed(&self, query: QueryId, root: Root) -> bool {
        self.consumer
            .and_then(|consumer| self.cursors.get(&(consumer, query)))
            .is_none_or(|last| {
                self.versions
                    .get(&root)
                    .is_some_and(|version| version > last)
            })
    }

    pub fn touch(&mut self, root: Root) {
        self.dirty.insert(root);
    }

    pub fn touch_structure(&mut self, root: Root) {
        self.touch(root);
        self.reactions.touch_structure(root);
    }

    pub fn remove(&mut self, root: Root) {
        self.dirty.remove(&root);
        self.versions.remove(&root);
    }

    fn begin(&mut self, id: DeclId) {
        self.consumer = Some(id);
        assert!(self.traversed.is_empty());
    }

    fn acknowledge(&mut self) {
        let id = self.consumer.take().unwrap();
        for query in self.traversed.drain() {
            self.cursors.insert((id, query), self.version);
        }
    }

    fn publish_versions(&mut self) -> Result<()> {
        if !self.dirty.is_empty() {
            self.version = self
                .version
                .checked_add(1)
                .ok_or_else(|| host_fault("R017"))?;
            for root in self.dirty.drain() {
                self.versions.insert(root, self.version);
            }
        }
        Ok(())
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
    pub(in crate::native) fn set_change_version(&mut self, version: u64) {
        self.host.version = version;
    }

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
        let observes_delta = self.hir.analysis.dependencies.iter().any(|dependency| {
            matches!(
                self.hir.analysis.effects[dependency.effect.index()].kind,
                EffectKind::Time { elapsed: false }
            )
        });
        while !self.host.stopped && ticks != 0 {
            ticks -= 1;
            let delta = if let Time::Injected(_) = time {
                let Some(start) = samples.next() else {
                    break;
                };
                let target = self.add_clock(previous, period)?;
                assert!(
                    start >= target,
                    "injected clock must reach the requested tick"
                );
                let delta = start - previous;
                self.host.real = start - initial;
                previous = start;
                delta
            } else {
                self.host.real = self.add_clock(self.host.simulation, period)?;
                period
            };
            self.host.simulation = self.add_clock(self.host.simulation, delta)?;
            if std::mem::replace(&mut self.host.delta, delta) != delta && observes_delta {
                self.publish_projection_changes()?;
                self.host.publish_versions()?;
                self.notify()?;
            }
            self.published(Publication::Clock {
                simulation: self.host.simulation,
                delta,
            });
            self.host.elapsed = self.host.simulation;
            self.tick(module, budget)?;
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
        self.refresh_projection_membership();
        self.initialize_reactions()?;
        self.published(Publication::InitialWorld);
        for &id in &module.schedule.facts.initial_hooks {
            self.host.begin(id);
            self.call(id, Vec::new(), None)?;
            self.host.acknowledge();
            self.publish_commands()?;
            self.published(Publication::Hook(id));
        }
        self.transition_waves(module, 1)?;
        self.update_cadences()?;
        self.publish_observers(module)?;
        self.published(Publication::Initialization);
        Ok(())
    }

    fn boundary(&self, kind: u8) -> Boundary {
        Boundary {
            kind,
            simulation: self.host.simulation,
            real: self.host.real,
        }
    }

    fn add_clock(&self, clock: u64, period: u64) -> Result<u64> {
        clock.checked_add(period).ok_or_else(|| host_fault("R010"))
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
        if matches!(
            self.hir.declarations[id.index()].trigger,
            Some(Trigger::Event(..))
        ) {
            let batches = self.host.queues.remove(&id).unwrap_or_default();
            for batch in batches {
                self.host.reacting = batch.reaction;
                self.host.begin(id);
                for (value, rows) in batch.values.iter().zip(&batch.rows) {
                    self.host.hook_rows.clone_from(rows);
                    self.call(id, vec![Binding::Owned(value.clone())], None)?;
                }
                self.host.hook_rows.clear();
                self.host.acknowledge();
                self.host.reactions.acknowledge(id);
                self.publish(module, id)?;
                self.host.reacting = None;
            }
            return Ok(());
        }
        if !self.host.reactions.eligible(id) {
            return Ok(());
        }
        self.host.reacting = Some(id);
        self.host.begin(id);
        if !guard || self.hir.declarations[id.index()].query.is_some() || self.guard(id)? {
            self.call(id, Vec::new(), None)?;
            self.host.reactions.acknowledge(id);
        }
        self.host.acknowledge();
        self.publish(module, id)?;
        self.host.reacting = None;
        Ok(())
    }

    fn publish(&mut self, module: &ecs::Module<'_>, id: DeclId) -> Result<()> {
        self.publish_commands()?;
        if self.transition_waves(module, 0)? {
            self.update_cadences()?;
        }
        self.publish_observers(module)?;
        self.published(Publication::Invocation(id));
        Ok(())
    }

    fn transition_waves(&mut self, module: &ecs::Module<'_>, completed: u32) -> Result<bool> {
        let mut waves = completed;
        while !self.host.requests.is_empty() {
            let requests = std::mem::take(&mut self.host.requests);
            let mut destinations = HashMap::new();
            for request in &requests {
                if let Some(previous) = destinations.insert(request.machine, request.destination)
                    && previous != request.destination
                {
                    return Err(Fault {
                        code: "R012",
                        span: request.span,
                    });
                }
            }
            if waves == self.hir.analysis.defaults.max_transition_waves {
                return Err(Fault {
                    code: "R014",
                    span: requests[0].span,
                });
            }
            for request in &requests {
                self.check_state_feedback(request)?;
            }
            waves += 1;
            for (&machine, &destination) in &destinations {
                self.host.effective[machine.index()] = destination;
            }
            self.run_hooks(module, &destinations, &requests, false)?;
            for (machine, destination) in &destinations {
                self.host.states[machine.index()] = *destination;
            }
            self.published(Publication::StateWave);
            self.run_hooks(module, &destinations, &requests, true)?;
        }
        Ok(waves != completed)
    }

    fn run_hooks(
        &mut self,
        module: &ecs::Module<'_>,
        destinations: &HashMap<DeclId, u32>,
        requests: &[Request],
        entering: bool,
    ) -> Result<()> {
        let mut routes: Vec<_> = module
            .schedule
            .facts
            .hook_routes
            .iter()
            .filter(|route| {
                route.entering == entering
                    && destinations.contains_key(&route.state)
                    && self.host.state(route.state) == route.variant
            })
            .collect();
        routes.sort_unstable_by_key(|route| route.rank);
        for route in routes {
            self.host.hook_rows = requests
                .iter()
                .filter(|request| request.machine == route.state)
                .flat_map(|request| request.rows.iter().cloned())
                .collect();
            self.host.begin(route.hook);
            self.call(route.hook, Vec::new(), None)?;
            self.host.acknowledge();
            self.publish_commands()?;
            self.host.hook_rows.clear();
            self.published(Publication::Hook(route.hook));
        }
        Ok(())
    }

    fn publish_observers(&mut self, module: &ecs::Module<'_>) -> Result<()> {
        self.publish_projection_changes()?;
        self.host.publish_versions()?;
        self.notify()?;
        while !self.host.emissions.is_empty() {
            let mut emissions = std::mem::take(&mut self.host.emissions);
            emissions.sort_unstable_by_key(|(event, _)| event.index());
            let mut evaluated_guard = false;
            for (event, batch) in emissions {
                let batch = Rc::new(Batch {
                    reaction: batch.reaction,
                    values: batch.values.into(),
                    rows: batch.rows,
                });
                for &(source, handler) in &module.schedule.facts.event_routes {
                    if source != event {
                        continue;
                    }
                    self.host.begin(handler);
                    self.host.hook_rows = batch.rows.iter().flatten().cloned().collect();
                    let eligible = self.guard(handler)?;
                    self.host.hook_rows.clear();
                    self.host.acknowledge();
                    evaluated_guard |= self.hir.declarations[handler.index()].condition.is_some();
                    if eligible {
                        self.host
                            .queues
                            .entry(handler)
                            .or_default()
                            .push(batch.clone());
                        self.published(Publication::EventBatch {
                            handler,
                            values: batch.values.clone(),
                        });
                    }
                }
            }
            if evaluated_guard {
                self.publish_commands()?;
                if self.transition_waves(module, 0)? {
                    self.update_cadences()?;
                }
                self.publish_projection_changes()?;
                self.host.publish_versions()?;
                self.notify()?;
                self.published(Publication::EventGuards);
            }
        }
        Ok(())
    }
}
