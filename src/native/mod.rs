//! Native compilation. Only verified low-level modules reach LLVM emission.
mod codegen;
mod commands;
mod diagnostics;
mod ecs;
mod execution;
mod guards;
mod instances;
mod layout;
mod loans;
mod low;
mod lower;
mod persist;
mod pose;
pub use persist::persistence_schema;
mod publication;
mod surfaces;
mod relations;
mod rows;
mod support;
mod verify;
mod world;

#[cfg(test)]
mod oracle;
#[cfg(test)]
mod tests;

pub use codegen::{
    Archives, Artifact, BuildError, Optimization, Report, Runner, Runtime, Target, Unit, WebRuntime,
    publish_explained_unit, publish_unit,
};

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

/// Compile an executable unit with the default optimization and limits.
pub fn compile(source: &Source<'_>) -> Result<Unit, CompileError> {
    compile_for(
        source,
        None,
        None,
        Artifact::Executable,
        Optimization::default(),
    )
}

pub fn compile_for(
    source: &Source<'_>,
    catch_up: Option<std::num::NonZeroU32>,
    waves: Option<std::num::NonZeroU32>,
    artifact: Artifact,
    optimization: Optimization,
) -> Result<Unit, CompileError> {
    compile_with_diagnostics(
        source,
        Target::Linux,
        catch_up,
        waves,
        artifact,
        optimization,
        Diagnostics::None,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Diagnostics {
    None,
    Profile,
    Explain,
}

pub fn compile_with_diagnostics(
    source: &Source<'_>,
    target: Target,
    catch_up: Option<std::num::NonZeroU32>,
    waves: Option<std::num::NonZeroU32>,
    artifact: Artifact,
    optimization: Optimization,
    diagnostics: Diagnostics,
) -> Result<Unit, CompileError> {
    let mut warnings = Vec::new();
    let unit = with_program(source, catch_up, waves, |verified, limit| {
        warnings = verified.module().warnings.to_vec();
        if target == Target::Web {
            check_web(verified.module(), artifact)?;
        }
        codegen::emit(source, verified, target, limit, artifact, optimization, diagnostics)
            .map_err(CompileError::Defect)
    })?;
    Ok(unit.with_warnings(warnings))
}

/// Reject the services that have no web runtime.
fn check_web(module: &low::Module<'_>, artifact: Artifact) -> Result<(), CompileError> {
    let missing = [
        (module.engine_graphics, "windows, input and rendering"),
        (module.uses_audio(), "audio"),
        (!module.persist.api.is_empty(), "persistent storage"),
        (matches!(artifact, Artifact::Object), "--emit=obj"),
    ];
    match missing.iter().find(|(used, _)| *used) {
        Some((_, service)) => Err(CompileError::Unsupported(vec![Diagnostic::new(
            "N029",
            crate::source::Span { file: crate::source::FileId(0), start: 0, end: 0 },
            format!("the web target does not support {service} yet"),
        )])),
        None => Ok(()),
    }
}

fn with_program<T>(
    source: &Source<'_>,
    max_catch_up: Option<std::num::NonZeroU32>,
    max_transition_waves: Option<std::num::NonZeroU32>,
    emit: impl FnOnce(verify::Verified<'_>, u32) -> Result<T, CompileError>,
) -> Result<T, CompileError> {
    let mut expanded = Vec::new();
    let (mut hir, scene) = loop {
        let mut hir =
            crate::lower_selected(source, &mut expanded).map_err(CompileError::Frontend)?;
        match instances::freeze_selected(&mut hir) {
            Ok(scene) => break (hir, scene),
            Err(mut ranges) => expanded.append(&mut ranges),
        }
    };
    if let Some(limit) = max_transition_waves {
        hir.analysis.defaults.max_transition_waves = limit.get();
    }
    let catch_up = max_catch_up.map_or(hir.analysis.defaults.max_catch_up, |limit| limit.get());
    with_verified(&hir, scene, |verified| emit(verified, catch_up))
}

fn with_verified<T>(
    hir: &Hir,
    scene: instances::Scene,
    emit: impl FnOnce(verify::Verified<'_>) -> Result<T, CompileError>,
) -> Result<T, CompileError> {
    let mut ecs = ecs::Module::new(hir).map_err(CompileError::Unsupported)?;
    let instances::Scene { cells, batches } = scene;
    ecs.batches = batches;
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
            if let Some(used) = low.engine_meshes.get_mut(leaf.mesh) {
                *used = true;
            }
            low.engine_effects |= u16::from(leaf.bloom.intensity > 0.) * crate::ir::Engine::BLOOM;
        }
        for light in cells.iter().flat_map(|cells| &cells.lights) {
            low.engine_effects |= crate::ir::Engine::LOCAL_LIGHTS
                | (u16::from(light.shadows) * crate::ir::Engine::SHADOWS);
        }
        low.engine_cells = instances::RenderPlan::new(cells);
        low.surfaces = surfaces::Plan::new(hir, &low.layouts, low.engine_effects);
    }
    let verified = verify::verify(&ecs, &low).map_err(CompileError::Defect)?;
    emit(verified)
}
