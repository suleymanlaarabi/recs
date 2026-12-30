//! Splits a loop where a condition or the axes of a shape change along it.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    // Follow generated aliases without discarding the typed globals used by
    // semantic checking. A positional field uses its declared ordinal.
    pub(super) fn projection(
        &self,
        expansion: &Expansion,
        base: ExprId,
        field: Symbol,
    ) -> Option<ExprId> {
        let mut base = base;
        let mut owner = None;
        loop {
            match self.ast.expression(base).kind {
                Expr::Group(inner) => base = inner,
                Expr::Name(name) => {
                    let &(value, ty, _) = expansion.sources.get(&name.symbol)?;
                    base = value;
                    owner = Some(ty.name);
                }
                Expr::Record { ty, fields } => {
                    let values = self.ast.values(fields);
                    if let Some(value) = values
                        .iter()
                        .find(|f| f.name.is_some_and(|n| n.symbol == field))
                    {
                        return Some(value.value);
                    }
                    let fields = *expansion.records.get(&ty.or(owner)?.symbol)?;
                    let index = self
                        .ast
                        .fields(fields)
                        .iter()
                        .position(|f| f.name.symbol == field)?;
                    return values
                        .get(index)
                        .filter(|v| v.name.is_none())
                        .map(|v| v.value);
                }
                _ => return None,
            }
        }
    }

    /// Earliest loop slot read by the expression. MAX means invariant.
    /// Unsupported expressions conservatively depend on the entire nest.
    pub(super) fn shape_axis(&self, expansion: &Expansion, id: ExprId) -> u16 {
        let axis = |id| self.shape_axis(expansion, id);
        let binding = |name: Name| {
            expansion
                .sources
                .get(&name.symbol)
                .map_or(u16::MAX, |v| v.2)
        };
        match self.ast.expression(id).kind {
            Expr::Number(Number::Iteration { slot, .. }) => slot,
            Expr::Number(_) | Expr::Bool(_) => u16::MAX,
            Expr::Name(name) => binding(name),
            Expr::Member { base, field } => axis(
                self.projection(expansion, base, field.symbol)
                    .unwrap_or(base),
            ),
            Expr::Group(v) | Expr::Unary { arg: v, .. } | Expr::Cast { value: v, .. } => axis(v),
            Expr::Access {
                base,
                key: WorldKey::Component(name),
            } => axis(base).min(binding(name)),
            Expr::Binary { left, right, .. }
            | Expr::Index {
                base: left,
                index: right,
            }
            | Expr::Repeat {
                value: left,
                count: right,
            } => axis(left).min(axis(right)),
            Expr::If {
                condition,
                then,
                otherwise,
            } => axis(condition).min(axis(then)).min(axis(otherwise)),
            Expr::Extent(index) => self.ast.extents[index as usize]
                .args
                .iter()
                .map(|arg| axis(arg.value))
                .min()
                .unwrap_or(u16::MAX),
            Expr::Call { args, .. } | Expr::Array(args) => self
                .ast
                .args(args)
                .iter()
                .copied()
                .map(axis)
                .min()
                .unwrap_or(u16::MAX),
            Expr::Record { fields, .. } => self
                .ast
                .values(fields)
                .iter()
                .map(|f| axis(f.value))
                .min()
                .unwrap_or(u16::MAX),
            Expr::String(parts) => self
                .ast
                .parts(parts)
                .iter()
                .map(|part| match part {
                    StringPart::Interpolation(v) => axis(*v),
                    StringPart::Text(_) => u16::MAX,
                })
                .min()
                .unwrap_or(u16::MAX),
            _ => 0,
        }
    }

    // Only split exact integer comparisons. Leave evaluation and diagnostics
    // to SceneConstants even when the outcome is constant across the slice.
    pub(super) fn partition_condition(&mut self, expansion: &Expansion, expr: ExprId) -> bool {
        let Some((span, first, lo, hi)) = expansion.domain else {
            return false;
        };
        let Expr::Binary { op, left, right } = self.ast.expression(expr).kind else {
            return false;
        };
        let mut axis = left;
        while let Expr::Name(name) = self.ast.expression(axis).kind {
            let Some(&(value, ty, _)) = expansion.sources.get(&name.symbol) else {
                return false;
            };
            if !self.is(ty.name, "u32") {
                return false;
            }
            axis = value;
        }
        let Expr::Number(Number::Iteration { slot, .. }) = self.ast.expression(axis).kind else {
            return false;
        };
        let Some(limit) = self.known_bound(expansion, right) else {
            return false;
        };
        if first != slot || hi - 1 > i32::MAX as u32 {
            return false;
        }
        let after = limit.saturating_add(1);
        let cuts = match op {
            Binary::Less | Binary::GreaterEqual => [limit, limit],
            Binary::LessEqual | Binary::Greater => [after, after],
            Binary::Equal | Binary::NotEqual => [limit, after],
            _ => return false,
        };
        for cut in cuts {
            if lo < cut && cut < hi {
                self.new_splits.push((span, cut));
            }
        }
        true
    }
}
