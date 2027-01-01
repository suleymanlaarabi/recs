//! Unary, binary and cast operators, including overloads.
use super::*;

impl Checker<'_, '_> {
    // The parser builds left-associated chains without recursion. Lower them
    // with the same bound on native stack use, even for very long chains.
    pub(super) fn binary_spine(
        &mut self,
        span: Span,
        op: Binary,
        left: ExprId,
        right: ExprId,
        expected: Option<Type>,
    ) -> ValueId {
        let mark = self.binary_stack.len();
        let mut frame = (span, op, left, right, expected);
        let mut value = loop {
            let (span, op, left, right, result) = frame;
            let logical = matches!(op, Binary::And | Binary::Or);
            let mut context = if logical {
                Some(Type::Bool)
            } else if op == Binary::Divide && self.is_duration(right) {
                // `spent / over` is a number, whatever its operands are.
                None
            } else {
                result.filter(|ty| ty.is_numeric())
            };
            let right_value = if context.is_none() {
                self.context_from_right(left, right)
            } else {
                None
            };
            if let Some(id) = right_value {
                let right = self.get(id).ty;
                context = Some(right).filter(|ty| ty.is_numeric());
                if matches!(right, Type::Record(_)) {
                    // `2 * v` types the literal from the only numeric overload.
                    context = self.unique_operand(op, |&(o, l, r)| {
                        (o == op && r == Some(right) && l.is_numeric()).then_some(l)
                    });
                }
            }
            self.binary_stack
                .push((span, op, right, context, right_value));
            let node = *self.ast.expression(left);
            if let Expr::Binary {
                op,
                left: first,
                right,
            } = node.kind
                && !self.searches.contains_key(&left)
            {
                let left = first;
                frame = (node.span, op, left, right, context);
            } else {
                break self.owned(left, context, false);
            }
        };
        while self.binary_stack.len() > mark {
            let (span, op, right, _, mut lowered) = self.binary_stack.pop().unwrap();
            let left = self.get(value);
            let operand = left.ty;
            // `k * v` with a numeric `k` may still name a struct operator:
            // type the right side first when such an overload exists.
            if lowered.is_none()
                && operand.is_numeric()
                && matches!(
                    op,
                    Binary::Add
                        | Binary::Subtract
                        | Binary::Multiply
                        | Binary::Divide
                        | Binary::Remainder
                )
                && self
                    .operators
                    .keys()
                    .any(|&(o, l, r)| o == op && l == operand && r.is_some())
            {
                let id = self.expression(right, Some(operand));
                self.check_owned(id);
                lowered = Some(id);
            }
            if !matches!(
                op,
                Binary::And
                    | Binary::Or
                    | Binary::Equal
                    | Binary::NotEqual
                    | Binary::Less
                    | Binary::LessEqual
                    | Binary::Greater
                    | Binary::GreaterEqual
            ) && (matches!(operand, Type::Record(_))
                || lowered.is_some_and(|id| matches!(self.get(id).ty, Type::Record(_))))
            {
                value = self.binary_operator(span, op, value, right, lowered);
                if self.binary_stack.len() > mark
                    && let Some(expected) = self.binary_stack.last().unwrap().3
                {
                    let ty = self.get(value).ty;
                    self.require(span, ty, expected);
                }
                continue;
            }
            if operand == Type::Duration
                && lowered.is_none()
                && matches!(op, Binary::Multiply | Binary::Divide)
                && !matches!(self.contextual_number(right), Some(Number::Integer))
            {
                let count = self.owned(right, None, false);
                let ty = self.get(count).ty;
                let result = match ty {
                    Type::Float { .. } | Type::Int { .. } => {
                        Some(self.scaled_duration(span, op, value, count))
                    }
                    Type::Duration if op == Binary::Divide => {
                        Some(self.duration_ratio(span, value, count))
                    }
                    _ => None,
                };
                if let Some(result) = result {
                    value = result;
                    if self.binary_stack.len() > mark
                        && let Some(expected) = self.binary_stack.last().unwrap().3
                    {
                        let ty = self.get(value).ty;
                        self.require(span, ty, expected);
                    }
                    continue;
                }
                lowered = Some(count);
            }
            let right = if let Some(right) = lowered {
                let value = self.get(right);
                self.require(value.span, value.ty, operand);
                right
            } else {
                self.owned(right, Some(operand), false)
            };
            let ty = match op {
                Binary::And | Binary::Or => {
                    self.require(span, operand, Type::Bool);
                    Type::Bool
                }
                Binary::Equal | Binary::NotEqual => {
                    if operand == Type::Unit {
                        self.error("E305", span, "unit has no equality operation");
                    }
                    if self.hir.owns_buffer(operand) {
                        self.error(
                            "E305",
                            span,
                            "a value that owns a buffer has no equality operation",
                        );
                    }
                    Type::Bool
                }
                Binary::BitAnd | Binary::BitOr | Binary::BitXor | Binary::Shl | Binary::Shr => {
                    if operand != Type::Error && !operand.is_integer() {
                        self.error("E305", span, "bitwise operator needs integer operands");
                    }
                    operand
                }
                Binary::Add | Binary::Subtract | Binary::Multiply | Binary::Divide
                    if operand.is_simd() =>
                {
                    operand
                }
                _ => {
                    if operand != Type::Error && !operand.is_numeric() {
                        self.error("E305", span, "operator needs numeric operands");
                    }
                    if matches!(
                        op,
                        Binary::Less | Binary::LessEqual | Binary::Greater | Binary::GreaterEqual
                    ) {
                        Type::Bool
                    } else {
                        operand
                    }
                }
            };
            // `state == Variant` is a test of the state, which selects systems.
            if matches!(op, Binary::Equal | Binary::NotEqual)
                && let Operation::Current(state) = self.get(value).operation
                && let Operation::Literal(Constant::Int(index)) = self.get(right).operation
            {
                let index = index as u32;
                let test = Operation::Variant { state, index };
                value = self.value(span, Type::Bool, Place::Owned, test);
                if op == Binary::NotEqual {
                    value = self.value(
                        span,
                        Type::Bool,
                        Place::Owned,
                        Operation::Unary(Unary::Not, value),
                    );
                }
                if self.binary_stack.len() > mark
                    && let Some(expected) = self.binary_stack.last().unwrap().3
                {
                    self.require(span, ty, expected);
                }
                continue;
            }
            let operation = if matches!(op, Binary::And | Binary::Or) {
                Operation::ShortCircuit {
                    left: value,
                    right,
                    evaluate_right_on: op == Binary::And,
                    otherwise: None,
                }
            } else {
                Operation::Binary(op, value, right)
            };
            value = self.value(span, ty, Place::Owned, operation);
            if self.binary_stack.len() > mark
                && let Some(expected) = self.binary_stack.last().unwrap().3
            {
                self.require(span, ty, expected);
            }
        }
        value
    }

