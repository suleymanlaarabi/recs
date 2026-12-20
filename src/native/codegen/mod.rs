mod archetype_queries;
mod archetypes;
mod c;
mod cache;
mod cadences;
mod changes;
mod commands;
mod data;
mod dynamic_world;
mod engine;
mod engine_cells;
mod engine_meshes;
mod engine_tree;
mod events;
mod feedback;
mod fusion;
mod gcc;
mod shards;
mod host;
mod loans;
mod migration;
mod pair_commands;
mod pair_queries;
mod projections;
mod publication;
mod query;
mod ready;
mod relations;
mod row_reactions;
mod runner;
mod scalar;
mod state;
mod tween;
mod world;

mod target;

use super::verify::Verified;
use crate::source::Source;

pub(super) fn emit(
    source: &Source<'_>,
    module: Verified<'_>,
    max_catch_up: u32,
    artifact: Artifact,
) -> Unit {
    c::emit(
        source,
        module,
        &target::LINUX_X86_64,
        max_catch_up,
        artifact,
    )
}
pub use c::Unit;
pub use gcc::{Artifact, BuildError, Optimization, publish, publish_program, publish_unit};

pub use runner::{RunError, Runner};
