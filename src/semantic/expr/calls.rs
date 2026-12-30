//! Function calls, overload resolution and arguments.
use super::*;

impl Checker<'_, '_> {
    /// Pass or store a value. A plain alias is copied implicitly, as for a
    /// numeric field, but a value that owns a string still needs `copy`.
    pub(super) fn pass_value(&mut self, arg: ValueId) -> ValueId {
        let (place, span, ty) = {
            let value = self.get(arg);
            (value.place, value.span, value.ty)
        };
        if !matches!(place, Place::Addressable { alias: true, .. }) {
            return arg;
        }
        // Text of a constant is never freed, so its copy allocates nothing.
        if self.owns_storage(ty) && !self.constant_place(arg) {
            self.error(
                "E306",
                span,
                "use copy to pass or store a value that owns a string or a buffer",
            );
        }
        let operands = self.operands([arg]);
        self.value(
            span,
            ty,
            Place::Owned,
            Operation::Builtin(Builtin::Copy, operands),
        )
    }

    pub(super) fn constant_place(&self, mut id: ValueId) -> bool {
        loop {
            match self.get(id).operation {
                Operation::Field(base, _) | Operation::Index { base, .. } => id = base,
                Operation::Global(global) => {
                    return matches!(
                        self.ast.declaration(global).kind,
                        Decl::Global { mutable: false, .. }
                    );
                }
                _ => return false,
            }
        }
    }

