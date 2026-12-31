//! Number literals and the types they take from their context.
use super::*;

impl Checker<'_, '_> {
    pub(super) fn number(
        &mut self,
        span: Span,
        number: Number,
        expected: Option<Type>,
        negative: bool,
    ) -> ValueId {
        let value = self.number_data(span, number, expected, negative);
        let id = self.value(value.span, value.ty, value.place, value.operation);
        if let Number::Iteration { slot, .. } = number {
            self.iterations.push((id, slot, negative));
        }
        id
    }

    pub(in super::super) fn number_data(
        &mut self,
        span: Span,
        number: Number,
        expected: Option<Type>,
        negative: bool,
    ) -> Value {
        let ty = number_type(number, expected);
        let text = crate::syntax::engine::literal_text(self.source, span).unwrap_or_default();
        let span = self.ast.diagnostic_span(self.source, span);
        if let Some(value) = literal(text, number, ty, negative) {
            Value {
                span,
                ty,
                place: Place::Owned,
                operation: Operation::Literal(value),
            }
        } else {
            self.error(
                "E307",
                span,
                "literal is out of range or cannot be represented exactly",
            );
            Value {
                span,
                ty: Type::Error,
                place: Place::Owned,
                operation: Operation::Error,
            }
        }
    }

    /// Whether an expression is the index of a loop, alone.
    pub(super) fn counter(&self, id: ExprId) -> bool {
        match self.ast.expression(id).kind {
            Expr::Group(inner) => self.counter(inner),
            Expr::Name(name) => self.counts(name),
            _ => false,
        }
    }

    pub(super) fn counts(&self, name: Name) -> bool {
        (self.scope.get(name.symbol)).is_some_and(|local| self.scope.counters.contains(&local))
    }

    /// Whether an expression only holds number literals and loop counters.
    pub(super) fn is_scalar(&self, id: ExprId) -> bool {
        match self.ast.expression(id).kind {
            Expr::Number(_) => true,
            Expr::Name(name) => self.counts(name),
            Expr::Group(inner) | Expr::Unary { arg: inner, .. } => self.is_scalar(inner),
            Expr::Binary { left, right, .. } => self.is_scalar(left) && self.is_scalar(right),
            _ => false,
        }
    }

    /// Whether an expression is known to be a float before it is typed.
    pub(super) fn is_float(&self, id: ExprId) -> bool {
        let float = |name: Name| matches!(self.spelling(name), "f32" | "f64");
        match self.ast.expression(id).kind {
            Expr::Number(Number::Decimal | Number::Degrees | Number::F32 | Number::F64) => true,
            Expr::Group(inner) | Expr::Unary { arg: inner, .. } => self.is_float(inner),
            Expr::Cast { ty, .. } => float(ty),
            Expr::Binary { op, left, right } => {
                matches!(
                    op,
                    Binary::Add
                        | Binary::Subtract
                        | Binary::Multiply
                        | Binary::Divide
                        | Binary::Remainder
                ) && (self.is_float(left) || self.is_float(right))
            }
            Expr::If { then, .. } => self.is_float(then),
            Expr::Call { callee, args } => {
                let Expr::Name(name) = self.ast.expression(callee).kind else {
                    return matches!(self.ast.expression(callee).kind,
                        Expr::Member { field, .. } if self.spelling(field) == "seconds");
                };
                let row = Builtin::named(self.spelling(name)).map(|op| op.row());
                match row {
                    Some(row) if row.gives == Some(Type::Float { bits: 32 }) => true,
                    Some(row) if matches!(row.takes, Operand::Numeric | Operand::Any) => {
                        self.ast.args(args).iter().any(|&arg| self.is_float(arg))
                    }
                    Some(row)
                        if matches!(row.takes, Operand::Float | Operand::FloatLike)
                            && row.operands < 3 =>
                    {
                        true
                    }
                    _ => (self.find(name)).is_some_and(|id| {
                        matches!(self.ast.declaration(id).kind,
                            Decl::Function { result: Some(result), .. }
                                if !result.buffer
                                    && self.ast.args(result.dims).is_empty()
                                    && float(result.name))
                    }),
                }
            }
            Expr::Member { base, field }
                if self.spelling(field) == "dt"
                    && matches!(self.ast.expression(base).kind, Expr::Name(name)
                        if self.spelling(name) == "time") =>
            {
                true
            }
            Expr::Name(_) | Expr::Member { .. } | Expr::Index { .. } => {
                matches!(self.place_type(id), Some(Type::Float { .. }))
            }
            _ => false,
        }
    }

    /// Whether an operand is a duration, from its form alone.
    pub(super) fn is_duration(&mut self, mut id: ExprId) -> bool {
        while let Expr::Group(inner) = self.ast.expression(id).kind {
            id = inner;
        }
        match self.ast.expression(id).kind {
            Expr::Number(number) => matches!(
                number,
                Number::GeneratedDuration(_)
                    | Number::Nanoseconds
                    | Number::Microseconds
                    | Number::Milliseconds
                    | Number::Seconds
            ),
            Expr::Name(_) | Expr::Member { .. } | Expr::Index { .. } => {
                self.place_type(id) == Some(Type::Duration)
            }
            _ => false,
        }
    }

    pub(super) fn contextual_number(&self, mut id: ExprId) -> Option<Number> {
        loop {
            match self.ast.expression(id).kind {
                Expr::Group(inner)
                | Expr::Unary {
                    op: Unary::Negate,
                    arg: inner,
                } => id = inner,
                Expr::Number(Number::Generated(_) | Number::Iteration { .. }) => {
                    return Some(Number::Integer);
                }
                Expr::Number(number @ (Number::Integer | Number::Decimal)) => return Some(number),
                _ => return None,
            }
        }
    }
}
