//! Bounded queries over reaching definitions. Unknown paths retain the check.
use super::*;

const RANGE_FUEL: u8 = 64;

#[derive(Clone, Copy)]
struct Bounds {
    low: i128,
    high: i128,
}

impl Bounds {
    fn exact(value: i128) -> Self {
        Self {
            low: value,
            high: value,
        }
    }

    fn ty(ty: Type) -> Option<Self> {
        let (low, high) = match ty {
            Type::Int { signed, bits } => integer_bounds(signed, bits),
            Type::Duration => (0, u64::MAX as i128),
            _ => return None,
        };
        Some(Self { low, high })
    }

    fn contains(self, other: Self) -> bool {
        self.low <= other.low && self.high >= other.high
    }

    fn union(self, other: Self) -> Self {
        Self {
            low: self.low.min(other.low),
            high: self.high.max(other.high),
        }
    }

    fn combine(self, op: Assign, right: Self) -> Option<Self> {
        let (a, b) = (self, right);
        let (low, high) = match op {
            Assign::Add => (a.low.checked_add(b.low)?, a.high.checked_add(b.high)?),
            Assign::Subtract => (a.low.checked_sub(b.high)?, a.high.checked_sub(b.low)?),
            Assign::Multiply => {
                let products = [
                    a.low.checked_mul(b.low)?,
                    a.low.checked_mul(b.high)?,
                    a.high.checked_mul(b.low)?,
                    a.high.checked_mul(b.high)?,
                ];
                (*products.iter().min()?, *products.iter().max()?)
            }
            Assign::Divide | Assign::Remainder => {
                // Both operations also trap at MIN / -1 in signed types.
                if b.low <= 0 && b.high >= 0 {
                    return None;
                }
                if op == Assign::Remainder {
                    let limit = b.low.abs().max(b.high.abs()) - 1;
                    let low = if a.low < 0 { -limit } else { 0 };
                    return Some(Self {
                        low: if b.low <= -1 && b.high >= -1 {
                            low.min(-a.low)
                        } else {
                            low
                        },
                        high: if b.low <= -1 && b.high >= -1 {
                            limit.max(-a.low)
                        } else {
                            limit
                        },
                    });
                }
                let quotients = [
                    a.low / b.low,
                    a.low / b.high,
                    a.high / b.low,
                    a.high / b.high,
                ];
                (*quotients.iter().min()?, *quotients.iter().max()?)
            }
            Assign::BitAnd | Assign::BitOr | Assign::BitXor | Assign::Shl | Assign::Shr => {
                return None;
            }
            Assign::Set => return Some(b),
        };
        Some(Self { low, high })
    }
}

