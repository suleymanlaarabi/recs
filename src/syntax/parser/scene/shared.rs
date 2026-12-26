//! Share the equal expressions that scene expansion generates.
//!
//! Instances of a prefab repeat most of their properties. Giving equal nodes
//! one identity lets semantic checking and evaluation run once per distinct
//! value instead of once per entity.
use super::*;
use crate::hash::Fast;
use std::hash::Hasher;

#[derive(Default)]
pub(super) struct Shared {
    active: bool,
    nodes: HashMap<u64, ExprId>,
    words: Vec<u32>,
    other: Vec<u32>,
}

/// The content of a node: equal words mean interchangeable nodes. Return
/// false for the kinds that always keep their own identity.
fn describe(ast: &Ast<'_>, node: &Node<Expr>, out: &mut Vec<u32>) -> bool {
    fn span(out: &mut Vec<u32>, span: Span) {
        out.extend([span.file.0 as u32, span.start, span.end]);
    }
    fn name(out: &mut Vec<u32>, name: Name) {
        out.push(name.symbol.index() as u32);
        span(out, name.span);
    }
    fn id(out: &mut Vec<u32>, id: ExprId) {
        out.push(id.index() as u32);
    }
    out.clear();
    span(out, node.span);
    match node.kind {
        Expr::Name(v) => {
            out.push(0);
            name(out, v);
        }
        Expr::Number(Number::Generated(v)) => out.extend([1, v]),
        Expr::Group(v) => {
            out.push(2);
            id(out, v);
        }
        Expr::Unary { op, arg } => {
            out.extend([3, op as u32]);
            id(out, arg);
        }
        Expr::Binary { op, left, right } => {
            out.extend([4, op as u32]);
            id(out, left);
            id(out, right);
        }
        Expr::Cast { value, ty } => {
            out.push(5);
            id(out, value);
            name(out, ty);
        }
        Expr::Call { callee, args } => {
            out.push(6);
            id(out, callee);
            for &arg in ast.args(args) {
                id(out, arg);
            }
        }
        Expr::Member { base, field } => {
            out.push(7);
            id(out, base);
            name(out, field);
        }
        Expr::Record { ty, fields } => {
            out.push(8);
            out.push(ty.is_some() as u32);
            if let Some(ty) = ty {
                name(out, ty);
            }
            for field in ast.values(fields) {
                id(out, field.value);
                out.push(field.name.is_some() as u32);
                if let Some(field) = field.name {
                    name(out, field);
                }
            }
        }
        Expr::Array(items) => {
            out.push(9);
            for &item in ast.args(items) {
                id(out, item);
            }
        }
        Expr::Index { base, index } => {
            out.push(10);
            id(out, base);
            id(out, index);
        }
        Expr::If {
            condition,
            then,
            otherwise,
        } => {
            out.push(11);
            id(out, condition);
            id(out, then);
            id(out, otherwise);
        }
        Expr::Extent(index) => out.extend([12, index]),
        _ => return false,
    }
    true
}

impl<T: TokenStream> Parser<'_, T> {
    /// Share the nodes made until the matching `share_nodes(false)`. Nodes of
    /// the source keep their identity.
    pub(super) fn share_nodes(&mut self, active: bool) {
        self.scenes.shared = Shared {
            active,
            ..Shared::default()
        };
    }

    pub(in crate::syntax::parser) fn node(&mut self, span: Span, kind: Expr) -> ExprId {
        let node = Node { span, kind };
        let next = ExprId::from_index(self.ast.expressions.len());
        let shared = &mut self.scenes.shared;
        if shared.active && describe(&self.ast, &node, &mut shared.words) {
            let mut hasher = Fast::default();
            for &word in &shared.words {
                hasher.write_u32(word);
            }
            match shared.nodes.entry(hasher.finish()) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(next);
                }
                std::collections::hash_map::Entry::Occupied(slot) => {
                    let id = *slot.get();
                    describe(&self.ast, self.ast.expression(id), &mut shared.other);
                    if shared.words == shared.other {
                        match kind {
                            Expr::Record { fields, .. } => self.ast.values.reclaim(fields),
                            Expr::Call { args, .. } | Expr::Array(args) => {
                                self.ast.args.reclaim(args)
                            }
                            _ => {}
                        }
                        return id;
                    }
                }
            }
        }
        self.ast.expressions.push(node);
        next
    }
}
