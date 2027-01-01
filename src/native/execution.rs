//! Chooses how work runs: parallel row kernels and dispatch by state.
pub(super) mod effects;
pub(super) mod row_kernels;
pub(super) mod state_dispatch;
pub(super) mod system_graph;

use super::low::Module;
use crate::syntax::ast::DeclId;
use std::collections::BTreeMap;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub parallel: BTreeMap<usize, row_kernels::Loop>,
    /// The systems that can run beside others, by declaration.
    pub systems: BTreeMap<usize, system_graph::System>,
    pub state_dispatch: state_dispatch::StateDispatch,
}

impl Plan {
    pub fn bind(module: &Module<'_>) -> Self {
        let mut summaries = effects::Summaries::default();
        let parallel = module
            .schedule
            .work()
            .filter_map(|work| {
                let kernel = row_kernels::Loop::plan(module, &mut summaries, work).ok()?;
                Some((work.index(), kernel))
            })
            .collect();
        let mut summaries = effects::Summaries::systems();
        let systems = module
            .schedule
            .work()
            .filter_map(|work| {
                let system = system_graph::System::plan(module, &mut summaries, work).ok()?;
                Some((work.index(), system))
            })
            .collect();
        Self {
            systems,
            parallel,
            state_dispatch: state_dispatch::StateDispatch::plan(module),
        }
    }
}

/// Why `work` can or cannot run beside other systems.
pub(super) fn system_reason(module: &Module<'_>, work: DeclId) -> &'static str {
    let mut summaries = effects::Summaries::systems();
    system_graph::System::plan(module, &mut summaries, work)
        .err()
        .unwrap_or("can run beside other systems")
}

/// Why `work` has no parallel row kernel.
pub(super) fn serial_reason(module: &Module<'_>, work: DeclId) -> &'static str {
    row_kernels::Loop::plan(module, &mut effects::Summaries::default(), work)
        .err()
        .unwrap_or("independent row ranges")
}
