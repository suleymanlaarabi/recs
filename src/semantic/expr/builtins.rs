//! Calls to functions the compiler implements.
use super::*;

impl Checker<'_, '_> {
    /// The callee can change the length of a buffer lent with `&mut`.
    pub(super) fn lend_buffer(&mut self, span: Span, base: ValueId) {
        if !matches!(
            self.get(base).place,
            Place::Addressable { mutable: true, .. }
        ) {
            self.error("E306", span, "expected a mutable place");
        }
        if self.parallel_depth > 0 {
            self.error(
                "E315",
                span,
                "buffer structural mutation is forbidden inside a parallel for loop",
            );
        }
        self.not_iterated(span, base);
    }

    fn not_iterated(&mut self, span: Span, base: ValueId) {
        if self
            .iterated
            .iter()
            .any(|&other| self.same_place(base, other))
        {
            self.error(
                "E320",
                span,
                "a loop goes through this buffer: change its length after the loop",
            );
        }
    }

    pub(super) fn buffer_call(
        &mut self,
        span: Span,
        base: ExprId,
        field: Name,
        args: &[ExprId],
    ) -> ValueId {
        use ir::BufferOp;
        let base = self.expression(base, None);
        let Type::Buffer(shape) = self.get(base).ty else {
            let span = self.get(base).span;
            if self.get(base).ty != Type::Error {
                self.error("E308", field.span, "only a buffer has this method");
            }
            return self.bad(span);
        };
        let element = self.hir.arrays[shape.index()].element;
        let op = match self.spelling(field) {
            "append" => BufferOp::Append,
            "checked_end" => BufferOp::CheckedEnd,
            "clear" => BufferOp::Clear,
            "insert" => BufferOp::Insert,
            "push" => BufferOp::Push,
            "remove" => BufferOp::Remove,
            "reserve" => BufferOp::Reserve,
            "swap_remove" => BufferOp::SwapRemove,
            "truncate" => BufferOp::Truncate,
            _ => {
                self.error("E308", field.span, "unknown buffer method");
                return self.bad(span);
            }
        };
        let types = op.arguments(shape, element);
        if op.writes()
            && !matches!(
                self.get(base).place,
                Place::Addressable { mutable: true, .. }
            )
        {
            self.error("E306", self.get(base).span, "expected a mutable place");
        }
        if !op.writes() && !self.stored_buffer(base) {
            return self.bad(span);
        }
        if self.parallel_depth > 0 && op.writes() {
            self.error(
                "E315",
                field.span,
                "buffer structural mutation is forbidden inside a parallel for loop",
            );
        }
        if op.writes() {
            self.not_iterated(span, base);
        }
        self.arity(span, args.len(), types.iter().flatten().count());
        let mut arguments = [None; 2];
        for (index, (&argument, ty)) in args.iter().zip(types.into_iter().flatten()).enumerate() {
            arguments[index] = Some(if op == BufferOp::Append {
                self.argument(argument, Some(ty), Origin::Parameter(PassMode::Shared))
            } else {
                self.owned(argument, Some(ty), true)
            });
        }
        self.value(
            span,
            if op.writes() { Type::Unit } else { U32 },
            Place::Owned,
            Operation::Buffer {
                base,
                op,
                arguments,
            },
        )
    }

