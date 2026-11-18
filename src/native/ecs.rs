use crate::ir::{Boundary, EffectKind, Hir, Phase, SlotKind};
use crate::syntax::ast::DeclId;

/// Execution roots and publication boundaries from the verified schedule.
pub(super) struct Module<'a> {
    pub hir: &'a Hir,
    pub schedule: Schedule,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Schedule {
    pub startup: Vec<DeclId>,
    pub tick: Vec<DeclId>,
    pub shutdown: Vec<DeclId>,
    pub initial_hooks: Vec<DeclId>,
    pub exit_hooks: Vec<(u32, DeclId)>,
    pub enter_hooks: Vec<(u32, DeclId)>,
}

impl Schedule {
    pub fn from_hir(hir: &Hir) -> Self {
        let analysis = &hir.analysis;
        let mut schedule = Self {
            initial_hooks: analysis.initial_hooks.clone(),
            ..Self::default()
        };
        for route in &analysis.hook_routes {
            let hooks = if route.entering {
                &mut schedule.enter_hooks
            } else {
                &mut schedule.exit_hooks
            };
            hooks.push((route.variant, route.hook));
        }
        let mut adjacent = analysis.adjacent.iter().peekable();
        for phase in &analysis.phases {
            let work = match phase.phase {
                Phase::Startup => &mut schedule.startup,
                Phase::Shutdown => &mut schedule.shutdown,
                _ => &mut schedule.tick,
            };
            append(hir, work, phase.slots.clone());
            // Adjacent slots are between lifecycle phases, even after Startup.
            if adjacent.peek().is_some_and(|entry| entry.0 == phase.phase) {
                append(hir, &mut schedule.tick, adjacent.next().unwrap().1.clone());
            }
        }
        schedule
    }

    pub fn work(&self) -> impl Iterator<Item = DeclId> + '_ {
        self.startup
            .iter()
            .chain(&self.tick)
            .chain(&self.shutdown)
            .copied()
    }
}

fn append(hir: &Hir, work: &mut Vec<DeclId>, slots: std::ops::Range<u32>) {
    for index in slots {
        let slot = &hir.analysis.slots[index as usize];
        match slot.kind {
            SlotKind::Work(id) => work.push(id),
            SlotKind::CadenceGroup(_) => work.extend(
                hir.analysis.members[slot.members.start as usize..slot.members.end as usize]
                    .iter()
                    .copied(),
            ),
        }
    }
}

impl<'a> Module<'a> {
    pub fn new(hir: &'a Hir) -> Result<Self, Vec<crate::source::Diagnostic>> {
        super::support::check(hir)?;
        let schedule = Schedule::from_hir(hir);
        debug_assert!(
            schedule.work().all(|id| {
                hir.analysis.bodies[id.index()].boundary == Some(Boundary::Invocation)
            })
        );
        Ok(Self { hir, schedule })
    }

    pub fn effects(&self, id: DeclId) -> impl Iterator<Item = EffectKind> + '_ {
        self.hir
            .effects(self.hir.analysis.bodies[id.index()].effects.clone())
            .map(|effect| effect.kind)
    }
}
