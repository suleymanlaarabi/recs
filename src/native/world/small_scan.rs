use super::{Availability, usage::ScanUse};
use crate::native::low::{BlockId, Exit, Module, Op};

#[derive(Debug, PartialEq)]
pub(in crate::native) struct SmallScan {
    pub next: BlockId,
    pub blocks: Box<[BlockId]>,
}

/// Small mixed scans benefit from giving GCC a complete fixed-size loop for
/// each table. Large scans share their body and let GCC unswitch it.
pub(super) fn plan(
    module: &Module<'_>,
    id: usize,
    plan: &ScanUse,
    next: BlockId,
    row: BlockId,
    end: BlockId,
) -> Option<SmallScan> {
    let scan = &module.scans[id];
    if scan.tables.len() != 2
        || scan
            .tables
            .iter()
            .any(|&table| module.world.tables[table].entities.len() > 16)
        || !plan
            .columns
            .iter()
            .any(|column| column.availability == Availability::Mixed)
    {
        return None;
    }

    let mut pending = vec![row];
    let mut blocks = Vec::new();
    let mut instructions = Vec::new();
    let mut steps = 0;
    while let Some(block) = pending.pop() {
        if block == next || block == end || blocks.contains(&block) {
            continue;
        }
        blocks.push(block);
        if blocks.len() > 24 {
            return None;
        }
        let block = &module.blocks[block.0];
        instructions.push(block.code.clone());
        while let Some(range) = instructions.pop() {
            steps += range.len();
            if steps > 64 {
                return None;
            }
            for index in range {
                if let Op::ShortCircuit { ref right, .. } = module.steps[index].op {
                    instructions.push(right.clone());
                }
            }
        }
        if matches!(
            block.exit,
            Exit::ScanStart { .. } | Exit::ScanNext { .. } | Exit::EmptyScan { .. }
        ) {
            return None;
        }
        pending.extend(block.exit.targets().into_iter().flatten());
    }
    blocks.sort_unstable_by_key(|id| id.0);
    Some(SmallScan {
        next,
        blocks: blocks.into_boxed_slice(),
    })
}
