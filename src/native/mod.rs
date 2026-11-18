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

#[derive(Debug)]
enum LowerError {
    Layout(layout::Error),
    Unsupported(Vec<Diagnostic>),
}

impl From<layout::Error> for LowerError {
    fn from(error: layout::Error) -> Self {
        Self::Layout(error)
    }
}

/// Parse, check and translate a source file to a standalone C translation unit.
pub fn compile(source: &Source<'_>) -> Result<String, CompileError> {
    compile_with_limit(
        source,
        std::num::NonZeroU32::new(crate::ir::ExecutionDefaults::default().max_catch_up).unwrap(),
    )
}

pub fn compile_with_limit(
    source: &Source<'_>,
    max_catch_up: std::num::NonZeroU32,
) -> Result<String, CompileError> {
    let hir = crate::lower(source).map_err(CompileError::Frontend)?;
    emit_with_limit(source, &hir, max_catch_up.get())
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
        LowerError::Unsupported(diagnostics) => CompileError::Unsupported(diagnostics),
        LowerError::Layout(layout::Error::Cycle) => {
            CompileError::Defect("recursive record layout".into())
        }
        LowerError::Layout(layout::Error::WorldTooLarge(id)) => {
            CompileError::Unsupported(vec![Diagnostic::new(
                "N009",
                hir.declaration_info[id.index()].span,
                "static world exceeds target storage capacity",
            )])
        }
        LowerError::Layout(layout::Error::TooLarge(id)) => {
            CompileError::Unsupported(vec![Diagnostic::new(
                "N009",
                hir.declaration_info[id.index()].span,
                "record exceeds target object size",
            )])
        }
    })?;
    let verified = verify::verify(&ecs, &low).map_err(CompileError::Defect)?;
    Ok(codegen::emit(source, verified, max_catch_up))
}
