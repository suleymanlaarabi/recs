//! Evaluate the initial values that change between instances of a scene loop.
//! The template is already evaluated. Only its dependent values run again.
mod expressions;

use super::*;

const MAX_EXHAUSTIVE_WORK: usize = 1_000_000;

const UNCHANGED: u32 = u32::MAX;
const UNKNOWN: u32 = u32::MAX - 1;

struct Dependents {
    /// The evaluation index of each value, or one of the markers above.
    slots: Vec<u32>,
    /// Dependencies precede their users.
    order: Vec<ValueId>,
    unsupported: bool,
}

impl Dependents {
    fn visit(
        &mut self,
        checker: &Checker<'_, '_>,
        evaluator: &eval::Evaluator,
        id: ValueId,
    ) -> bool {
        match self.slots[id.index()] {
            UNKNOWN => {}
            slot => return slot != UNCHANGED,
        }
        let mut varies = false;
        let mut index = 0;
        while let Some(child) = eval::dependency(checker, id, index, |left| evaluator.cached(left))
        {
            varies |= self.visit(checker, evaluator, child);
            index += 1;
        }
        self.slots[id.index()] = UNCHANGED;
        if varies {
            // A short circuit can select other operands in another instance.
            // A user function needs call frames.
            self.unsupported |= match checker.get(id).operation {
                Operation::ShortCircuit { .. } => true,
                Operation::Call(function, _) => checker
                    .hir
                    .engine
                    .as_ref()
                    .and_then(|engine| engine.math(function))
                    .is_none(),
                _ => false,
            };
            self.slots[id.index()] = self.order.len() as u32;
            self.order.push(id);
        }
        varies
    }
}

impl Checker<'_, '_> {
    /// Each entry names an initial entry of a template and its source value.
    /// Request a full expansion when a value needs the general evaluator or
    /// fails, so diagnostics still describe the failing instance.
    pub(super) fn evaluate_instances(
        &mut self,
        entries: &[(u32, ValueId)],
        evaluator: &eval::Evaluator,
    ) {
        if self.ast.instances.is_empty() || !self.diagnostics.is_empty() {
            return;
        }
        let iterations = std::mem::take(&mut self.iterations);
        let mut dependents = Dependents {
            slots: vec![UNKNOWN; self.hir.values.len()],
            order: Vec::new(),
            unsupported: false,
        };
        for &(value, ..) in &iterations {
            dependents.slots[value.index()] = dependents.order.len() as u32;
            dependents.order.push(value);
        }
        let ast = self.ast;
        let mut budget = MAX_EXHAUSTIVE_WORK;
        for set in &ast.instances {
            dependents.unsupported = false;
            let declarations = set.declarations.start as u32..set.declarations.end as u32;
            let first = dependents.order.len();
            let mut varying = Vec::new();
            for &(entry, value) in entries {
                let owner = set.declarations.clone().any(|index| {
                    self.hir.declarations[index]
                        .initial_entries
                        .contains(&entry)
                });
                if owner && dependents.visit(self, evaluator, value) {
                    varying.push((entry, value));
                }
            }
            if dependents.unsupported
                || varying
                    .iter()
                    .any(|&(entry, _)| self.validated_resource(entry))
                || !self.evaluate_set(
                    set,
                    &iterations,
                    &dependents,
                    first,
                    evaluator,
                    &varying,
                    &mut budget,
                )
            {
                self.hir.needs_expansion = true;
                self.hir.expansion_ranges.push(set.span);
                continue;
            }
            debug_assert_eq!(
                self.hir.instances.last().unwrap().declarations,
                declarations
            );
        }
    }

    // Initial engine values have diagnostics that depend on their data.
    fn validated_resource(&self, entry: u32) -> bool {
        let StaticKey::Component(id) = self.hir.initial_entries[entry as usize].key else {
            return true;
        };
        self.hir.engine.as_ref().is_some_and(|engine| {
            [engine.window, engine.camera, engine.view, engine.light].contains(&Some(id))
        })
    }

