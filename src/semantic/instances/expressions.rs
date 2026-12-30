//! Constant expressions of scene instances.
use super::*;

pub(super) struct Expressions<'a> {
    pub set: &'a crate::syntax::ast::InstanceSet,
    pub literals: &'a [(usize, ValueId, usize, bool)],
    pub dependents: &'a Dependents,
    pub evaluator: &'a eval::Evaluator,
    pub remaining: usize,
}

impl Expressions<'_> {
    pub fn flatten(
        &mut self,
        checker: &Checker<'_, '_>,
        id: ValueId,
        depth: u8,
        output: &mut Vec<SceneFloat>,
    ) -> Option<()> {
        self.remaining = self.remaining.checked_sub(1)?;
        if depth == 0 {
            return None;
        }
        let value = checker.get(id);
        if self.dependents.slots[id.index()] == UNCHANGED {
            return Self::constant(checker, self.evaluator.cached(id)?, depth, output);
        }
        if let Operation::Global(decl) = value.operation {
            let input = checker.hir.declarations[decl.index()].value?;
            return self.flatten(checker, input, depth - 1, output);
        }
        if let Operation::Record(ref fields) = value.operation {
            let Type::Record(owner) = value.ty else {
                return None;
            };
            let declared = checker.hir.declarations[owner.index()].fields.clone();
            let fields = &checker.hir.record_fields[fields.start as usize..fields.end as usize];
            for index in declared {
                let &(_, field) = fields.iter().find(|(field, _)| field.0 == index)?;
                self.flatten(checker, field, depth - 1, output)?;
            }
        } else {
            output.push(self.scalar(checker, id, depth - 1)?);
        }
        Some(())
    }

    fn constant(
        checker: &Checker<'_, '_>,
        id: ConstantId,
        depth: u8,
        output: &mut Vec<SceneFloat>,
    ) -> Option<()> {
        match &checker.hir.constants[id.index()] {
            Constant::F32(value) if value.is_finite() => {
                output.push(SceneFloat::constant(*value));
            }
            Constant::Record { fields, .. } if depth != 0 => {
                for field in fields.clone() {
                    Self::constant(
                        checker,
                        checker.hir.constant_fields[field as usize],
                        depth - 1,
                        output,
                    )?;
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn index(&self, checker: &Checker<'_, '_>, id: ValueId) -> Option<SceneFloat> {
        let &(_, _, axis, negative) = self.literals.iter().find(|(_, value, ..)| *value == id)?;
        let (start, end) = self.set.ranges[axis];
        // Check conversion at both ends, including the input type of a cast.
        for value in [start, end - 1] {
            numeric::literal("", Number::Generated(value), checker.get(id).ty, negative)?;
        }
        let bounds = if negative {
            [(-i64::from(end - 1)) as f32, (-i64::from(start)) as f32]
        } else {
            [start as f32, (end - 1) as f32]
        };
        Some(SceneFloat {
            bounds,
            expression: SceneExpr::Index(axis, negative),
        })
    }

    fn negate(input: SceneFloat) -> SceneFloat {
        let [lo, hi] = input.bounds;
        SceneFloat {
            bounds: [-hi, -lo],
            expression: SceneExpr::Negate(Box::new(input)),
        }
    }

    fn scalar(&mut self, checker: &Checker<'_, '_>, id: ValueId, depth: u8) -> Option<SceneFloat> {
        self.remaining = self.remaining.checked_sub(1)?;
        if depth == 0 || checker.get(id).ty != (Type::Float { bits: 32 }) {
            return None;
        }
        if self.dependents.slots[id.index()] == UNCHANGED {
            let Constant::F32(value) = checker.hir.constants[self.evaluator.cached(id)?.index()]
            else {
                return None;
            };
            return value.is_finite().then(|| SceneFloat::constant(value));
        }
        match checker.get(id).operation {
            Operation::Literal(_) => self.index(checker, id),
            Operation::Global(decl) => self.scalar(
                checker,
                checker.hir.declarations[decl.index()].value?,
                depth - 1,
            ),
            Operation::Cast(input) if matches!(checker.get(input).ty, Type::Int { .. }) => {
                self.index(checker, input)
            }
            Operation::Unary(Unary::Negate, input) => {
                Some(Self::negate(self.scalar(checker, input, depth - 1)?))
            }
            Operation::Binary(op, lhs, rhs) => {
                let left = self.scalar(checker, lhs, depth - 1)?;
                let right = self.scalar(checker, rhs, depth - 1)?;
                if op == Binary::Divide && right.bounds[0] <= 0. && right.bounds[1] >= 0. {
                    return None;
                }
                // These operations have extrema at the corners of intervals
                // without a division pole. Use the same f32 rounding as evaluation.
                let mut bounds = [f32::INFINITY, f32::NEG_INFINITY];
                for a in left.bounds {
                    for b in right.bounds {
                        let value = match op {
                            Binary::Add => a + b,
                            Binary::Subtract => a - b,
                            Binary::Multiply => a * b,
                            Binary::Divide => a / b,
                            _ => return None,
                        };
                        if !value.is_finite() {
                            return None;
                        }
                        bounds = [bounds[0].min(value), bounds[1].max(value)];
                    }
                }
                Some(SceneFloat {
                    bounds,
                    expression: SceneExpr::Binary(op, Box::new(left), Box::new(right)),
                })
            }
            _ => None,
        }
    }
}
