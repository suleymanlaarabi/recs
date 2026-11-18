mod c;
mod gcc;
mod loans;
mod query;
mod scalar;
mod world;

mod target;

use super::verify::Verified;
use crate::source::Source;

pub(super) fn emit(source: &Source<'_>, module: Verified<'_>) -> String {
    c::emit(source, module, &target::LINUX_X86_64)
}
pub use gcc::{Artifact, BuildError, Optimization, publish};
