pub(super) mod effects;
pub(super) mod row_kernels;
pub(super) mod state_dispatch;

use super::low::Module;
use crate::syntax::ast::DeclId;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub parallel: BTreeMap<usize, row_kernels::Loop>,
    pub state_dispatch: state_dispatch::StateDispatch,
    pub feedback_scans: Vec<usize>,
    pub feedback_projections: BTreeSet<usize>,
}

impl Plan {
    pub fn bind(module: &Module<'_>) -> Self {
        let mut feedback_scans = module.feedback_scans().collect::<Vec<_>>();
        feedback_scans.sort_unstable();
        let feedback_projections = module.feedback_projections(&feedback_scans);
        let mut summaries = effects::Summaries::new();
        let parallel = module
            .schedule
            .work()
            .filter_map(|work| {
                let kernel = row_kernels::Loop::plan(module, &mut summaries, work).ok()?;
                Some((work.index(), kernel))
            })
            .collect();
        Self {
            parallel,
            state_dispatch: state_dispatch::StateDispatch::plan(module),
            feedback_scans,
            feedback_projections,
        }
    }
}

/// Why `work` has no parallel row kernel.
pub(super) fn serial_reason(module: &Module<'_>, work: DeclId) -> &'static str {
    row_kernels::Loop::plan(module, &mut effects::Summaries::new(), work)
        .err()
        .unwrap_or("independent row ranges")
}