impl Pass<'_> {
    pub(super) fn numeric_facts(&mut self, predecessors: &Edges) {
        self.checked_assignments
            .sort_unstable_by_key(|(flow, _)| flow.index());
        for i in 0..self.checked_assignments.len() {
            let (flow, check) = self.checked_assignments[i];
            let index = flow.index();
            let owner = self.flow_owner[index].unwrap().index();
            let Flow::Assign {
                target, op, value, ..
            } = self.hir.flows[index].kind
            else {
                unreachable!()
            };
            let events = self.trace_range(index);
            let no_call = self.events[events]
                .iter()
                .all(|event| !matches!(event, Event::Call(..)));
            let mut fuel = RANGE_FUEL;
            let proven = no_call
                && (self.same_value_subtraction(target, op, value)
                    || self.guarded_subtraction(flow, target, op, value, predecessors)
                    || self
                        .bounds(target, flow, predecessors, &mut fuel)
                        .zip(self.bounds(value, flow, predecessors, &mut fuel))
                        .and_then(|(lhs, rhs)| lhs.combine(op, rhs))
                        .zip(Bounds::ty(self.hir.values[target.index()].ty))
                        .is_some_and(|(result, ty)| ty.contains(result)));
            if proven {
                self.out.proven_arithmetic.push(flow);
            } else {
                let conditional = self.conditional;
                self.conditional = self.flow_conditional[index];
                self.direct(owner, EffectKind::Check(check), Site::Flow(flow));
                self.conditional = conditional;
            }
        }
    }

    fn same_value_subtraction(&mut self, target: ValueId, op: Assign, rhs: ValueId) -> bool {
        if op != Assign::Subtract {
            return false;
        }
        let Some(path) = self.path(target) else {
            return false;
        };
        if self.path(rhs) == Some(path) {
            return true;
        }
        if !matches!(
            self.hir.values[target.index()].ty,
            Type::Int { signed: false, .. } | Type::Duration
        ) {
            return false;
        }
        let Operation::Builtin(Builtin::Min, ref args) = self.hir.values[rhs.index()].operation
        else {
            return false;
        };
        slice(&self.hir.operands, args.clone())
            .iter()
            .any(|&value| self.path(value) == Some(path))
    }

    fn guarded_subtraction(
        &mut self,
        mut at: FlowId,
        target: ValueId,
        op: Assign,
        rhs: ValueId,
        predecessors: &Edges,
    ) -> bool {
        if op != Assign::Subtract
            || !matches!(
                self.hir.values[target.index()].ty,
                Type::Int { signed: false, .. } | Type::Duration
            )
        {
            return false;
        }
        let (Some(target), Some(rhs)) = (self.path(target), self.path(rhs)) else {
            return false;
        };
        for _ in 0..32 {
            let &[before] = predecessors.at(at.index()) else {
                return false;
            };
            let node = &self.hir.flows[before].kind;
            if matches!(
                node,
                Flow::Assign { .. } | Flow::Present { .. } | Flow::QueryNext { .. }
            ) || self.events[self.trace_range(before)]
                .iter()
                .any(|event| matches!(event, Event::Call(..)))
            {
                return false;
            }
            if let Flow::Branch { condition, yes, no } = *node
                && yes != no
                && let Operation::Binary(operator, left, right) =
                    self.hir.values[condition.index()].operation
            {
                let larger_on_yes = match operator {
                    Binary::Greater | Binary::GreaterEqual if at == yes => Some((left, right)),
                    Binary::Less | Binary::LessEqual if at == yes => Some((right, left)),
                    Binary::Less | Binary::LessEqual if at == no => Some((left, right)),
                    Binary::Greater | Binary::GreaterEqual if at == no => Some((right, left)),
                    _ => None,
                };
                if let Some((larger, smaller)) = larger_on_yes
                    && self.path(larger) == Some(target)
                    && self.path(smaller) == Some(rhs)
                {
                    return true;
                }
            }
            at = FlowId(before as u32);
        }
        false
    }

    fn bounds(
        &self,
        id: ValueId,
        at: FlowId,
        predecessors: &Edges,
        fuel: &mut u8,
    ) -> Option<Bounds> {
        let value = &self.hir.values[id.index()];
        let default = Bounds::ty(value.ty)?;
        if *fuel == 0 {
            return Some(default);
        }
        *fuel -= 1;
        let refined = match value.operation {
            Operation::Literal(Constant::Int(value)) => Some(Bounds::exact(value)),
            Operation::Literal(Constant::Duration(value)) => Some(Bounds::exact(value.into())),
            Operation::Global(decl)
                if matches!(self.kind(decl), DeclarationKind::Global { mutable: false }) =>
            {
                self.hir.declarations[decl.index()]
                    .initial_value
                    .and_then(|id| match self.hir.constants[id.index()] {
                        Constant::Int(value) => Some(Bounds::exact(value)),
                        Constant::Duration(value) => Some(Bounds::exact(value.into())),
                        _ => None,
                    })
            }
            Operation::Local(local)
                if matches!(
                    self.hir.locals[local.index()].origin,
                    Origin::Owned | Origin::Parameter(PassMode::Value)
                ) =>
            {
                self.reaching_bounds(local, at, predecessors, fuel)
            }
            Operation::Builtin(op @ (Builtin::Min | Builtin::Max), ref range) => {
                let [a, b] = *slice(&self.hir.operands, range.clone()) else {
                    return Some(default);
                };
                let (a, b) = (
                    self.bounds(a, at, predecessors, fuel)?,
                    self.bounds(b, at, predecessors, fuel)?,
                );
                let compare = if matches!(op, Builtin::Min) {
                    i128::min
                } else {
                    i128::max
                };
                Some(Bounds {
                    low: compare(a.low, b.low),
                    high: compare(a.high, b.high),
                })
            }
            Operation::Binary(op, a, b) => {
                let op = match op {
                    Binary::Add => Assign::Add,
                    Binary::Subtract => Assign::Subtract,
                    Binary::Multiply => Assign::Multiply,
                    Binary::Divide => Assign::Divide,
                    Binary::Remainder => Assign::Remainder,
                    _ => return Some(default),
                };
                self.bounds(a, at, predecessors, fuel)?
                    .combine(op, self.bounds(b, at, predecessors, fuel)?)
            }
            Operation::Cast(input) => self.bounds(input, at, predecessors, fuel),
            _ => None,
        };
        Some(
            refined
                .filter(|&bounds| default.contains(bounds))
                .unwrap_or(default),
        )
    }

    fn reaching_bounds(
        &self,
        local: LocalId,
        at: FlowId,
        predecessors: &Edges,
        fuel: &mut u8,
    ) -> Option<Bounds> {
        let mut result: Option<Bounds> = None;
        // Each predecessor consumes fuel before it can enter the worklist.
        let mut seen = [0; RANGE_FUEL as usize];
        let mut pending = [0; RANGE_FUEL as usize];
        let mut seen_len = 0;
        let mut pending_len = 1;
        pending[0] = at.0;
        while pending_len > 0 {
            pending_len -= 1;
            let incoming = predecessors.at(pending[pending_len] as usize);
            if incoming.is_empty() {
                return None;
            }
            for &before in incoming {
                if *fuel == 0 {
                    return None;
                }
                *fuel -= 1;
                let flow = FlowId(before as u32);
                let node = &self.hir.flows[before].kind;
                if self.events[self.trace_range(before)].iter().any(|event| matches!(
                    event, Event::Borrow(Loan { mode: AccessMode::Write, parent: Some(id), .. }) if *id == local
                )) {
                    return None;
                }
                let definition = match *node {
                    Flow::Bind(id, value, _) if id == local => Some(value),
                    Flow::Assign {
                        target, op, value, ..
                    } if matches!(self.hir.values[target.index()].operation, Operation::Local(id) if id == local) =>
                    {
                        if op != Assign::Set {
                            return None;
                        }
                        Some(value)
                    }
                    _ => None,
                };
                if let Some(value) = definition {
                    let bounds = self.bounds(value, flow, predecessors, fuel)?;
                    result = Some(result.map_or(bounds, |result| result.union(bounds)));
                } else if !seen[..seen_len].contains(&flow.0) {
                    seen[seen_len] = flow.0;
                    seen_len += 1;
                    pending[pending_len] = flow.0;
                    pending_len += 1;
                }
            }
        }
        result
    }
}