    /// `1s * x` and `4s / rate` with a number that is not a duration.
    fn scaled_duration(
        &mut self,
        span: Span,
        op: Binary,
        duration: ValueId,
        count: ValueId,
    ) -> ValueId {
        let cast = |checker: &mut Self, value, ty| {
            checker.value(span, ty, Place::Owned, Operation::Cast(value))
        };
        if matches!(self.get(count).ty, Type::Int { .. }) {
            let count = cast(self, count, Type::Duration);
            return self.value(
                span,
                Type::Duration,
                Place::Owned,
                Operation::Binary(op, duration, count),
            );
        }
        let float = Type::Float { bits: 64 };
        let (left, right) = (cast(self, duration, float), cast(self, count, float));
        let result = self.value(
            span,
            float,
            Place::Owned,
            Operation::Binary(op, left, right),
        );
        cast(self, result, Type::Duration)
    }

    /// `spent / over`: how many times one fits in the other.
    fn duration_ratio(&mut self, span: Span, left: ValueId, right: ValueId) -> ValueId {
        let float = Type::Float { bits: 64 };
        let [left, right] = [left, right]
            .map(|value| self.value(span, float, Place::Owned, Operation::Cast(value)));
        let operation = Operation::Binary(Binary::Divide, left, right);
        self.value(span, float, Place::Owned, operation)
    }

