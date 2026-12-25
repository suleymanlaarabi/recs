mod bindings;
mod cache;
mod data;
mod features;

mod delivery;
mod llvm;
mod machine;
#[cfg(test)]
pub(super) use llvm::{
    Build, TestHooks, build_program, engine_probe, inspect_source, run_build, run_source,
};
mod runner;

mod stage;

use crate::source::{Source, Span};
use stage::Stage;

pub use delivery::{
    Artifact, BuildError, Optimization, Report, publish_explained_unit, publish_unit,
};
pub(super) use llvm::emit;
pub use llvm::{Runtime, Unit};

pub use runner::{RunError, Runner};

fn location_text(source: &Source<'_>, lines: &[usize], span: Span) -> String {
    let offset = span.start as usize;
    let line = lines.partition_point(|&start| start <= offset) - 1;
    let column = source.text()[lines[line]..offset].chars().count() + 1;
    let (name, number) = source.location(offset, line);
    format!("{name}:{number}:{column}")
}
