use crate::ir::{Boundary, Hir, Phase, SlotKind};
use crate::source::{Diagnostic, Span};
use crate::syntax::ast::DeclId;

/// Retain frontend tables by identity. The schedule identifies the execution
/// root and the publication boundary of each invocation.
pub(super) struct Module<'a> {
    pub hir: &'a Hir,
    pub startup: Vec<Invocation>,
}

pub(super) struct Invocation {
    pub work: DeclId,
    pub span: Span,
    pub publication: Boundary,
}

impl<'a> Module<'a> {
    pub fn new(hir: &'a Hir) -> Result<Self, Vec<Diagnostic>> {
        super::support::check(hir)?;
        let analysis = &hir.analysis;
        let startup = analysis
            .phases
            .iter()
            .find(|phase| phase.phase == Phase::Startup)
            .into_iter()
            .flat_map(|phase| phase.slots.clone())
            .map(|slot| {
                let SlotKind::Work(work) = analysis.slots[slot as usize].kind else {
                    unreachable!("native support excludes cadence groups");
                };
                Invocation {
                    work,
                    span: hir.declaration_info[work.index()].span,
                    publication: analysis.bodies[work.index()]
                        .boundary
                        .expect("work boundary"),
                }
            })
            .collect();
        Ok(Self { hir, startup })
    }
}
