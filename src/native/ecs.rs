//! The scheduled work of a program: stages, publications and their consumers.
mod routes;

use crate::ir::{Analysis, Boundary, Effect, EffectKind, Hir, Phase, Site, SlotId, SlotKind};
use crate::syntax::ast::DeclId;
pub(super) use routes::Consumer;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct WorkId(pub DeclId);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct PublicationId(pub usize);

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Publication {
    pub producer: WorkId,
    pub slot: Option<SlotId>,
    pub rank: usize,
    pub kind: Boundary,
    pub routes: std::ops::Range<usize>,
}

/// Retain the verified schedule and facts in their original indexed tables.
#[derive(Clone)]
pub(super) struct Schedule<'a> {
    pub facts: &'a Analysis,
    pub points: std::rc::Rc<[Publication]>,
    pub routes: std::rc::Rc<[routes::Route]>,
    by_producer: std::rc::Rc<[Option<PublicationId>]>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Stage {
    Startup,
    Tick,
    Shutdown,
}

impl<'a> Schedule<'a> {
    fn new(hir: &'a Hir) -> Self {
        let facts = &hir.analysis;
        let mut schedule = Self {
            facts,
            points: [].into(),
            routes: [].into(),
            by_producer: [].into(),
        };
        let mut points = Vec::new();
        let mut by_producer = vec![None; facts.bodies.len()];
        for id in schedule
            .work()
            .chain(schedule.hooks())
            .chain(facts.event_routes.iter().map(|&(_, consumer)| consumer))
        {
            if by_producer[id.index()].is_some() {
                continue;
            }
            let rank = points.len();
            by_producer[id.index()] = Some(PublicationId(rank));
            points.push(Publication {
                producer: WorkId(id),
                slot: facts.work_slots[id.index()],
                rank,
                routes: 0..0,
                kind: facts.bodies[id.index()]
                    .boundary
                    .expect("verified boundary"),
            });
        }
        schedule.by_producer = by_producer.into();
        schedule.routes = routes::bind(hir, &schedule, &mut points).into();
        schedule.points = points.into();
        schedule
    }

    pub fn publication(&self, work: WorkId) -> Option<PublicationId> {
        self.by_producer[work.0.index()]
    }

    pub fn stage_slots(&self, stage: Stage) -> impl Iterator<Item = std::ops::Range<u32>> + 'a {
        self.ranges()
            .filter(move |&(kind, _)| kind == stage)
            .map(|(_, slots)| slots)
    }

    #[cfg(test)]
    pub fn in_stage(&self, stage: Stage) -> impl Iterator<Item = DeclId> + 'a {
        let facts = self.facts;
        self.stage_slots(stage)
            .flat_map(move |slots| Self::slot_work(facts, slots))
            .map(|(_, id)| id)
    }

    pub fn work(&self) -> impl Iterator<Item = DeclId> + 'a {
        self.scheduled_work().map(|(_, id)| id)
    }

    pub fn scheduled_work(&self) -> impl Iterator<Item = (SlotId, DeclId)> + 'a {
        let facts = self.facts;
        self.ranges()
            .flat_map(move |(_, slots)| Self::slot_work(facts, slots))
    }

    pub fn hooks(&self) -> impl Iterator<Item = DeclId> + 'a {
        self.facts.hook_routes.iter().map(|route| route.hook)
    }

    fn ranges(&self) -> impl Iterator<Item = (Stage, std::ops::Range<u32>)> + 'a {
        let facts = self.facts;
        let mut adjacent = facts.adjacent.iter().peekable();
        facts.phases.iter().flat_map(move |phase| {
            let stage = match phase.phase {
                Phase::Startup => Stage::Startup,
                Phase::Shutdown => Stage::Shutdown,
                _ => Stage::Tick,
            };
            let next = adjacent.next_if(|entry| entry.0 == phase.phase);
            [(stage, phase.slots.clone())]
                .into_iter()
                .chain(next.map(|(_, slots)| (Stage::Tick, slots.clone())))
        })
    }

    fn slot_work(
        facts: &'a Analysis,
        slots: std::ops::Range<u32>,
    ) -> impl Iterator<Item = (SlotId, DeclId)> + 'a {
        slots.flat_map(move |index| {
            let slot = &facts.slots[index as usize];
            match &slot.kind {
                SlotKind::Work(id) => std::slice::from_ref(id),
                SlotKind::CadenceGroup => {
                    &facts.members[slot.members.start as usize..slot.members.end as usize]
                }
            }
            .iter()
            .map(move |&decl| (SlotId(index), decl))
        })
    }
}

pub(super) struct Module<'a> {
    pub hir: &'a Hir,
    pub batches: Vec<super::rows::Batch>,
    pub schedule: Schedule<'a>,
    pub engine_graphics: bool,
    pub engine_snapshots: [bool; 2],
}

impl<'a> Module<'a> {
    pub fn new(hir: &'a Hir) -> Result<Self, Vec<crate::source::Diagnostic>> {
        super::support::check(hir)?;
        Ok(Self::from_hir(hir))
    }

    pub(super) fn from_hir(hir: &'a Hir) -> Self {
        let engine_graphics = hir
            .engine
            .as_ref()
            .is_some_and(|engine| engine.can_open_window(hir));
        let engine_snapshots = if let Some(engine) = hir.engine.as_ref().filter(|_| engine_graphics)
        {
            [
                engine.snapshot_observed(hir, crate::ir::Engine::INPUT),
                engine.snapshot_observed(hir, crate::ir::Engine::SIZE),
            ]
        } else {
            [false; 2]
        };
        Self {
            hir,
            batches: Vec::new(),
            schedule: Schedule::new(hir),
            engine_graphics,
            engine_snapshots,
        }
    }

    pub fn engine_work_enabled(&self, work: DeclId) -> bool {
        use crate::ir::Engine;
        let engine = self.hir.engine.as_ref();
        if engine.is_some_and(|e| e.surfaces.iter().any(|s| s.works.contains(&work))) {
            return self.engine_graphics;
        }
        let Some(kind) = self
            .hir
            .engine
            .as_ref()
            .and_then(|engine| engine.host_work.iter().position(|&id| id == Some(work)))
        else {
            return true;
        };
        self.engine_graphics
            && match kind {
                Engine::INPUT => self.engine_snapshots[0],
                Engine::SIZE => self.engine_snapshots[1],
                Engine::UI_RESULTS => self.hir.engine.as_ref().is_some_and(|engine| {
                    engine
                        .ui_results
                        .iter()
                        .any(|&id| engine.component_observed(self.hir, id))
                }),
                _ => true,
            }
    }

    pub fn effects(&self, id: DeclId) -> impl Iterator<Item = EffectKind> + '_ {
        self.body_effects(id).map(|effect| effect.kind)
    }

    pub fn body_effects(&self, id: DeclId) -> impl Iterator<Item = &Effect> + '_ {
        self.hir
            .effects(self.hir.analysis.bodies[id.index()].effects.clone())
    }

    pub fn command_sites(&self) -> impl Iterator<Item = Site> + '_ {
        self.schedule
            .points
            .iter()
            .filter(|point| self.engine_work_enabled(point.producer.0))
            .flat_map(|point| self.body_effects(point.producer.0))
            .filter_map(|effect| {
                matches!(effect.kind, EffectKind::Structure(_)).then_some(effect.site)
            })
    }
}