    /// Return the operand type shared by every overload `select` accepts.
    fn unique_operand(
        &self,
        op: Binary,
        select: impl Fn(&(Binary, Type, Option<Type>)) -> Option<Type>,
    ) -> Option<Type> {
        let _ = op;
        let mut found = None;
        for key in self.operators.keys() {
            if let Some(ty) = select(key) {
                if found.is_some_and(|other| other != ty) {
                    return None;
                }
                found = Some(ty);
            }
        }
        found
    }

    pub(in super::super) fn binary_operator(
        &mut self,
        span: Span,
        op: Binary,
        left: ValueId,
        right: ExprId,
        lowered: Option<ValueId>,
    ) -> ValueId {
        let left_ty = self.get(left).ty;
        let right = match lowered {
            Some(id) => id,
            None => {
                // The overload is chosen from the operand types, so a mismatch
                // is reported once, as a missing operator.
                let literal = self.contextual_number(right).is_some();
                let expected = self.unique_operand(op, |&(o, l, r)| {
                    (o == op && l == left_ty && (!literal || r?.is_numeric())).then_some(r?)
                });
                let value = self.expression(right, expected);
                self.check_owned(value);
                value
            }
        };
        let right_ty = self.get(right).ty;
        if left_ty == Type::Error || right_ty == Type::Error {
            return self.bad(span);
        }
        let Some(&id) = self.operators.get(&(op, left_ty, Some(right_ty))) else {
            let symbol = match op {
                Binary::Add => "+",
                Binary::Subtract => "-",
                Binary::Multiply => "*",
                Binary::Divide => "/",
                _ => "%",
            };
            let (left, right) = (
                self.type_label(left_ty).into_owned(),
                self.type_label(right_ty).into_owned(),
            );
            self.error(
                "E344",
                span,
                format!("no operator `{symbol}` for {left} and {right}"),
            );
            return self.bad(span);
        };
        self.call_operator(span, id, &[left, right])
    }

    /// Operands are read by value, as arguments are.
    pub(in super::super) fn call_operator(
        &mut self,
        span: Span,
        id: DeclId,
        args: &[ValueId],
    ) -> ValueId {
        let values: Vec<_> = args.iter().map(|&arg| self.pass_value(arg)).collect();
        if self.initial != Initial::Runtime && !self.hir.declarations[id.index()].constant_function
        {
            if matches!(self.initial, Initial::Function | Initial::Surface) {
                self.error(
                    "E311",
                    span,
                    "constant functions can only use constant operators",
                );
            } else {
                self.world_read(span);
            }
        }
        if let Some(caller) = self.function {
            self.calls.push((caller, id, span));
        }
        let ty = self.result(id);
        let args = self.operands(values);
        self.value(span, ty, Place::Owned, Operation::Call(id, args))
    }

    pub(super) fn cast_spine(&mut self, span: Span, mut input: ExprId, ty: Name) -> ValueId {
        let mark = self.cast_stack.len();
        self.cast_stack.push((span, ty));
        loop {
            let node = self.ast.expression(input);
            let Expr::Cast { value, ty } = node.kind else {
                break;
            };
            self.cast_stack.push((node.span, ty));
            input = value;
        }
        let mut value = self.owned(input, None, false);
        while self.cast_stack.len() > mark {
            let (span, name) = self.cast_stack.pop().unwrap();
            let target = self.type_name(name);
            let actual = self.get(value).ty;
            if !actual.converts_to(target) && actual != Type::Error && target != Type::Error {
                self.error(
                    "E305",
                    span,
                    "conversion needs numeric types, or an enum and an integer",
                );
            }
            value = self.value(span, target, Place::Owned, Operation::Cast(value));
        }
        value
    }

    pub(super) fn context_from_right(&mut self, left: ExprId, right: ExprId) -> Option<ValueId> {
        if self.counter(left) {
            // `i * 0.5`: the float types the index.
            return self.is_float(right).then(|| self.owned(right, None, false));
        }
        let left_number = self.contextual_number(left)?;
        match self.contextual_number(right) {
            Some(Number::Integer) => None,
            Some(Number::Decimal) if left_number == Number::Decimal => None,
            _ => Some(self.owned(right, None, false)),
        }
    }
}
