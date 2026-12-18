//! Recognize pure first-match searches over an immutable, ordered table.
//! Materialize dense integer keys only when the index is proportional to the rows.
use super::{Binding, WorldUse};
use crate::ir::{Constant, DeclarationKind, Flow, Hir, LocalId, Operation, Site, Type};
use crate::native::low::{Function, Module, Storage};
use crate::syntax::ast::{Assign, Binary, Filter};

#[derive(Debug, PartialEq)]
pub(in crate::native) struct Lookup {
    pub axes: Vec<(LocalId, i64, usize)>,
    pub slots: Vec<u32>,
    pub missing: u64,
}

pub(super) fn plan(hir: &Hir, m: &Module<'_>, used: &WorldUse, f: &Function) -> Option<Lookup> {
    if f.result != Type::Entity
        || f.scans.len() != 1
        || f.parameters.is_empty()
        || m.host.uses_subscriptions()
        || !m.projections.is_empty()
        || f.parameters.clone().any(|i| {
            m.storage[i as usize] != Storage::Value
                || !matches!(
                    m.local_types[i as usize],
                    Type::Int { bits: 32, .. } | Type::Enum(_)
                )
        })
    {
        return None;
    }
    let scan = &m.scans[f.scans.start];
    let &[table] = scan.tables.as_ref() else {
        return None;
    };
    let [(source, Binding::Source), (key, Binding::Column(component))] = *scan.bindings else {
        return None;
    };
    let query = &hir.queries[scan.query.index()];
    if query.terms.len() != 2
        || query
            .terms
            .clone()
            .any(|i| hir.terms[i as usize].filter != Filter::Required)
        || !scan.pairs.is_empty()
        || !scan.projections.is_empty()
        || !m.commands.fixed_membership(component)
        || m.loans
            .checks
            .keys()
            .any(|(site, _, _)| *site == Site::Flow(scan.next))
    {
        return None;
    }
    let table = &m.world.tables[table];
    let rows = table.entities.len();
    if rows < 8 {
        return None;
    }
    let flow = |id: crate::ir::FlowId| &hir.flows[id.index()].kind;
    let op = |id: crate::ir::ValueId| &hir.values[id.index()].operation;
    let mut entry = m.blocks[f.entry.0].origin;
    let mut counter = None;
    if let Flow::Bind(local, zero, next) = *flow(entry) {
        if !matches!(op(zero), Operation::Literal(Constant::Int(0)))
            || !matches!(
                hir.locals[local.index()].ty,
                Type::Int {
                    signed: false,
                    bits: 32
                }
            )
        {
            return None;
        }
        counter = Some(local);
        entry = next;
    }
    let Flow::QueryStart { next, .. } = *flow(entry) else {
        return None;
    };
    let Flow::QueryNext { row, end, .. } = *flow(next) else {
        return None;
    };
    let Flow::Branch {
        condition,
        yes,
        mut no,
    } = *flow(row)
    else {
        return None;
    };
    let Flow::Return(Some(hit), _) = *flow(yes) else {
        return None;
    };
    let Flow::Return(Some(miss), _) = *flow(end) else {
        return None;
    };
    let Operation::Global(default) = *op(miss) else {
        return None;
    };
    if !matches!(op(hit), Operation::Local(id) if *id == source)
        || !matches!(
            hir.declaration_info[default.index()].kind,
            DeclarationKind::Entity
        )
    {
        return None;
    }
    let missing = m.world.location(default).handle();
    if let Some(i) = counter {
        let Flow::Assign {
            target,
            op: Assign::Add,
            value,
            next,
        } = *flow(no)
        else {
            return None;
        };
        if !matches!(op(target), Operation::Local(id) if *id == i)
            || !matches!(op(value), Operation::Literal(Constant::Int(1)))
        {
            return None;
        }
        no = next;
    }
    let Flow::Jump(cleanup) = *flow(no) else {
        return None;
    };
    if !matches!(flow(cleanup), Flow::Leave { next: id, .. } if *id == next) {
        return None;
    }

    let slot = |i| m.world.location(table.entities[i]).index;
    let mut axes = Vec::new();
    let mut offsets = vec![0usize; rows];
    let mut size = 1usize;
    let mut pending = vec![condition];
    while let Some(test) = pending.pop() {
        if let Operation::ShortCircuit {
            left,
            right,
            evaluate_right_on: true,
            otherwise: None,
        } = *op(test)
        {
            if pending.len() >= 3 {
                return None;
            }
            pending.extend([right, left]);
            continue;
        }
        let Operation::Binary(Binary::Equal, lhs, rhs) = *op(test) else {
            return None;
        };
        let Operation::Local(arg) = *op(rhs) else {
            return None;
        };
        if !f.parameters.contains(&arg.0) {
            return None;
        }
        if let Some(i) = counter {
            if test != condition || !matches!(op(lhs), Operation::Local(id) if *id == i) {
                return None;
            }
            return Some(Lookup {
                axes: vec![(arg, 0, rows)],
                slots: (0..rows).map(slot).collect(),
                missing,
            });
        }
        let Operation::Field(base, field) = *op(lhs) else {
            return None;
        };
        if !used.read_only(component) || !matches!(op(base), Operation::Local(id) if *id == key) {
            return None;
        }
        let offset = field.0 - m.records[component.index()].start;
        let values = &table.column(component)?.values;
        let value = |i: usize| {
            let Constant::Record { ref fields, .. } = m.constants[values[i].index()] else {
                unreachable!()
            };
            let id = m.constant_fields[(fields.start + offset) as usize];
            let Constant::Int(v) = m.constants[id.index()] else {
                unreachable!()
            };
            v as i64
        };
        let (min, max) = (0..rows)
            .map(value)
            .fold((i64::MAX, i64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let width = (max - min + 1) as usize;
        size = size.checked_mul(width)?;
        if size > 2 * rows {
            return None;
        }
        axes.push((arg, min, width));
        for (i, index) in offsets.iter_mut().enumerate() {
            *index = *index * width + (value(i) - min) as usize;
        }
    }
    let mut slots = vec![m.world.location(default).index; size];
    for (row, index) in offsets.into_iter().enumerate().rev() {
        slots[index] = slot(row);
    }
    Some(Lookup {
        axes,
        slots,
        missing,
    })
}