    fn evaluate_set(
        &mut self,
        set: &crate::syntax::ast::InstanceSet,
        iterations: &[(ValueId, u16, bool)],
        dependents: &Dependents,
        first: usize,
        evaluator: &eval::Evaluator,
        varying: &[(u32, ValueId)],
        budget: &mut usize,
    ) -> bool {
        let count = set.count();
        let slots = set.first_slot..set.first_slot + set.ranges.len() as u16;
        let literals: Vec<_> = iterations
            .iter()
            .enumerate()
            .filter(|(_, (_, slot, _))| slots.contains(slot))
            .map(|(index, &(value, slot, negative))| {
                (index, value, usize::from(slot - set.first_slot), negative)
            })
            .collect();
        let mut expressions = expressions::Expressions {
            set,
            literals: &literals,
            dependents,
            evaluator,
            remaining: 4096,
        };
        let compact: Option<Vec<_>> = varying
            .iter()
            .map(|&(entry, value)| {
                let mut fields = Vec::new();
                expressions.flatten(self, value, 48, &mut fields)?;
                Some(Varying {
                    entry,
                    columns: Vec::new(),
                    expressions: fields,
                })
            })
            .collect();
        if let Some(varying) = compact {
            self.hir.instances.push(ir::InstanceSet {
                span: set.span,
                declarations: set.declarations.start as u32..set.declarations.end as u32,
                count: count as u32,
                ranges: set.ranges.clone(),
                varying,
            });
            return true;
        }

        let cost = literals.len() + dependents.order.len() - first + varying.len();
        let Some(remaining) = count
            .checked_mul(cost)
            .and_then(|work| budget.checked_sub(work))
        else {
            return false;
        };
        *budget = remaining;
        let mut columns: Vec<_> = varying
            .iter()
            .map(|&(entry, _)| Varying {
                entry,
                columns: Vec::new(),
                expressions: Vec::new(),
            })
            .collect();
        let marks = (self.hir.constants.len(), self.hir.constant_fields.len());
        let mut results = vec![None; dependents.order.len()];
        let mut numbers: Vec<_> = set.ranges.iter().map(|&(start, _)| start).collect();
        let mut leaves = Vec::new();
        let mut valid = true;
        let steps = if varying.is_empty() { 0 } else { count };
        for _ in 0..steps {
            for &(index, value, axis, negative) in &literals {
                let number = Number::Generated(numbers[axis]);
                let ty = self.get(value).ty;
                let Some(literal) = numeric::literal("", number, ty, negative) else {
                    return false;
                };
                results[index] = Some(ConstantId(self.hir.constants.len() as u32));
                self.hir.constants.push(literal);
            }
            for index in first..dependents.order.len() {
                results[index] = eval::compute(
                    self,
                    dependents.order[index],
                    |_, child| match dependents.slots[child.index()] {
                        UNCHANGED | UNKNOWN => evaluator.cached(child),
                        slot => results[slot as usize],
                    },
                    |_, _| valid = false,
                );
                if !valid || results[index].is_none() {
                    return false;
                }
            }
            for (output, &(_, value)) in columns.iter_mut().zip(varying) {
                leaves.clear();
                let result = results[dependents.slots[value.index()] as usize];
                if !result.is_some_and(|id| self.scalars(id, &mut leaves)) {
                    return false;
                }
                output
                    .columns
                    .resize_with(leaves.len(), || Vec::with_capacity(count));
                for (column, &bits) in output.columns.iter_mut().zip(&leaves) {
                    column.push(bits);
                }
            }
            // Results live in the columns. Reuse the constant tables.
            self.hir.constants.truncate(marks.0);
            self.hir.constant_fields.truncate(marks.1);
            for (number, &(start, end)) in numbers.iter_mut().zip(&set.ranges).rev() {
                *number += 1;
                if *number < end {
                    break;
                }
                *number = start;
            }
        }
        self.hir.instances.push(ir::InstanceSet {
            span: set.span,
            declarations: set.declarations.start as u32..set.declarations.end as u32,
            count: count as u32,
            ranges: set.ranges.clone(),
            varying: columns,
        });
        true
    }

    fn scalars(&self, id: ConstantId, output: &mut Vec<u64>) -> bool {
        output.push(match &self.hir.constants[id.index()] {
            Constant::Bool(value) => u64::from(*value),
            Constant::Int(value) => *value as u64,
            Constant::F32(value) => u64::from(value.to_bits()),
            Constant::F64(value) => value.to_bits(),
            Constant::Duration(value) => *value,
            Constant::Record { fields, .. } => {
                return fields
                    .clone()
                    .all(|field| self.scalars(self.hir.constant_fields[field as usize], output));
            }
            _ => return false,
        });
        true
    }
}
