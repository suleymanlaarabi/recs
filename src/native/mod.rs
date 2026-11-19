//! Native compilation. Only verified low-level modules reach C emission.
mod codegen;
mod commands;
mod ecs;
mod guards;
mod layout;
mod loans;
mod low;
mod lower;
mod publication;
mod relations;
mod support;
mod verify;
mod world;

#[cfg(test)]
mod oracle;
#[cfg(test)]
mod tests;

pub use codegen::{Artifact, BuildError, Optimization, Runner, publish};

use crate::{
    ir::Hir,
    source::{Diagnostic, Source},
};

#[derive(Debug)]
pub enum CompileError {
    Frontend(Vec<Diagnostic>),
    Unsupported(Vec<Diagnostic>),
    Defect(String),
}

/// Parse, check and translate a source file to a standalone C translation unit.
pub fn compile(source: &Source<'_>) -> Result<String, CompileError> {
    compile_with_limits(source, None, None)
}

pub fn compile_with_limit(
    source: &Source<'_>,
    max_catch_up: std::num::NonZeroU32,
) -> Result<String, CompileError> {
    compile_with_limits(source, Some(max_catch_up), None)
}

pub fn compile_with_limits(
    source: &Source<'_>,
    max_catch_up: Option<std::num::NonZeroU32>,
    max_transition_waves: Option<std::num::NonZeroU32>,
) -> Result<String, CompileError> {
    let mut hir = crate::lower(source).map_err(CompileError::Frontend)?;
    if let Some(limit) = max_transition_waves {
        hir.analysis.defaults.max_transition_waves = limit.get();
    }
    let catch_up = max_catch_up.map_or(hir.analysis.defaults.max_catch_up, |limit| limit.get());
    emit_with_limit(source, &hir, catch_up)
}

#[cfg(test)]
fn emit_c(source: &Source<'_>, hir: &Hir) -> Result<String, CompileError> {
    emit_with_limit(source, hir, hir.analysis.defaults.max_catch_up)
}

fn emit_with_limit(
    source: &Source<'_>,
    hir: &Hir,
    max_catch_up: u32,
) -> Result<String, CompileError> {
    let ecs = ecs::Module::new(hir).map_err(CompileError::Unsupported)?;
    let low = lower::lower(&ecs).map_err(|error| match error {
        layout::Error::Cycle => CompileError::Defect("recursive record layout".into()),
        layout::Error::WorldTooLarge(id) => CompileError::Unsupported(vec![Diagnostic::new(
            "N009",
            hir.declaration_info[id.index()].span,
            "static world exceeds target storage capacity",
        )]),
        layout::Error::TooLarge(id) => CompileError::Unsupported(vec![Diagnostic::new(
            "N009",
            hir.declaration_info[id.index()].span,
            "record exceeds target object size",
        )]),
    })?;
    let mut unsupported_changes = crate::source::Diagnostics::default();
    for scan in &low.scans {
        for raw in hir.queries[scan.query.index()].terms.clone() {
            let term = hir.terms[raw as usize];
            if term.filter == crate::syntax::ast::Filter::Changed
                && (low.commands.migrates()
                    || matches!(term.selector, crate::ir::Match::Pair { .. }))
            {
                unsupported_changes.push(Diagnostic::new(
                    "N006",
                    term.span,
                    "native changed queries require component storage without archetype migration",
                ));
            }
        }
    }
    if !unsupported_changes.is_empty() {
        return Err(CompileError::Unsupported(unsupported_changes.finish()));
    }
    let event_guard_errors: Vec<_> = low
        .host
        .handlers
        .keys()
        .filter_map(|&handler| {
            if low.host.guard_publishes[handler] {
                let condition = hir.declarations[handler]
                    .condition
                    .expect("effectful event guard");
                Some(Diagnostic::new(
                    "N004",
                    hir.values[condition.index()].span,
                    "native event eligibility requires a read-only condition without changed queries",
                ))
            } else {
                None
            }
        })
        .collect();
    if !event_guard_errors.is_empty() {
        return Err(CompileError::Unsupported(event_guard_errors));
    }
    let verified = verify::verify(&ecs, &low).map_err(CompileError::Defect)?;
    Ok(codegen::emit(source, verified, max_catch_up))
}
