use super::{Availability, usage::ScanUse};
use crate::native::low::{BlockId, Exit, Module, Op};

#[derive(Debug, PartialEq)]
pub(in crate::native) struct SmallScan {
    pub next: BlockId,
    pub blocks: Box<[BlockId]>,
}

/// Clone bounded mixed scans when table-specific facts remove optional work.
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
        || !plan
            .columns
            .iter()
            .any(|column| column.availability == Availability::Mixed)
    {
        return None;
    }

    // Bound replication by the number of rows which benefit. Two large,
    // similar populations can share the body and let GCC unswitch it.
    let sizes = [scan.tables[0], scan.tables[1]].map(|t| module.world.tables[t].entities.len());
    let skewed = sizes[0].max(sizes[1]) >= 8 * sizes[0].min(sizes[1]);
    let budget = if skewed {
        (sizes[0] + sizes[1]).clamp(64, 768)
    } else {
        64
    };
    let mut pending = vec![row];
    let mut blocks = Vec::new();
    let mut instructions = Vec::new();
    let mut steps = 0;
    while let Some(block) = pending.pop() {
        if block == next || block == end || blocks.contains(&block) {
            continue;
        }
        blocks.push(block);
        if blocks.len() > budget / 2 {
            return None;
        }
        let block = &module.blocks[block.0];
        instructions.push(block.code.clone());
        while let Some(range) = instructions.pop() {
            steps += range.len();
            if steps > budget {
                return None;
            }
            for index in range {
                if let Op::ShortCircuit {
                    ref right,
                    ref otherwise,
                    ..
                } = module.steps[index].op
                {
                    instructions.push(right.clone());
                    instructions.extend(otherwise.iter().map(|(range, _)| range.clone()));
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
