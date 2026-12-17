use super::numeric::{literal, number_type};
use super::*;

impl Checker<'_, '_> {
    pub(super) fn typed(&mut self, id: ExprId, expected: Option<Type>) -> ValueId {
        let result = self.expression(id, expected);
        let value = self.get(result);
        if let Some(ty) = expected {
            self.require(value.span, value.ty, ty);
        }
        result
    }

    pub(super) fn owned(
        &mut self,
        id: ExprId,
        expected: Option<Type>,
        explicit_copy: bool,
    ) -> ValueId {
        let result = self.typed(id, expected);
        let value = self.get(result);
        match value.place {
            Place::Reference { .. } => self.error(
                "E306",
                value.span,
                "a reference cannot be stored or returned",
            ),
            Place::Optional { .. } => {
                self.error("E306", value.span, "use if let to access an optional value")
            }
            Place::Addressable { alias: true, .. } if explicit_copy => self.error(
                "E306",
                value.span,
                "use copy to pass or store an alias by value",
            ),
            _ => {}
        }
        result
    }

    pub(super) fn readable(&mut self, id: ValueId) {
        let value = self.get(id);
        if matches!(
            value.place,
            Place::Optional { .. } | Place::Reference { .. }
        ) {
            self.error("E306", value.span, "expected a present value");
        }
    }

    pub(super) fn writable(&mut self, id: ValueId) {
        let value = self.get(id);
        if value.ty != Type::Error
            && !matches!(value.place, Place::Addressable { mutable: true, .. })
        {
            self.error("E306", value.span, "expected a mutable place");
        }
    }

    pub(super) fn expression(&mut self, id: ExprId, expected: Option<Type>) -> ValueId {
        let node = *self.ast.expression(id);
        if self.depth >= 384 {
            self.error("E315", node.span, "semantic nesting limit exceeded");
            return self.bad(node.span);
        }
        self.depth += 1;
        let result = self.expression_inner(node, expected);
        self.depth -= 1;
        result
    }

    fn expression_inner(&mut self, node: Node<Expr>, expected: Option<Type>) -> ValueId {
        let span = node.span;
        let ast = self.ast;
        let (ty, place, op) = match node.kind {
            Expr::Name(name) => return self.name_value(name),
            Expr::Group(inner) => return self.expression(inner, expected),
            Expr::Bool(value) => (
                Type::Bool,
                Place::Owned,
                Operation::Literal(Constant::Bool(value)),
            ),
            Expr::Number(number) => return self.number(span, number, expected, false),
            Expr::String(parts) => {
                let mut args = Vec::new();
                for part in ast.parts(parts) {
                    let value = match *part {
                        StringPart::Text(span) => self.value(
                            ast.diagnostic_span(self.source, span),
                            Type::String,
                            Place::Owned,
                            Operation::Literal(Constant::String(
                                part.text(self.source).unwrap().into(),
                            )),
                        ),
                        StringPart::Interpolation(expr) => {
                            let value = self.owned(expr, None, false);
                            let input = self.get(value);
                            if !input.ty.is_formattable() && input.ty != Type::Error {
                                self.error("E305", input.span, "this type cannot be interpolated");
                            }
                            value
                        }
                    };
                    args.push(value);
                }
                (
                    Type::String,
                    Place::Owned,
                    Operation::String(self.operands(args)),
                )
            }
            Expr::Unary { op, arg } => {
                if op == Unary::Negate {
                    let inner = *ast.expression(arg);
                    if let Expr::Number(number) = inner.kind {
                        return self.number(inner.span, number, expected, true);
                    }
                }
                let value = self.expression(
                    arg,
                    if op == Unary::Not {
                        Some(Type::Bool)
                    } else {
                        expected
                    },
                );
                self.readable(value);
                let ty = self.get(value).ty;
                let place = match op {
                    Unary::Not => {
                        self.require(span, ty, Type::Bool);
                        Place::Owned
                    }
                    Unary::Negate => {
                        if !matches!(
                            ty,
                            Type::Int { signed: true, .. } | Type::Float { .. } | Type::Error
                        ) {
                            self.error("E305", span, "negation needs a signed number");
                        }
                        Place::Owned
                    }
                    Unary::Borrow | Unary::BorrowMut => {
                        let mutable = op == Unary::BorrowMut;
                        if self.initial != Initial::Runtime {
                            self.world_read(span);
                        }
                        if mutable {
                            self.writable(value);
                        } else if ty != Type::Error
                            && !matches!(self.get(value).place, Place::Addressable { .. })
                        {
                            self.error("E306", span, "a borrow needs a place");
                        }
                        Place::Reference { mutable }
                    }
                };
                (ty, place, Operation::Unary(op, value))
            }
            Expr::Binary { op, left, right } => {
                return self.binary_spine(span, op, left, right, expected);
            }
            Expr::Cast { value, ty } => return self.cast_spine(span, value, ty),
            Expr::Call { callee, args } => {
                return self.call(span, callee, ast.args(args), expected);
            }
            Expr::Member { base, field } => return self.field_value(span, base, field),
            Expr::Access { base, key } => {
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                let base = self.owned(base, Some(Type::Entity), false);
                let Some(key) = self.world_key(key, true) else {
                    return self.bad(span);
                };
                let (owner, mutable) = match key {
                    Key::Component(owner) => (
                        owner,
                        !matches!(ast.declaration(owner).kind, Decl::Projection { .. }),
                    ),
                    Key::Pair { relation, .. } => (relation, true),
                };
                (
                    Type::Record(owner),
                    Place::Optional { mutable },
                    Operation::Access(base, key),
                )
            }
            Expr::Record { ty, fields } => {
                let ty = ty.map(|name| self.type_name(name)).or(expected);
                let Some(Type::Record(owner)) = ty else {
                    self.error("E305", span, "record initializer needs a record type");
                    return self.bad(span);
                };
                return self.record(span, owner, ast.values(fields));
            }
            Expr::Spawn { prefab, entries } => {
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                let prefab = if let Some(name) = prefab {
                    let Some(prefab) = self
                        .expect_decl(name, "a prefab", |kind| matches!(kind, Decl::Prefab { .. }))
                    else {
                        return self.bad(span);
                    };
                    Some(prefab)
                } else {
                    None
                };
                let entries = self.world_entries(ast.entries(entries));
                (
                    Type::Entity,
                    Place::Owned,
                    Operation::Spawn(prefab, entries),
                )
            }
            Expr::Changed(sources) => {
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                let values: Vec<_> = ast
                    .args(sources)
                    .iter()
                    .map(|&source| self.owned(source, None, false))
                    .collect();
                (
                    Type::Bool,
                    Place::Owned,
                    Operation::Changed(self.operands(values)),
                )
            }
            Expr::Pair { .. } => {
                self.error(
                    "E303",
                    span,
                    "a pair selector is valid only in a world command",
                );
                return self.bad(span);
            }
        };
        self.value(span, ty, place, op)
    }

