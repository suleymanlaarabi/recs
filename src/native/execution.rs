//! Bind native execution choices after storage and publication planning.
pub(super) mod fusion;
pub(super) mod state_dispatch;
mod systems;

use super::low::Module;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub systems: BTreeMap<u32, systems::Graph>,
    pub parallel: BTreeMap<usize, fusion::Loop>,
    pub fusions: fusion::Fusions,
    pub state_dispatch: state_dispatch::StateDispatch,
    pub feedback_scans: Vec<usize>,
    pub feedback_projections: BTreeSet<usize>,
}

// Keep at least 4K rows per participant. The row proof excludes shared
// writes, publication, engine mutations, early exits and fallible operations.
pub(super) const ROW_GRAIN: usize = 4096;

pub(super) fn parallel_table(module: &Module<'_>, table: usize) -> bool {
    module.loans.checks.is_empty()
        && if module.world.dynamic {
            !module.commands.creates_tables()
        } else {
            module.world.tables[table].entities.len() >= 2 * ROW_GRAIN
        }
}

impl Plan {
    pub fn bind(module: &Module<'_>) -> Self {
        let mut feedback_scans = module.feedback_scans().collect::<Vec<_>>();
        feedback_scans.sort_unstable();
        let feedback_projections = module.feedback_projections(&feedback_scans);
        let fusions = fusion::Fusions::plan(module);
        let mut parallel = BTreeMap::new();
        if (0..module.world.tables.len()).any(|table| parallel_table(module, table)) {
            for work in module.schedule.work() {
                if !fusions.contains(work.index())
                    && let Ok(kernel) = fusion::Loop::plan(module, work)
                    && (!module.world.dynamic || module.scans[kernel.scan].tables.len() == 1)
                    && module.scans[kernel.scan]
                        .tables
                        .iter()
                        .any(|&t| parallel_table(module, t))
                {
                    parallel.insert(work.index(), kernel);
                }
            }
        }
        Self {
            systems: systems::plan(module, &fusions),
            parallel,
            fusions,
            state_dispatch: state_dispatch::StateDispatch::plan(module),
            feedback_scans,
            feedback_projections,
        }
    }
}
