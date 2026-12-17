//! Native compilation. Only verified low-level modules reach C emission.
mod codegen;
mod commands;
mod ecs;
mod execution;
mod guards;
mod instances;
mod layout;
mod loans;
mod low;
mod lower;
mod pose;
mod publication;
mod relations;
mod support;
mod verify;
mod world;

#[cfg(test)]
mod oracle;
#[cfg(test)]
mod tests;

pub use codegen::{Artifact, BuildError, Optimization, Runner, Unit, publish, publish_program};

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
    compile_with_limits(source, None, None).map(|unit| unit.source)
}

pub fn compile_with_limit(
    source: &Source<'_>,
    max_catch_up: std::num::NonZeroU32,
) -> Result<String, CompileError> {
    compile_with_limits(source, Some(max_catch_up), None).map(|unit| unit.source)
}

pub fn compile_with_limits(
    source: &Source<'_>,
    max_catch_up: Option<std::num::NonZeroU32>,
    max_transition_waves: Option<std::num::NonZeroU32>,
) -> Result<Unit, CompileError> {
    let mut expanded = Vec::new();
    let (mut hir, cells) = loop {
        let mut hir =
            crate::lower_selected(source, &mut expanded).map_err(CompileError::Frontend)?;
        match instances::freeze_selected(&mut hir) {
            Ok(cells) => break (hir, cells),
            Err(mut ranges) => expanded.append(&mut ranges),
        }
    };
    if let Some(limit) = max_transition_waves {
        hir.analysis.defaults.max_transition_waves = limit.get();
    }
    let catch_up = max_catch_up.map_or(hir.analysis.defaults.max_catch_up, |limit| limit.get());
    emit_with_limit(source, &hir, cells, catch_up)
}

#[cfg(test)]
fn emit_c(source: &Source<'_>, hir: &Hir) -> Result<String, CompileError> {
    emit_with_limit(source, hir, Vec::new(), hir.analysis.defaults.max_catch_up)
        .map(|unit| unit.source)
}

fn emit_with_limit(
    source: &Source<'_>,
    hir: &Hir,
    cells: Vec<instances::Cells>,
    max_catch_up: u32,
) -> Result<Unit, CompileError> {
    let ecs = ecs::Module::new(hir).map_err(CompileError::Unsupported)?;
    let mut low = lower::lower(&ecs).map_err(|error| match error {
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
    if low.engine_graphics {
        for leaf in cells.iter().flat_map(|cells| &cells.leaves) {
            low.engine_meshes[leaf.mesh] = true;
            low.engine_effects |= u8::from(leaf.bloom.intensity > 0.) * crate::ir::Engine::BLOOM;
        }
        for light in cells.iter().flat_map(|cells| &cells.lights) {
            low.engine_effects |= crate::ir::Engine::LOCAL_LIGHTS
                | (u8::from(light.shadows) * crate::ir::Engine::SHADOWS);
        }
        low.engine_cells = cells;
    }
    let verified = verify::verify(&ecs, &low).map_err(CompileError::Defect)?;
    Ok(codegen::emit(source, verified, max_catch_up))
}