    // The parser builds left-associated chains without recursion. Lower them
    // with the same bound on native stack use, even for very long chains.
    fn binary_spine(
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
            } else {
                result.filter(|ty| ty.is_numeric())
            };
            let right_value = if context.is_none() {
                self.context_from_right(left, right)
            } else {
                None
            };
            if let Some(id) = right_value {
                context = Some(self.get(id).ty).filter(|ty| ty.is_numeric());
            }
            self.binary_stack
                .push((span, op, right, context, right_value));
            let node = *self.ast.expression(left);
            if let Expr::Binary { op, left, right } = node.kind {
                frame = (node.span, op, left, right, context);
            } else {
                break self.owned(left, context, false);
            }
        };
        while self.binary_stack.len() > mark {
            let (span, op, right, _, lowered) = self.binary_stack.pop().unwrap();
            let left = self.get(value);
            let operand = left.ty;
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
                    Type::Bool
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
            let operation = if matches!(op, Binary::And | Binary::Or) {
                Operation::ShortCircuit {
                    left: value,
                    right,
                    evaluate_right_on: op == Binary::And,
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

    fn cast_spine(&mut self, span: Span, mut input: ExprId, ty: Name) -> ValueId {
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
            if (!actual.is_numeric() || !target.is_numeric())
                && actual != Type::Error
                && target != Type::Error
            {
                self.error("E305", span, "conversion needs numeric types");
            }
            value = self.value(span, target, Place::Owned, Operation::Cast(value));
        }
        value
    }

    fn number(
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

    pub(super) fn number_data(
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

    fn name_value(&mut self, name: Name) -> ValueId {
        if let Some(local) = self.scope.get(name.symbol) {
            let descriptor = self.hir.locals[local.index()];
            return self.value(
                name.span,
                descriptor.ty,
                descriptor.place,
                Operation::Local(local),
            );
        }
        if let Some(id) = self.find(name) {
            let (ty, place) = match self.ast.declaration(id).kind {
                Decl::Entity { .. } => {
                    if matches!(self.initial, Initial::Const | Initial::Function) {
                        self.world_read(name.span);
                    }
                    (Type::Entity, Place::Owned)
                }
                Decl::Global { mutable, .. } => {
                    if mutable && self.initial != Initial::Runtime {
                        self.world_read(name.span);
                    }
                    (
                        self.result(id),
                        Place::Addressable {
                            mutable,
                            alias: false,
                        },
                    )
                }
                Decl::Derive { .. } => {
                    if self.initial != Initial::Runtime {
                        self.world_read(name.span);
                    }
                    (self.result(id), Place::Owned)
                }
                _ => {
                    self.error("E303", name.span, "name does not denote a value");
                    return self.bad(name.span);
                }
            };
            return self.value(name.span, ty, place, Operation::Global(id));
        }
        self.error(
            "E302",
            name.span,
            format!("unknown name `{}`", self.spelling(name)),
        );
        self.bad(name.span)
    }

    fn field_value(&mut self, span: Span, base: ExprId, field: Name) -> ValueId {
        if let Expr::Name(name) = self.ast.expression(base).kind
            && self.scope.get(name.symbol).is_none()
        {
            if self.spelling(name) == "time" && matches!(self.spelling(field), "delta" | "elapsed")
            {
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                return self.value(
                    span,
                    Type::Duration,
                    Place::Owned,
                    Operation::Time {
                        elapsed: self.spelling(field) == "elapsed",
                    },
                );
            }
            if let Some(state) = self.find(name)
                && matches!(self.ast.declaration(state).kind, Decl::State { .. })
            {
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                if let Some(index) = self.variant(state, field) {
                    return self.value(
                        span,
                        Type::Bool,
                        Place::Owned,
                        Operation::Variant { state, index },
                    );
                }
                return self.bad(span);
            }
        }
        let base = self.expression(base, None);
        self.readable(base);
        let ty = self.get(base).ty;
        let place = self.get(base).place;
        if let Type::Record(owner) = ty
            && let Some(&index) = self.members.get(&(owner, field.symbol))
        {
            if self.hir.fields[index as usize].ty == Type::Error
                && matches!(self.ast.declaration(owner).kind, Decl::Projection { .. })
            {
                self.resolve_projection_field(FieldId(index));
            }
            let ty = self.hir.fields[index as usize].ty;
            let place = match place {
                Place::Addressable {
                    mutable,
                    alias: true,
                } if !matches!(ty, Type::Record(_)) => Place::Addressable {
                    mutable,
                    alias: false,
                },
                other => other,
            };
            return self.value(span, ty, place, Operation::Field(base, FieldId(index)));
        }
        if ty != Type::Error {
            self.error("E308", field.span, "unknown field on this value");
        }
        self.bad(span)
    }

    pub(super) fn variant(&mut self, state: DeclId, name: Name) -> Option<u32> {
        let index = self.members.get(&(state, name.symbol)).copied();
        if index.is_none() {
            self.error("E308", name.span, "unknown state variant");
        }
        index
    }

    fn context_from_right(&mut self, left: ExprId, right: ExprId) -> Option<ValueId> {
        let left_number = self.contextual_number(left)?;
        match self.contextual_number(right) {
            Some(Number::Integer) => None,
            Some(Number::Decimal) if left_number == Number::Decimal => None,
            _ => Some(self.owned(right, None, false)),
        }
    }

    fn contextual_number(&self, mut id: ExprId) -> Option<Number> {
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

    // A scale property accepts a vector or a scalar. Bind a runtime scalar
    // once, even when it comes from a function with observable effects.
    fn scale_argument(&mut self, span: Span, function: DeclId, arg: ExprId) -> ValueId {
        let scalar = Type::Float { bits: 32 };
        let vector = self.result(function);
        let value = self.expression(arg, Some(scalar));
        if self.get(value).ty == vector {
            return value;
        }
        self.readable(value);
        self.require(span, self.get(value).ty, scalar);
        let op = if self.initial == Initial::Runtime {
            if let Some(caller) = self.function {
                self.calls.push((caller, function, span));
            }
            Operation::Call(function, self.operands([value]))
        } else {
            let Type::Record(owner) = vector else {
                return self.bad(span);
            };
            let fields = self.hir.declarations[owner.index()].fields.clone();
            let start = self.hir.record_fields.len() as u32;
            self.hir
                .record_fields
                .extend(fields.map(|id| (FieldId(id), value)));
            Operation::Record(start..self.hir.record_fields.len() as u32)
        };
        self.value(span, vector, Place::Owned, op)
    }

    fn call(
        &mut self,
        span: Span,
        callee: ExprId,
        args: &[ExprId],
        expected: Option<Type>,
    ) -> ValueId {
        match self.ast.expression(callee).kind {
            Expr::Name(name) if self.scope.get(name.symbol).is_none() => {
                let spelling = self.spelling(name);
                if matches!(spelling, "print" | "println") {
                    return self.print_call(span, args, spelling == "println");
                }
                let builtin = match spelling {
                    "min" => Some(Builtin::Min),
                    "max" => Some(Builtin::Max),
                    "sqrt" => Some(Builtin::Sqrt),
                    "sin" => Some(Builtin::Sin),
                    "cos" => Some(Builtin::Cos),
                    "atan2" => Some(Builtin::Atan2),
                    "copy" => Some(Builtin::Copy),
                    _ => None,
                };
                if let Some(builtin) = builtin {
                    return self.builtin_call(span, builtin, args, expected);
                }
                if let Some(id) = self.expect_decl(name, "a function", |kind| {
                    matches!(kind, Decl::Function { .. })
                }) {
                    if self.spelling(name) == "__engine_uniform"
                        && self.ast.engine == Some(name.span)
                        && let [arg] = args
                    {
                        return self.scale_argument(span, id, *arg);
                    }
                    let id = match self.hir.primary_key_overload(self.spelling(name)) {
                        Some(primary) if args.len() == 1 => primary,
                        Some(_) if args.len() != 2 => {
                            self.error(
                                "E309",
                                span,
                                format!(
                                    "expected a key or a window and a key, got {} arguments",
                                    args.len()
                                ),
                            );
                            return self.bad(span);
                        }
                        _ => id,
                    };
                    if self.initial != Initial::Runtime
                        && !self.hir.declarations[id.index()].constant_function
                        && self
                            .hir
                            .engine
                            .as_ref()
                            .and_then(|engine| engine.math(id))
                            .is_none()
                    {
                        if self.initial == Initial::Function {
                            self.error(
                                "E311",
                                span,
                                "constant functions can only call other constant functions",
                            );
                        } else {
                            self.world_read(span);
                        }
                    }
                    if let Some(caller) = self.function {
                        self.calls.push((caller, id, span));
                    }
                    let ty = self.result(id);
                    let params = self.hir.declarations[id.index()].parameters.clone();
                    self.arity(span, args.len(), params.len());
                    let mut values = Vec::with_capacity(args.len());
                    for (arg, param) in args.iter().zip(params) {
                        let param = self.hir.locals[param as usize];
                        let value = match param.origin {
                            Origin::Parameter(PassMode::Value) => {
                                self.owned(*arg, Some(param.ty), true)
                            }
                            Origin::Parameter(mode) => {
                                let value = self.typed(*arg, Some(param.ty));
                                let actual = self.get(value);
                                if actual.ty != Type::Error
                                    && actual.place
                                        != (Place::Reference {
                                            mutable: matches!(mode, PassMode::Exclusive),
                                        })
                                {
                                    self.error(
                                        "E306",
                                        actual.span,
                                        "argument needs an explicit borrow matching the parameter",
                                    );
                                }
                                value
                            }
                            _ => unreachable!(),
                        };
                        values.push(value);
                    }
                    let args = self.operands(values);
                    return self.value(span, ty, Place::Owned, Operation::Call(id, args));
                }
            }
            Expr::Member { base, field } => match self.spelling(field) {
                "seconds" => {
                    self.arity(span, args.len(), 0);
                    return self.builtin_call(span, Builtin::Seconds, &[base], None);
                }
                "add" | "remove" => {
                    return self.command(span, base, self.spelling(field) == "add", args);
                }
                _ => self.error("E303", field.span, "unknown method"),
            },
            _ => self.error(
                "E303",
                self.ast.expression(callee).span,
                "expected a callable name",
            ),
        }
        self.bad(span)
    }

    pub(super) fn arity(&mut self, span: Span, count: usize, expected: usize) {
        if count != expected {
            self.error(
                "E309",
                span,
                format!("expected {expected} arguments, got {count}"),
            );
        }
    }

    fn print_call(&mut self, span: Span, args: &[ExprId], newline: bool) -> ValueId {
        self.arity(span, args.len(), 1);
        let [arg] = args else {
            return self.bad(span);
        };
        if self.initial != Initial::Runtime {
            self.error("E311", span, "output is forbidden in an initializer");
            return self.bad(span);
        }
        let input = self.typed(*arg, None);
        self.readable(input);
        let value = self.get(input);
        if !value.ty.is_formattable() && value.ty != Type::Error {
            self.error("E305", value.span, "this type cannot be printed");
        }
        self.value(
            span,
            Type::Unit,
            Place::Owned,
            Operation::Print { input, newline },
        )
    }

    fn builtin_call(
        &mut self,
        span: Span,
        op: Builtin,
        args: &[ExprId],
        expected: Option<Type>,
    ) -> ValueId {
        let count = if matches!(op, Builtin::Min | Builtin::Max | Builtin::Atan2) {
            2
        } else {
            1
        };
        self.arity(span, args.len(), count);
        let Some(&first) = args.first() else {
            return self.bad(span);
        };
        let mut lowered_right = None;
        let context = match op {
            Builtin::Seconds => Some(Type::Duration),
            Builtin::Sqrt | Builtin::Sin | Builtin::Cos | Builtin::Atan2 => expected
                .filter(|ty| matches!(ty, Type::Float { .. }))
                .or_else(|| self.contextual_number(first).map(|_| F64)),
            Builtin::Min | Builtin::Max => expected.filter(|ty| ty.is_numeric()).or_else(|| {
                lowered_right = args
                    .get(1)
                    .and_then(|&right| self.context_from_right(first, right));
                lowered_right
                    .map(|id| self.get(id).ty)
                    .filter(|ty| ty.is_numeric())
            }),
            Builtin::Copy => expected,
        };
        let left = self.owned(first, context, false);
        let ty = self.get(left).ty;
        if ty != Type::Error
            && match op {
                Builtin::Sqrt | Builtin::Sin | Builtin::Cos | Builtin::Atan2 => {
                    !matches!(ty, Type::Float { .. })
                }
                Builtin::Min | Builtin::Max => !ty.is_numeric(),
                _ => false,
            }
        {
            self.error("E305", span, "invalid operand type for numeric builtin");
        }
        let right = if let Some(id) = lowered_right {
            let value = self.get(id);
            self.require(value.span, value.ty, ty);
            Some(id)
        } else {
            args.get(1).map(|&arg| self.owned(arg, Some(ty), false))
        };
        let operands = self.operands([left].into_iter().chain(right));
        let ty = if matches!(op, Builtin::Seconds) {
            F64
        } else {
            ty
        };
        self.value(span, ty, Place::Owned, Operation::Builtin(op, operands))
    }

    pub(super) fn record(&mut self, span: Span, owner: DeclId, fields: &[ValueField]) -> ValueId {
        if matches!(self.ast.declaration(owner).kind, Decl::Projection { .. }) {
            self.error(
                "E305",
                span,
                "projection values cannot be constructed directly",
            );
            return self.bad(span);
        }
        let range = self.hir.declarations[owner.index()].fields.clone();
        let mut initialized = vec![false; range.len()];
        let mut values = Vec::with_capacity(range.len());
        let named = fields.first().is_some_and(|field| field.name.is_some());
        for (position, field) in fields.iter().enumerate() {
            let field_span = self.ast.expression(field.value).span;
            if named != field.name.is_some() {
                self.error("E313", field_span, "cannot mix positional and named fields");
                continue;
            }
            let index = if let Some(name) = field.name {
                self.members.get(&(owner, name.symbol)).copied()
            } else {
                range.clone().nth(position)
            };
            let Some(index) = index else {
                self.error(
                    "E308",
                    field.name.map_or(field_span, |name| name.span),
                    "unknown or excess initializer field",
                );
                continue;
            };
            let slot = &mut initialized[(index - range.start) as usize];
            if std::mem::replace(slot, true) {
                let previous = values
                    .iter()
                    .find(|&&(id, _)| id == FieldId(index))
                    .unwrap()
                    .1;
                self.duplicate(
                    field.name.map_or(field_span, |name| name.span),
                    self.get(previous).span,
                );
                continue;
            }
            let value = self.owned(field.value, Some(self.hir.fields[index as usize].ty), true);
            values.push((FieldId(index), value));
        }
        for (index, supplied) in range.zip(initialized) {
            if supplied {
                continue;
            }
            let field = &self.hir.fields[index as usize];
            if !field.has_default {
                self.diagnostics.push(
                    Diagnostic::new("E313", span, "missing initializer field")
                        .note(field.span, "field declared here"),
                );
                continue;
            }
            if matches!(self.initial, Initial::Runtime | Initial::Function) {
                self.runtime_defaults.push(FieldId(index));
            }
            let value = self.value(
                span,
                field.ty,
                Place::Owned,
                Operation::Default(FieldId(index)),
            );
            values.push((FieldId(index), value));
        }
        let start = self.hir.record_fields.len() as u32;
        self.hir.record_fields.extend(values);
        let op = Operation::Record(start..self.hir.record_fields.len() as u32);
        self.value(span, Type::Record(owner), Place::Owned, op)
    }
}