    pub(super) fn print_call(&mut self, span: Span, args: &[ExprId], newline: bool) -> ValueId {
        self.arity(span, args.len(), 1);
        let [arg] = args else {
            return self.bad(span);
        };
        if self.parallel_depth > 0 {
            self.error(
                "E315",
                span,
                "output is forbidden inside a parallel for loop",
            );
            return self.bad(span);
        }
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

    pub(super) fn clamp_call(
        &mut self,
        span: Span,
        args: &[ExprId],
        expected: Option<Type>,
    ) -> ValueId {
        self.arity(span, args.len(), 3);
        let [value, low, high] = args else {
            return self.bad(span);
        };
        let context = expected.filter(|ty| ty.is_numeric()).or_else(|| {
            [*low, *high]
                .into_iter()
                .find_map(|bound| self.context_from_right(*value, bound))
                .map(|id| self.get(id).ty)
                .filter(|ty| ty.is_numeric())
        });
        let value = self.owned(*value, context, false);
        let ty = self.get(value).ty;
        if ty != Type::Error && !ty.is_numeric() && !ty.is_simd() {
            self.error("E305", span, "invalid operand type for numeric builtin");
        }
        let low = self.owned(*low, Some(ty), false);
        let high = self.owned(*high, Some(ty), false);
        for bound in [low, high] {
            let bound = self.get(bound);
            self.require(bound.span, bound.ty, ty);
        }
        let operands = self.operands([value, low, high]);
        self.value(
            span,
            ty,
            Place::Owned,
            Operation::Builtin(Builtin::Clamp, operands),
        )
    }

    pub(super) fn simd_call(&mut self, span: Span, lanes: u8, args: &[ExprId]) -> ValueId {
        if args.len() != 1 && args.len() != usize::from(lanes) {
            self.error(
                "E305",
                span,
                format!("f32x{lanes} expects 1 splat argument or {lanes} lane arguments"),
            );
            return self.bad(span);
        }
        let f32_ty = Type::Float { bits: 32 };
        let mut values = Vec::with_capacity(args.len());
        for &arg in args {
            let id = self.owned(arg, Some(f32_ty), false);
            let value = self.get(id);
            self.require(value.span, value.ty, f32_ty);
            values.push(id);
        }
        let operands = self.operands(values);
        self.value(
            span,
            Type::Simd { lanes },
            Place::Owned,
            Operation::Simd(operands),
        )
    }

    pub(super) fn ternary_float_call(
        &mut self,
        span: Span,
        op: Builtin,
        args: &[ExprId],
        expected: Option<Type>,
    ) -> ValueId {
        self.arity(span, args.len(), 3);
        let [a, b, c] = args else {
            return self.bad(span);
        };
        let context = expected
            .filter(|ty| ty.is_float_like())
            .or_else(|| self.contextual_number(*a).map(|_| F64));
        let first = self.owned(*a, context, false);
        let ty = self.get(first).ty;
        if ty != Type::Error && !ty.is_float_like() {
            self.error(
                "E305",
                span,
                "invalid operand type for floating-point builtin",
            );
        }
        let second = self.owned(*b, Some(ty), false);
        let third = self.owned(*c, Some(ty), false);
        for item in [second, third] {
            let v = self.get(item);
            self.require(v.span, v.ty, ty);
        }
        let operands = self.operands([first, second, third]);
        self.value(span, ty, Place::Owned, Operation::Builtin(op, operands))
    }

    pub(super) fn builtin_call(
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
            Builtin::Sqrt | Builtin::Floor | Builtin::Fract => expected
                .filter(|ty| ty.is_float_like())
                .or_else(|| self.contextual_number(first).map(|_| F64)),
            Builtin::Sin | Builtin::Cos | Builtin::Tan | Builtin::Atan2 => expected
                .filter(|ty| matches!(ty, Type::Float { .. }))
                .or_else(|| self.contextual_number(first).map(|_| F64)),
            Builtin::Abs => expected.filter(|ty| ty.is_numeric() || ty.is_simd()),
            Builtin::Hash => self.contextual_number(first).map(|_| U32),
            Builtin::Rand01 | Builtin::Stir | Builtin::Chosen => Some(U32),
            Builtin::TrailingZeros | Builtin::LeadingZeros | Builtin::CountOnes => None,
            Builtin::Clamp | Builtin::Fma | Builtin::Select => {
                unreachable!("ternary builtins are handled separately")
            }
            Builtin::Min | Builtin::Max => expected
                .filter(|ty| ty.is_numeric() || ty.is_simd())
                .or_else(|| {
                    lowered_right = args
                        .get(1)
                        .and_then(|&right| self.context_from_right(first, right));
                    lowered_right
                        .map(|id| self.get(id).ty)
                        .filter(|ty| ty.is_numeric() || ty.is_simd())
                }),
            Builtin::Copy => expected,
        };
        let left = self.owned(first, context, false);
        let ty = self.get(left).ty;
        if ty != Type::Error
            && match op {
                Builtin::Sqrt | Builtin::Floor | Builtin::Fract => !ty.is_float_like(),
                Builtin::Sin | Builtin::Cos | Builtin::Tan | Builtin::Atan2 => {
                    !matches!(ty, Type::Float { .. })
                }
                Builtin::Min | Builtin::Max | Builtin::Abs => !ty.is_numeric() && !ty.is_simd(),
                Builtin::Hash => ty != U32 && ty != Type::Entity,
                Builtin::Rand01 | Builtin::Stir | Builtin::Chosen => ty != U32,
                Builtin::TrailingZeros | Builtin::LeadingZeros | Builtin::CountOnes => {
                    !ty.is_integer()
                }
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
        let ty = match op {
            Builtin::Seconds => F64,
            Builtin::Hash
            | Builtin::Stir
            | Builtin::Chosen
            | Builtin::TrailingZeros
            | Builtin::LeadingZeros
            | Builtin::CountOnes => U32,
            Builtin::Rand01 => Type::Float { bits: 32 },
            _ => ty,
        };
        self.value(span, ty, Place::Owned, Operation::Builtin(op, operands))
    }

    /// The size or a corner of a mesh, as a `Vec3`.
    pub(super) fn extent(&mut self, span: Span, index: u32) -> ValueId {
        let extent = &self.ast.extents[index as usize];
        // The type of a scale is a `Vec3`.
        let field = |hir: &Hir, id: DeclId, index| {
            let fields = &hir.declarations[id.index()].fields;
            hir.fields[(fields.start + index) as usize].ty
        };
        let vector = self
            .hir
            .engine
            .as_ref()
            .and_then(|engine| engine.transform)
            .and_then(|transform| {
                self.resolve(transform);
                match field(&self.hir, transform, 0) {
                    Type::Record(vector) => Some(vector),
                    _ => None,
                }
            });
        let Some(vector) = vector else {
            return self.bad(span);
        };
        if self.placing {
            let value = self.value(span, Type::Record(vector), Place::Owned, Operation::Error);
            self.extents.insert(value, index);
            return value;
        }
        // The mesh is built outside functions: a local cannot shape it.
        let mut names = Vec::new();
        self.ast
            .names_in(extent.args.iter().map(|arg| arg.value), &mut names);
        let local = names
            .iter()
            .any(|name| self.scope.get(name.symbol).is_some());
        let Some(value) = extent.value.filter(|_| !local) else {
            self.diagnostics.push(
                extent
                    .fault
                    .as_deref()
                    .filter(|_| !local)
                    .cloned()
                    .unwrap_or_else(|| {
                        Diagnostic::new("E209", span, "the size of a mesh needs constant arguments")
                    }),
            );
            return self.bad(span);
        };
        let first = self.hir.declarations[vector.index()].fields.start;
        let ty = Type::Float { bits: 32 };
        let values =
            value.map(|v| self.value(span, ty, Place::Owned, Operation::Literal(Constant::F32(v))));
        let start = self.hir.record_fields.len() as u32;
        let fields = (first..).map(FieldId).zip(values);
        self.hir.record_fields.extend(fields);
        let op = Operation::Record(start..start + 3);
        self.value(span, Type::Record(vector), Place::Owned, op)
    }
}
