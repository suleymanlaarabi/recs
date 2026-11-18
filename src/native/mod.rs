//! Native compilation. Only verified low-level modules reach C emission.
mod codegen;
mod ecs;
mod guards;
mod layout;
mod loans;
mod low;
mod lower;
mod support;
mod verify;
mod world;

#[cfg(test)]
mod oracle;
#[cfg(test)]
mod tests;

pub use codegen::{Artifact, BuildError, Optimization, publish};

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
    let hir = crate::lower(source).map_err(CompileError::Frontend)?;
    emit_c(source, &hir)
}

fn emit_c(source: &Source<'_>, hir: &Hir) -> Result<String, CompileError> {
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
    let verified = verify::verify(&ecs, &low).map_err(CompileError::Defect)?;
    Ok(codegen::emit(source, verified))
}
