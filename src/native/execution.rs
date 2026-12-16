//! Bind native execution choices after storage and publication planning.
pub(super) mod fusion;
pub(super) mod state_dispatch;

use super::low::Module;
use std::collections::BTreeSet;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub fusions: fusion::Fusions,
    pub state_dispatch: state_dispatch::StateDispatch,
    pub feedback_scans: Vec<usize>,
    pub feedback_projections: BTreeSet<usize>,
}

impl Plan {
    pub fn bind(module: &Module<'_>) -> Self {
        let mut feedback_scans = module.feedback_scans().collect::<Vec<_>>();
        feedback_scans.sort_unstable();
        let feedback_projections = module.feedback_projections(&feedback_scans);
        Self {
            fusions: fusion::Fusions::plan(module),
            state_dispatch: state_dispatch::StateDispatch::plan(module),
            feedback_scans,
            feedback_projections,
        }
    }
}
