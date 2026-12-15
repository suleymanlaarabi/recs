use crate::ir::{Constant, LocalId, Type};
use crate::native::low::{Address, BlockId, Exit, Guard, Module, Op, Scalar, Storage};
use crate::source::Span;
use crate::syntax::ast::Binary;

#[derive(Debug, PartialEq)]
pub(in crate::native) struct Cardinality {
    pub accumulator: LocalId,
    pub overflow: Span,
    pub body: Vec<BlockId>,
}

/// Checked increments of an independent integer can use the sum of the table
/// counts. Every intermediate result lies between the initial and final value.
pub(super) fn plan(
    module: &Module<'_>,
    incoming: &[u8],
    next: BlockId,
    mut row: BlockId,
) -> Option<Cardinality> {
    let update = &module.blocks[row.0];
    let [read, one, add, store] = &module.steps[update.code.clone()] else {
        return None;
    };
    let Op::Read {
        out: old,
        place,
        old: true,
    } = read.op
    else {
        return None;
    };
    let Op::Literal(one, Constant::Int(1)) = one.op else {
        return None;
    };
    let Op::Compute {
        out,
        scalar: Scalar::Binary(Binary::Add, left, right),
        guard: Guard::Overflow,
        ..
    } = add.op
    else {
        return None;
    };
    let Op::Store(target, value) = store.op else {
        return None;
    };
    let Address::Local(accumulator) = module.places[place.0].address else {
        return None;
    };
    if target != place
        || value != out
        || left != old
        || right != one
        || module.storage[accumulator.index()] != Storage::Value
        || !matches!(module.ty(out), Type::Int { .. })
    {
        return None;
    }

    // The verified loop must enter the update only from its iterator. Scope
    // exits may follow the store, provided they have no runtime cleanup.
    let mut body = Vec::new();
    loop {
        if incoming[row.0] != 1 {
            return None;
        }
        let block = &module.blocks[row.0];
        if !body.is_empty()
            && !module.steps[block.code.clone()].iter().all(|step| {
                matches!(step.op, Op::EndLocal(local) if
                    local != accumulator && (module.storage[local.index()] != Storage::Value
                        || !module.layouts.get(module.local_types[local.index()]).owned))
            })
        {
            return None;
        }
        body.push(row);
        let Exit::Jump(target) = block.exit else {
            return None;
        };
        if target == next {
            break;
        }
        row = target;
    }
    if incoming[next.0] != 2 {
        return None;
    }
    Some(Cardinality {
        accumulator,
        overflow: add.span,
        body,
    })
}
