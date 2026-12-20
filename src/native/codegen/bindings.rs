use crate::ir::FieldId;
use crate::native::{low::BlockId, world::SmallScan};
use crate::syntax::ast::DeclId;
pub(super) fn column(table: usize, component: DeclId) -> String {
    format!("w{table}_c{}", component.index())
}

pub(super) fn entity_array(table: usize) -> String {
    format!("w{table}_entities")
}

pub(super) fn field_column(table: usize, field: FieldId) -> String {
    format!("w{table}_field_{}", field.index())
}

pub(super) fn scan_column(scan: usize, component: DeclId) -> String {
    format!("q{scan}_c{}", component.index())
}
pub(super) fn scan_field(scan: usize, field: FieldId) -> String {
    format!("q{scan}_field_{}", field.index())
}

#[derive(Clone, Copy)]
pub(super) struct ScanClone<'a> {
    pub scan: usize,
    pub table: usize,
    part: usize,
    plan: &'a SmallScan,
}

impl<'a> ScanClone<'a> {
    pub fn new(scan: usize, table: usize, part: usize, plan: &'a SmallScan) -> Self {
        Self {
            scan,
            table,
            part,
            plan,
        }
    }

    pub fn label(self, block: BlockId) -> String {
        let scan = self.scan;
        let part = self.part;
        if block == self.plan.next {
            format!("q{scan}_{part}_next")
        } else if self
            .plan
            .blocks
            .binary_search_by_key(&block.0, |id| id.0)
            .is_ok()
        {
            format!("q{scan}_{part}_b{}", block.0)
        } else {
            format!("b{}", block.0)
        }
    }
}

pub(super) type MeshRuns = std::collections::BTreeMap<usize, Vec<Run>>;

pub(super) struct Run {
    pub table: usize,
    pub first: usize,
    pub count: usize,
    pub mesh: usize,
    pub casts: bool,
}
