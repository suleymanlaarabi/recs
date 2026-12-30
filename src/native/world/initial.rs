//! Initial values of the world, by table and column.
use super::{Column, ColumnUse, WorldUse};
use crate::ir::{Constant, ConstantId, Hir, Type};
use crate::native::layout::Layouts;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::native) enum Initial {
    #[default]
    Image,
    Zero,
    Repeat,
    /// Large rows that take few distinct values. The image holds each value
    /// once and startup copies them.
    Palette,
}

// Below this size, letting the loader map the image had lower first-touch
// latency. The repeat kernel is useful once the column is large enough.
const REPEAT_BYTES: u64 = 1 << 20;
const PALETTE_VALUES: usize = 16;

pub(super) fn plan(hir: &Hir, layouts: &Layouts, column: &Column, usage: ColumnUse) -> Initial {
    let layout = layouts.get(Type::Record(column.component));
    if layout.owned {
        let large = layout.size * (column.values.len() as u64) >= REPEAT_BYTES;
        return if large && few_values(hir, &column.values) {
            Initial::Palette
        } else {
            Initial::Image
        };
    }
    let Some(&first) = column.values.first() else {
        return Initial::Image;
    };
    let zero = is_zero(hir, first);
    if !zero
        && (usage != ColumnUse::Scan || layout.size * (column.values.len() as u64) < REPEAT_BYTES)
    {
        return Initial::Image;
    }
    if !column
        .values
        .iter()
        .all(|&row| row == first || hir.same_derived_value(first, row))
    {
        return Initial::Image;
    }
    if zero { Initial::Zero } else { Initial::Repeat }
}

fn few_values(hir: &Hir, rows: &[ConstantId]) -> bool {
    let mut values: Vec<ConstantId> = Vec::new();
    for &row in rows {
        if values.contains(&row) || values.iter().any(|&v| hir.same_derived_value(v, row)) {
            continue;
        }
        if values.len() == PALETTE_VALUES {
            return false;
        }
        values.push(row);
    }
    // Startup copies must replace most of the image.
    values.len() * 8 <= rows.len()
}

fn is_zero(hir: &Hir, initial: ConstantId) -> bool {
    let mut current = Some(initial);
    let mut pending = Vec::new();
    while let Some(id) = current {
        match &hir.constants[id.index()] {
            Constant::Unit | Constant::Bool(false) | Constant::Int(0) | Constant::Duration(0) => {}
            Constant::F32(value) if value.to_bits() == 0 => {}
            Constant::F64(value) if value.to_bits() == 0 => {}
            Constant::Record { fields, .. } => pending.push(fields.clone()),
            _ => return false,
        }
        current = loop {
            let Some(fields) = pending.last_mut() else {
                break None;
            };
            if let Some(field) = fields.next() {
                break Some(hir.constant_fields[field as usize]);
            }
            pending.pop();
        };
    }
    true
}

impl WorldUse {
    pub(in crate::native) fn initialization(
        &self,
        hir: &Hir,
        module: &crate::native::low::Module<'_>,
    ) -> Vec<Vec<Initial>> {
        module
            .world
            .tables
            .iter()
            .zip(&self.columns)
            .map(|(table, used)| {
                table
                    .columns
                    .iter()
                    .zip(used)
                    .map(|(column, &used)| {
                        if used != ColumnUse::Unused {
                            plan(hir, &module.layouts, column, used)
                        } else {
                            Initial::Image
                        }
                    })
                    .collect()
            })
            .collect()
    }
}