    // A scale property accepts a vector or a scalar. Bind a runtime scalar
    // once, even when it comes from a function with observable effects.
    fn scale_argument(&mut self, span: Span, function: DeclId, arg: ExprId) -> ValueId {
        let scalar = Type::Float { bits: 32 };
        let vector = self.result(function);
        // Only numbers and counters need the scalar type as context.
        let expected =
            (self.contextual_number(arg).is_some() || self.is_scalar(arg)).then_some(scalar);
        let value = self.expression(arg, expected);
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

    /// Lower an argument for a parameter of the given pass mode.
    pub(super) fn argument(&mut self, arg: ExprId, ty: Option<Type>, origin: Origin) -> ValueId {
        match origin {
            Origin::Parameter(PassMode::Value) => self.owned(arg, ty, true),
            Origin::Parameter(mode) => {
                let value = self.typed(arg, ty);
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
        }
    }

    /// Choose among functions of one name from the argument types. Other
    /// arguments are typed first, left to right, by the parameter type their
    /// remaining candidates share. Number literals follow: an expected result
    /// type narrows the candidates, then a literal takes the only numeric type
    /// left, or the type of the first declaration left.
    fn overloaded(
        &mut self,
        span: Span,
        name: Name,
        args: &[ExprId],
        result: Option<Type>,
    ) -> Option<(DeclId, Vec<ValueId>)> {
        let set = self.overloads[&name.symbol].clone();
        let mut candidates: Vec<(DeclId, Vec<(Type, Origin)>)> = set
            .iter()
            .map(|&id| (id, self.signature(id)))
            .filter(|(_, params)| params.len() == args.len())
            .collect();
        if candidates.is_empty() {
            let spelling = self.spelling(name).to_owned();
            self.error(
                "E309",
                span,
                format!("no function {spelling} takes {} arguments", args.len()),
            );
            return None;
        }
        // `&x` and `&mut x` say how they are passed before their type is known.
        for (index, &arg) in args.iter().enumerate() {
            let Expr::Unary { op, .. } = self.ast.expression(arg).kind else {
                continue;
            };
            let mode = match op {
                Unary::Borrow => PassMode::Shared,
                Unary::BorrowMut => PassMode::Exclusive,
                _ => continue,
            };
            let borrowed = |params: &[(Type, Origin)]| matches!(params[index].1, Origin::Parameter(passed) if passed == mode);
            if candidates.iter().any(|(_, params)| borrowed(params)) {
                candidates.retain(|(_, params)| borrowed(params));
            }
        }
        // Literals have no effects, so they are typed after the other
        // arguments have narrowed the candidates.
        let mut values = vec![None; args.len()];
        let literal: Vec<bool> = args
            .iter()
            .map(|&arg| self.contextual_number(arg).is_some())
            .collect();
        for pass in [false, true] {
            if pass
                && let Some(result) = result
                && candidates.iter().any(|(id, _)| self.result(*id) == result)
            {
                candidates.retain(|(id, _)| self.result(*id) == result);
            }
            for (index, &arg) in args.iter().enumerate() {
                if literal[index] != pass {
                    continue;
                }
                let first = candidates[0].1[index];
                let shared = |candidates: &[(DeclId, Vec<(Type, Origin)>)],
                              pick: fn(&(Type, Origin)) -> bool| {
                    candidates
                        .iter()
                        .map(|(_, params)| params[index])
                        .filter(pick)
                        .try_fold(None::<Type>, |found, (ty, _)| match found {
                            Some(other) if other != ty => Err(()),
                            _ => Ok(Some(ty)),
                        })
                        .ok()
                        .flatten()
                };
                let mut expected = shared(&candidates, |_| true);
                if expected.is_none() && pass {
                    // Otherwise the first declaration decides.
                    expected = shared(&candidates, |(ty, _)| ty.is_numeric()).or(Some(first.0));
                }
                let mode = |origin: Origin| match origin {
                    Origin::Parameter(PassMode::Value) => 0,
                    Origin::Parameter(PassMode::Exclusive) => 2,
                    _ => 1,
                };
                let same_mode = candidates
                    .iter()
                    .all(|(_, params)| mode(params[index].1) == mode(first.1));
                let origin = if same_mode {
                    first.1
                } else {
                    Origin::Parameter(PassMode::Value)
                };
                let value = self.argument(arg, expected, origin);
                let actual = self.get(value).ty;
                if actual == Type::Error {
                    return None;
                }
                candidates.retain(|(_, params)| params[index].0 == actual);
                if candidates.is_empty() {
                    let spelling = self.spelling(name).to_owned();
                    let label = self.type_label(actual).into_owned();
                    self.error(
                        "E309",
                        self.get(value).span,
                        format!("no function {spelling} takes {label} at this position"),
                    );
                    return None;
                }
                values[index] = Some(value);
            }
        }
        let values: Vec<ValueId> = values.into_iter().map(Option::unwrap).collect();
        if candidates.len() > 1 {
            self.error("E309", span, "this call matches several functions");
            return None;
        }
        Some((candidates[0].0, values))
    }

    pub(super) fn call(
        &mut self,
        span: Span,
        callee: ExprId,
        args: &[ExprId],
        expected: Option<Type>,
    ) -> ValueId {
        match self.ast.expression(callee).kind {
            Expr::Member { base, field }
                if self.spelling(field) == "index"
                    && let Expr::Name(name) = self.ast.expression(base).kind
                    && self.scope.get(name.symbol).is_none()
                    && let Some(id) = self.find(name)
                    && let Some(query) = self.hir.declarations[id.index()].query
                    && self.hir.query_locals.contains_key(&query.index()) =>
            {
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                self.arity(span, args.len(), 1);
                let Some(&arg) = args.first() else {
                    return self.bad(span);
                };
                let entity = self.owned(arg, Some(Type::Entity), false);
                return self.value(
                    span,
                    U32,
                    Place::Owned,
                    Operation::QueryIndex { query, entity },
                );
            }
            Expr::Member { base, field }
                if self.spelling(field) == "nth"
                    && let Expr::Name(name) = self.ast.expression(base).kind
                    && self.scope.get(name.symbol).is_none()
                    && let Some(id) = self.find(name)
                    && matches!(self.ast.declaration(id).kind, Decl::Query { .. }) =>
            {
                self.arity(span, args.len(), 1);
                let Some(&index) = args.first() else {
                    return self.bad(span);
                };
                return self.query_rows(span, field, id, Some(index));
            }
            Expr::Member { base, field }
                if let Expr::Name(name) = self.ast.expression(base).kind
                    && self.scope.get(name.symbol).is_none()
                    && let Some(id) = self.find(name)
                    && matches!(
                        self.hir.declarations[id.index()].result,
                        Some(Type::Buffer(_))
                    ) =>
            {
                return self.buffer_call(span, base, field, args);
            }
            Expr::Member { base, field }
                if matches!(self.place_type(base), Some(Type::Buffer(_)))
                    || matches!(
                        self.spelling(field),
                        "push" | "clear" | "truncate" | "reserve" | "checked_end"
                    ) && matches!(self.ast.expression(base).kind, Expr::Member { .. }) =>
            {
                return self.buffer_call(span, base, field, args);
            }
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
                    // A program can have its own.
                    "tan" if self.find(name).is_none() => Some(Builtin::Tan),
                    "atan2" => Some(Builtin::Atan2),
                    "copy" => Some(Builtin::Copy),
                    "abs" => Some(Builtin::Abs),
                    "floor" => Some(Builtin::Floor),
                    "fract" => Some(Builtin::Fract),
                    "hash" => Some(Builtin::Hash),
                    "__stir" => Some(Builtin::Stir),
                    "__chosen" => Some(Builtin::Chosen),
                    "rand01" => Some(Builtin::Rand01),
                    "trailing_zeros" => Some(Builtin::TrailingZeros),
                    "leading_zeros" => Some(Builtin::LeadingZeros),
                    "count_ones" => Some(Builtin::CountOnes),
                    _ => None,
                };
                if matches!(spelling, "f32x4" | "f32x8") {
                    let lanes = if spelling == "f32x4" { 4 } else { 8 };
                    return self.simd_call(span, lanes, args);
                }
                if spelling == "clamp" {
                    return self.clamp_call(span, args, expected);
                }
                if spelling == "fma" {
                    return self.ternary_float_call(span, Builtin::Fma, args, expected);
                }
                let has_decl = self.symbols[name.symbol.index()].is_some()
                    || self.overloads.contains_key(&name.symbol);
                if spelling == "select" && !has_decl {
                    return self.ternary_float_call(span, Builtin::Select, args, expected);
                }
                if let Some(builtin) = builtin {
                    return self.builtin_call(span, builtin, args, expected);
                }
                let mut chosen = None;
                let id = if self.overloads.contains_key(&name.symbol) {
                    let Some((id, values)) = self.overloaded(span, name, args, expected) else {
                        return self.bad(span);
                    };
                    chosen = Some(values);
                    Some(id)
                } else {
                    self.expect_decl(name, "a function", |kind| {
                        matches!(kind, Decl::Function { .. })
                    })
                };
                if let Some(id) = id {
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
                    let values = match chosen {
                        Some(values) => values,
                        None => {
                            let params = self.hir.declarations[id.index()].parameters.clone();
                            self.arity(span, args.len(), params.len());
                            let mut values = Vec::with_capacity(args.len());
                            for (arg, param) in args.iter().zip(params) {
                                let param = self.hir.locals[param as usize];
                                if self.ast.ui.is_some()
                                    && self.spelling(name) == "percent"
                                    && id.index() >= self.ast.engine_start
                                {
                                    let hint = self.contextual_number(*arg).map(|_| param.ty);
                                    let value = self.owned(*arg, hint, true);
                                    let actual = self.get(value).ty;
                                    if actual.is_numeric() && actual != param.ty {
                                        values.push(self.value(
                                            span,
                                            param.ty,
                                            Place::Owned,
                                            Operation::Cast(value),
                                        ));
                                    } else {
                                        self.require(span, actual, param.ty);
                                        values.push(value);
                                    }
                                } else {
                                    values.push(self.argument(*arg, Some(param.ty), param.origin));
                                }
                            }
                            values
                        }
                    };
                    let args = self.operands(values);
                    return self.value(span, ty, Place::Owned, Operation::Call(id, args));
                }
            }
            Expr::Member { base, field }
                if self.spelling(field) == "since"
                    && let Expr::Name(clock) = self.ast.expression(base).kind
                    && self.spelling(clock) == "time"
                    && self.scope.get(clock.symbol).is_none() =>
            {
                self.arity(span, args.len(), 1);
                let target = args.first().and_then(|&arg| {
                    match self.ast.expression(arg).kind {
                    Expr::Name(name) => self.expect_decl(
                        name,
                        "a periodic system or phase",
                        |kind| {
                            matches!(kind, Decl::System { schedule, .. } if schedule.cadence.is_some())
                                || matches!(kind, Decl::Phase { cadence: Some(_), .. })
                        },
                    ),
                    _ => {
                        self.error(
                            "E305",
                            span,
                            "time.since takes a periodic system or phase name",
                        );
                        None
                    }
                }
                });
                let Some(target) = target else {
                    return self.bad(span);
                };
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                return self.value(
                    span,
                    Type::Duration,
                    Place::Owned,
                    Operation::Time {
                        elapsed: true,
                        since: Some(target),
                    },
                );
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

    pub(in super::super) fn arity(&mut self, span: Span, count: usize, expected: usize) {
        if count != expected {
            self.error(
                "E309",
                span,
                format!("expected {expected} arguments, got {count}"),
            );
        }
    }

    /// `Q.count` reads the hidden counter its statement filled first.
    pub(super) fn query_rows(
        &mut self,
        span: Span,
        field: Name,
        id: DeclId,
        index: Option<ExprId>,
    ) -> ValueId {
        if self.initial != Initial::Runtime {
            self.world_read(span);
            return self.bad(span);
        }
        let Some(query) = self.hir.declarations[id.index()].query else {
            return self.bad(span);
        };
        if !self.dense_query_domain(query) {
            self.error(
                "E305",
                field.span,
                "this operation requires a query without changed, relation or projection terms",
            );
            return self.bad(span);
        }
        let index = index.map(|index| self.owned(index, Some(U32), false));
        let ty = if index.is_some() { Type::Entity } else { U32 };
        self.value(
            span,
            ty,
            Place::Owned,
            Operation::QueryRows { query, index },
        )
    }

    pub(in super::super) fn dense_query_domain(&self, query: QueryId) -> bool {
        let info = &self.hir.queries[query.index()];
        !info.changed
            && self.hir.terms[info.terms.start as usize..info.terms.end as usize]
                .iter()
                .all(|term| match term.selector {
                    Match::Pair { .. } => false,
                    Match::Component(id) => {
                        !matches!(self.ast.declaration(id).kind, Decl::Projection { .. })
                    }
                    Match::Source => true,
                })
    }
}
