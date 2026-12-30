//! Checks the control flow of bodies and the scope of locals.
use super::values::{by_value, readable, writable};
use super::*;
use crate::syntax::ast::Assign;

impl Verify<'_, '_> {
    pub(super) fn flows(&self) -> Result {
        let hir = self.hir;
        let has_scope_joins = hir
            .flows
            .iter()
            .any(|node| matches!(node.kind, Flow::Leave { until: Some(_), .. }));
        let scopes = has_scope_joins.then(|| scope_intervals(&hir.locals));
        for (index, flow) in hir.flows.iter().enumerate() {
            let at = row("flows", index, flow.span);
            self.span(at, flow.span)?;
            for id in flow.kind.successors().into_iter().flatten() {
                at.get(&hir.flows, id.index())?;
            }
            match &flow.kind {
                Flow::End | Flow::ParallelEnd | Flow::Jump(_) | Flow::Stop(_) => {}
                Flow::Evaluate(id, _) => {
                    at.check(readable(self.value(at, *id)?), "invalid evaluated value")?;
                }
                Flow::Bind(local, value, _) => {
                    let local = at.get(&hir.locals, local.index())?;
                    at.check(
                        matches!(local.origin, Origin::Owned) && by_value(self.value(at, *value)?),
                        "invalid local initializer",
                    )?;
                    self.value_type(at, *value, local.ty)?;
                }
                Flow::Assign {
                    target, op, value, ..
                } => {
                    let target = self.value(at, *target)?;
                    let value = self.value(at, *value)?;
                    at.check(
                        target.ty == value.ty
                            && writable(target)
                            && by_value(value)
                            && (*op == Assign::Set
                                || (op.is_bitwise() && target.ty.is_integer())
                                || (!op.is_bitwise() && target.ty.is_numeric())
                                || (target.ty.is_simd()
                                    && matches!(
                                        *op,
                                        Assign::Add
                                            | Assign::Subtract
                                            | Assign::Multiply
                                            | Assign::Divide
                                    ))),
                        "invalid assignment",
                    )?;
                }
                Flow::Branch { condition, .. } => self.value_type(at, *condition, Type::Bool)?,
                Flow::Present { value, alias, .. } => {
                    let local = at.get(&hir.locals, alias.index())?;
                    at.check(
                        matches!(local.origin, Origin::Presence(id) if id == *value),
                        "invalid presence alias",
                    )?;
                }
                Flow::QueryStart { query, next } => {
                    at.check(matches!(hir.flows[next.index()].kind, Flow::QueryNext { query: id, .. } if id == *query),
                        "query start must lead to its iterator")?;
                }
                Flow::QueryNext { query, locals, .. } => self.query_locals(at, *query, locals)?,
                Flow::ParallelFor {
                    index,
                    start,
                    end,
                    partition,
                    ..
                } => {
                    if let Some(args) = partition {
                        at.check(
                            hir.partition_shape(*args).is_some(),
                            "invalid partition buffers",
                        )?;
                    }
                    let local = at.get(&hir.locals, index.index())?;
                    at.check(
                        local.ty == crate::ir::U32 && matches!(local.origin, Origin::Owned),
                        "invalid parallel loop index",
                    )?;
                    self.value_type(at, *start, crate::ir::U32)?;
                    self.value_type(at, *end, crate::ir::U32)?;
                }
                Flow::Leave { from, until, .. } => {
                    at.get(&hir.locals, from.index())?;
                    if let Some(until) = until {
                        let scopes = scopes.as_ref().unwrap();
                        let outer = at.get(scopes, until.index())?;
                        let inner = &scopes[from.index()];
                        at.check(
                            outer.start < inner.start && inner.start < outer.end,
                            "scope exit must reach an ancestor",
                        )?;
                    }
                }
                Flow::Return(value, local) => {
                    if let Some(id) = value {
                        at.check(by_value(self.value(at, *id)?), "invalid return operand")?;
                    }
                    if let Some(id) = local {
                        at.get(&hir.locals, id.index())?;
                    }
                }
                Flow::Emit(event, args, _) => {
                    self.event(at, *event)?;
                    let args = at.slice(&hir.operands, args)?;
                    let fields = at.slice(&hir.fields, &hir.declarations[event.index()].fields)?;
                    at.check(fields.len() == args.len(), "event arity mismatch")?;
                    for (&id, field) in args.iter().zip(fields) {
                        let arg = self.value(at, id)?;
                        at.check(
                            arg.ty == field.ty && by_value(arg),
                            "invalid event argument",
                        )?;
                    }
                }
                Flow::Transition(id, variant, _) => self.variant(at, *id, *variant)?,
                Flow::Despawn(id, _) => self.value_type(at, *id, Type::Entity)?,
            }
        }
        self.body_flows()
    }

    fn body_flows(&self) -> Result {
        let hir = self.hir;
        let mut owner = vec![usize::MAX; hir.flows.len()];
        let mut pending = Vec::new();
        for (index, declaration) in hir.declarations.iter().enumerate() {
            let Some(root) = declaration.root else {
                continue;
            };
            let function = matches!(hir.declaration_info[index].kind, DeclarationKind::Function);
            pending.push(root);
            while let Some(id) = pending.pop() {
                let slot = &mut owner[id.index()];
                if *slot == index {
                    continue;
                }
                let node = &hir.flows[id.index()];
                let at = row("flows", id.index(), node.span);
                at.check(*slot == usize::MAX, "control flow crosses bodies")?;
                *slot = index;
                match node.kind {
                    Flow::Return(value, _) => {
                        let ty = value.map_or(Type::Unit, |id| hir.values[id.index()].ty);
                        at.check(
                            function && declaration.result == Some(ty),
                            "return violates body signature",
                        )?;
                    }
                    Flow::ParallelEnd => {}
                    Flow::End => at.check(!function, "function reaches a non-return terminator")?,
                    _ => pending.extend(hir.reachable_successors(id).into_iter().flatten()),
                }
            }
        }
        Ok(())
    }
}

// Euler intervals allow all exits to check ancestry without walking parent chains.
pub(crate) fn scope_intervals(locals: &[Local]) -> Vec<Range<u32>> {
    const NONE: u32 = u32::MAX;
    let mut children = vec![NONE; locals.len()];
    let mut siblings = vec![NONE; locals.len()];
    let mut roots = NONE;
    for (index, local) in locals.iter().enumerate() {
        let first = match local.previous {
            Some(parent) => &mut children[parent.index()],
            None => &mut roots,
        };
        siblings[index] = std::mem::replace(first, index as u32);
    }
    let mut intervals = vec![0..0; locals.len()];
    let mut next = roots;
    let mut time = 0;
    while next != NONE {
        let index = next as usize;
        intervals[index].start = time;
        time += 1;
        next = children[index];
        if next != NONE {
            continue;
        }
        let mut node = index;
        loop {
            intervals[node].end = time;
            next = siblings[node];
            if next != NONE {
                break;
            }
            let Some(parent) = locals[node].previous else {
                break;
            };
            node = parent.index();
        }
    }
    intervals
}
