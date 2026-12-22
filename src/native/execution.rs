//! Bind native execution choices after storage and publication planning.
pub(super) mod fusion;
pub(super) mod state_dispatch;
mod systems;

use super::low::Module;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub systems: BTreeMap<u32, systems::Graph>,
    pub system_rejections: BTreeMap<usize, &'static str>,
    pub parallel: BTreeMap<usize, fusion::Loop>,
    pub fusions: fusion::Fusions,
    pub state_dispatch: state_dispatch::StateDispatch,
    pub feedback_scans: Vec<usize>,
    pub feedback_projections: BTreeSet<usize>,
}

// Rows per participant for the cheapest bodies. Costlier rows use a smaller
// grain, see `fusion::Loop::grain`.
pub(super) const ROW_GRAIN: usize = 4096;

pub(super) fn parallel_table(module: &Module<'_>, table: usize, grain: usize) -> bool {
    module.world.dynamic || module.world.tables[table].entities.len() >= 2 * grain
}

impl Plan {
    pub fn bind(module: &Module<'_>) -> Self {
        let mut feedback_scans = module.feedback_scans().collect::<Vec<_>>();
        feedback_scans.sort_unstable();
        let feedback_projections = module.feedback_projections(&feedback_scans);
        let fusions = fusion::Fusions::plan(module);
        let mut parallel = BTreeMap::new();
        let mut summaries = systems::Summaries::new();
        for work in module.schedule.work() {
            if !fusions.contains(work.index())
                && let Ok(kernel) = fusion::Loop::parallel(module, &mut summaries, work)
                && (module.world.dynamic
                    || module.scans[kernel.scan]
                        .tables
                        .iter()
                        .any(|&t| parallel_table(module, t, kernel.grain)))
            {
                parallel.insert(work.index(), kernel);
            }
        }
        let (systems, system_rejections) = systems::plan(module, &fusions, &parallel, &mut summaries);
        Self {
            systems,
            system_rejections,
            parallel,
            fusions,
            state_dispatch: state_dispatch::StateDispatch::plan(module),
            feedback_scans,
            feedback_projections,
        }
    }
}

/// Why `work` has no parallel row kernel.
pub(super) fn serial_reason(module: &Module<'_>, work: crate::syntax::ast::DeclId) -> &'static str {
    fusion::Loop::parallel(module, &mut systems::Summaries::new(), work)
        .err()
        .unwrap_or("below dispatch threshold")
}
