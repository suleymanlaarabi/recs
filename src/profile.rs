//! Optional frontend instrumentation for the release benchmark.
use crate::{
    ir::Hir,
    source::{Diagnostic, Source},
    syntax::ast::Ast,
};

pub use crate::syntax::profile::{TokenBuffer, tokenize};

#[derive(Clone, Copy, Debug)]
pub enum Stage {
    Types,
    Constants,
    Analysis,
    Verify,
}

pub struct Work {
    pub flow_nodes: usize,
    pub flow_edges: usize,
    pub call_edges: usize,
    pub summary_updates: usize,
    pub conflict_candidates: usize,
    pub order_nodes: usize,
    pub order_edges: usize,
}

impl Work {
    pub(crate) fn new() -> Self {
        Self {
            flow_nodes: 0,
            flow_edges: 0,
            call_edges: 0,
            summary_updates: 0,
            conflict_candidates: 0,
            order_nodes: 0,
            order_edges: 0,
        }
    }
}

pub fn analyze(
    source: &Source<'_>,
    ast: &Ast<'_>,
    mut stage: impl FnMut(Stage),
) -> (Result<Hir, Vec<Diagnostic>>, Work) {
    let mut work = Work::new();
    let result = crate::semantic::analyze_inner(source, ast, &mut stage, &mut work);
    (result, work)
}
