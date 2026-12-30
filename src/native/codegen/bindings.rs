//! Names of the symbols that hold columns and entities, and runs of meshes.
use crate::syntax::ast::DeclId;
pub(super) fn column(table: usize, component: DeclId) -> String {
    format!("w{table}_c{}", component.index())
}

pub(super) fn entity_array(table: usize) -> String {
    format!("w{table}_entities")
}

pub(super) fn scan_column(scan: usize, component: DeclId) -> String {
    format!("q{scan}_c{}", component.index())
}
pub(super) type MeshRuns = std::collections::BTreeMap<usize, Vec<Run>>;

pub(super) struct Run {
    pub table: usize,
    pub first: usize,
    pub count: usize,
    pub mesh: usize,
    pub casts: bool,
}
