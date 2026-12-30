use super::numeric::{literal, number_type};
use super::*;

impl Checker<'_, '_> {
    /// Embed the file named by a path literal once.
    fn asset(&mut self, span: Span, parts: List<StringPart>, ty: Type) -> Result<u32, String> {
        let name = self.type_label(ty).into_owned();
        let kind = match ty {
            Type::AudioClip => "audio clip",
            Type::AvatarModel => "avatar model",
            Type::MeshFile => "mesh file",
            Type::Texture => "texture",
            _ => "animation clip",
        };
        let mut path = String::new();
        for part in self.ast.parts(parts) {
            let text = part
                .text(self.source)
                .ok_or_else(|| format!("{name} requires a path literal without interpolation"))?;
            path.push_str(&text);
        }
        if path.is_empty() {
            return Err(format!("{name} requires a nonempty path"));
        }
        // One shape of a model: `body.glb#Hair`.
        let shape = match path.rfind(".glb#") {
            Some(at) if ty == Type::MeshFile => {
                let shape = path.split_off(at + 4);
                Some(shape[1..].to_owned())
            }
            _ => None,
        };
        let base = self.source.path_at(span.start as usize);
        let resolved = base
            .parent()
            .unwrap_or(std::path::Path::new(""))
            .join(&path)
            .canonicalize()
            .map_err(|error| format!("cannot resolve {kind} `{path}`: {error}"))?;
        if let Some(&id) = self.asset_paths.get(&(ty, resolved.clone(), shape.clone())) {
            return Ok(id);
        }
        let context = |error| format!("{kind} `{path}`: {error}");
        let id = match ty {
            Type::AudioClip => {
                let clip = audio::Clip::load(&resolved).map_err(context)?;
                self.clip_samples = self
                    .clip_samples
                    .checked_add(clip.frames * clip.channels)
                    .ok_or("compiled audio clips exceed the sample budget")?;
                self.hir.audio_clips.push(clip);
                self.hir.audio_clips.len()
            }
            Type::AvatarModel => {
                let model = avatar::model(&resolved).map_err(context)?;
                self.hir.avatar_models.push(model);
                self.hir.avatar_models.len()
            }
            Type::MeshFile => {
                let mesh = gltf::load(&resolved, shape.as_deref()).map_err(context)?;
                self.hir.mesh_files.push(mesh);
                self.hir.mesh_files.len()
            }
            Type::Texture => {
                let picture = texture::load(&resolved).map_err(context)?;
                self.hir.textures.push(picture);
                self.hir.textures.len()
            }
            _ => {
                let clip = avatar::animation(&resolved).map_err(context)?;
                self.hir.animation_clips.push(clip);
                self.hir.animation_clips.len()
            }
        } as u32
            - 1;
        self.asset_paths.insert((ty, resolved, shape), id);
        Ok(id)
    }

    pub(super) fn typed(&mut self, id: ExprId, expected: Option<Type>) -> ValueId {
        let length = matches!(expected, Some(Type::Record(owner)) if self.hir.engine.as_ref().is_some_and(|e|e.ui_length==Some(owner)));
        let scalar = Type::Float { bits: 32 };
        let hint = if length && self.contextual_number(id).is_some() {
            Some(scalar)
        } else {
            expected
        };
        let result = self.expression(id, hint);
        let value = self.get(result);
        if let Some(Type::Record(owner)) = expected
            && let Some(engine) = self.hir.engine.as_ref()
        {
            let convert = if length && value.ty.is_numeric() {
                engine.pixels
            } else if Some(owner) == engine.ui_paint
                && engine.color.map(Type::Record) == Some(value.ty)
            {
                engine.paint
            } else {
                None
            };
            if let Some(function) = convert {
                let (span, ty) = (value.span, value.ty);
                self.readable(result);
                let arg = if length && ty != scalar {
                    self.value(span, scalar, Place::Owned, Operation::Cast(result))
                } else {
                    self.pass_value(result)
                };
                if let Some(caller) = self.function {
                    self.calls.push((caller, function, span));
                }
                let args = self.operands([arg]);
                return self.value(
                    span,
                    Type::Record(owner),
                    Place::Owned,
                    Operation::Call(function, args),
                );
            }
        }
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
        self.check_owned(result);
        if explicit_copy {
            return self.pass_value(result);
        }
        result
    }

    pub(super) fn check_owned(&mut self, result: ValueId) {
        let value = self.get(result);
        if matches!(value.ty, Type::Buffer(_)) {
            self.error("E306", value.span, "a buffer cannot be copied or moved");
            return;
        }
        if self.initial != Initial::Const
            && matches!(value.ty, Type::Array(_))
            && self.owns_storage(value.ty)
        {
            self.error(
                "E306",
                value.span,
                "a table of text cannot be copied: read one of its items",
            );
            return;
        }
        match value.place {
            Place::Reference { .. } => self.error(
                "E306",
                value.span,
                "a reference cannot be stored or returned",
            ),
            Place::Optional { .. } => {
                self.error("E306", value.span, "use if let to access an optional value")
            }
            _ => {}
        }
    }

    pub(super) fn readable(&mut self, id: ValueId) {
        let value = self.get(id);
        if matches!(
            value.place,
            Place::Optional { .. } | Place::Reference { .. }
        ) {
            self.diagnostics.push(
                Diagnostic::new("E306", value.span, "expected a present value")
                    .help("the entity may lack it: `if let x = id[Comp] { x.field = ...; }` to write, `id[Comp].field ?? 0` to read"),
            );
        }
    }

    /// Reading a buffer needs an owner that lives through the read.
    fn stored_buffer(&mut self, id: ValueId) -> bool {
        let value = self.get(id);
        let stored = value.place != Place::Owned;
        if !stored {
            self.error(
                "E306",
                value.span,
                "this value ends before its buffer is read: bind it with let first",
            );
        }
        stored
    }

    pub(super) fn writable(&mut self, id: ValueId) {
        let value = self.get(id);
        if value.ty != Type::Error
            && (matches!(value.ty, Type::Buffer(_))
                || !matches!(value.place, Place::Addressable { mutable: true, .. }))
        {
            self.error("E306", value.span, "expected a mutable place");
            return;
        }
        if self.parallel_depth > 0 && value.ty != Type::Error {
            let span = value.span;
            let mut cur = id;
            let mut indexed_buffer = false;
            let mut own_element = false;
            loop {
                match self.hir.values[cur.index()].operation {
                    Operation::Field(base, _) => cur = base,
                    Operation::Index { base, index, .. } => {
                        if matches!(self.hir.values[base.index()].ty, Type::Buffer(_)) {
                            indexed_buffer = true;
                            own_element = matches!(self.hir.values[index.index()].operation,
                                Operation::Local(local) if Some(local) == self.parallel_index);
                        }
                        cur = base;
                    }
                    Operation::Local(local) => {
                        if local.index() < self.parallel_local_floor && !own_element {
                            self.error(
                                "E315",
                                span,
                                if indexed_buffer {
                                    "a parallel for loop writes a component buffer only at its own index"
                                } else {
                                    "cannot mutate an outer local variable inside a parallel for loop"
                                },
                            );
                        }
                        break;
                    }
                    Operation::Global(_) => {
                        if !indexed_buffer {
                            self.error(
                                "E315",
                                span,
                                "cannot mutate a non-indexed global inside a parallel for loop",
                            );
                        }
                        break;
                    }
                    _ => {
                        self.error(
                            "E315",
                            span,
                            "cannot mutate this place inside a parallel for loop",
                        );
                        break;
                    }
                }
            }
        }
    }

    pub(super) fn expression(&mut self, id: ExprId, expected: Option<Type>) -> ValueId {
        let node = *self.ast.expression(id);
        if self.depth >= 384 {
            self.error("E315", node.span, "semantic nesting limit exceeded");
            return self.bad(node.span);
        }
        self.depth += 1;
        let result = if matches!(node.kind, Expr::Search(_)) || self.searches.contains_key(&id) {
            self.search_value(id)
        } else {
            self.expression_inner(node, expected)
        };
        self.depth -= 1;
        result
    }

    /// Lower a `match` expression to a chain of selections. Each test reads
    /// the scrutinee again; it is a path without effects, so every read
    /// observes the same value. The last reachable arm needs no test.
    fn match_value(
        &mut self,
        span: Span,
        scrutinee: ExprId,
        arms: List<ValueArm>,
        expected: Option<Type>,
    ) -> ValueId {
        if !self.pure_place(scrutinee) {
            self.error(
                "E346",
                self.ast.expression(scrutinee).span,
                "a match value needs a plain variable, field or global; bind it with let first",
            );
        }
        let first = self.scrutinee(scrutinee);
        let ty = self.get(first).ty;
        let arms = self.ast.value_arms(arms).to_vec();
        if arms.is_empty() {
            self.error("E346", span, "a match value needs at least one arm");
            return self.bad(span);
        }
        let (tests, _, _) = self.match_patterns(
            span,
            ty,
            false,
            arms.iter().map(|arm| (arm.span, arm.patterns)),
        );
        let cut = tests
            .iter()
            .position(|(_, unconditional)| *unconditional)
            .unwrap_or(tests.len() - 1);
        let mut result_type = expected;
        let mut values = Vec::with_capacity(cut + 1);
        for arm in &arms[..=cut] {
            let value = self.owned(arm.value, result_type, true);
            result_type = result_type.or(Some(self.get(value).ty));
            values.push(value);
        }
        let result_type = result_type.unwrap_or(Type::Error);
        let mut first = Some(first);
        let mut conditions = Vec::with_capacity(cut);
        for (patterns, _) in &tests[..cut] {
            let mut condition = None;
            for &pattern in patterns {
                let read = match first.take() {
                    Some(read) => read,
                    None => self.scrutinee(scrutinee),
                };
                let pattern_span = self.get(pattern).span;
                let equal = self.value(
                    pattern_span,
                    Type::Bool,
                    Place::Owned,
                    Operation::Binary(Binary::Equal, read, pattern),
                );
                condition = Some(match condition {
                    None => equal,
                    Some(left) => self.value(
                        pattern_span,
                        Type::Bool,
                        Place::Owned,
                        Operation::ShortCircuit {
                            left,
                            right: equal,
                            evaluate_right_on: false,
                            otherwise: None,
                        },
                    ),
                });
            }
            conditions.push(condition);
        }
        let mut result = values[cut];
        for index in (0..cut).rev() {
            let Some(condition) = conditions[index] else {
                continue;
            };
            result = self.value(
                arms[index].span,
                result_type,
                Place::Owned,
                Operation::ShortCircuit {
                    left: condition,
                    right: values[index],
                    evaluate_right_on: true,
                    otherwise: Some(result),
                },
            );
        }
        result
    }

    fn expression_inner(&mut self, node: Node<Expr>, expected: Option<Type>) -> ValueId {
        let span = node.span;
        let ast = self.ast;
        let (ty, place, op) = match node.kind {
            Expr::Name(name) => {
                if let Some(Type::Enum(owner)) = expected
                    && self.ast.ui.is_some()
                    && owner.index() >= self.ast.engine_start
                    && let Some(&index) = self.members.get(&(owner, name.symbol))
                {
                    return self.value(
                        span,
                        Type::Enum(owner),
                        Place::Owned,
                        Operation::Literal(Constant::Int(index.into())),
                    );
                }
                let value = self.name_value(name);
                if let Some(float @ Type::Float { .. }) = expected
                    && self.counts(name)
                {
                    return self.value(span, float, Place::Owned, Operation::Cast(value));
                }
                return value;
            }
            Expr::Group(inner) => return self.expression(inner, expected),
            Expr::Match { scrutinee, arms } => {
                return self.match_value(span, scrutinee, arms, expected);
            }
            Expr::If {
                condition,
                then,
                otherwise,
            } => {
                let left = self.owned(condition, Some(Type::Bool), false);
                // `if a { 0 } else { speed }`: the other branch types the number.
                let typed = expected.is_none()
                    && match (
                        self.contextual_number(then),
                        self.contextual_number(otherwise),
                    ) {
                        (Some(_), None) => true,
                        (Some(Number::Decimal), _) | (None, _) => false,
                        (_, other) => other == Some(Number::Decimal),
                    };
                let early = typed.then(|| self.owned(otherwise, None, true));
                let expected = early.map(|id| self.get(id).ty).or(expected);
                let right = self.owned(then, expected, true);
                let ty = self.get(right).ty;
                let otherwise =
                    early.unwrap_or_else(|| self.owned(otherwise, expected.or(Some(ty)), true));
                (
                    ty,
                    Place::Owned,
                    Operation::ShortCircuit {
                        left,
                        right,
                        evaluate_right_on: true,
                        otherwise: Some(otherwise),
                    },
                )
            }
            Expr::Bool(value) => (
                Type::Bool,
                Place::Owned,
                Operation::Literal(Constant::Bool(value)),
            ),
            Expr::Number(number) => return self.number(span, number, expected, false),
            Expr::String(parts)
                if let Some(
                    ty @ (Type::AudioClip
                    | Type::AvatarModel
                    | Type::AnimationClip
                    | Type::MeshFile
                    | Type::Texture),
                ) = expected =>
            {
                return match self.asset(span, parts, ty) {
                    Ok(id) => self.value(
                        span,
                        ty,
                        Place::Owned,
                        Operation::Literal(Constant::Int(id.into())),
                    ),
                    Err(message) => {
                        self.error("E340", span, message);
                        self.value(span, Type::Error, Place::Owned, Operation::Error)
                    }
                };
            }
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
                if op == Unary::Negate && matches!(ty, Type::Record(_)) {
                    let Some(&id) = self.operators.get(&(Binary::Subtract, ty, None)) else {
                        let label = self.type_label(ty).into_owned();
                        self.error("E344", span, format!("no operator `-` for {label}"));
                        return self.bad(span);
                    };
                    return self.call_operator(span, id, &[value]);
                }
                let place = match op {
                    Unary::Not => {
                        self.require(span, ty, Type::Bool);
                        Place::Owned
                    }
                    Unary::Negate => {
                        if !matches!(
                            ty,
                            Type::Int { signed: true, .. }
                                | Type::Float { .. }
                                | Type::Simd { .. }
                                | Type::Error
                        ) {
                            self.error(
                                "E305",
                                span,
                                "negation needs a signed number or SIMD vector",
                            );
                        }
                        Place::Owned
                    }
                    Unary::BitNot => {
                        if ty != Type::Error && !ty.is_integer() {
                            self.error("E305", span, "bitwise not needs an integer");
                        }
                        Place::Owned
                    }
                    Unary::Borrow | Unary::BorrowMut => {
                        let mutable = op == Unary::BorrowMut;
                        if self.initial != Initial::Runtime {
                            self.world_read(span);
                        }
                        if mutable && matches!(ty, Type::Buffer(_)) {
                            self.lend_buffer(span, value);
                        } else if mutable {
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
            Expr::Array(items) => return self.array_literal(span, ast.args(items), expected),
            Expr::ArrayFor {
                index,
                start,
                end,
                item,
            } => {
                return self.array_comprehension(span, index, start, end, item, expected);
            }
            Expr::Search(_) => unreachable!("read by `expression`"),
            Expr::Extent(index) => return self.extent(span, index),
            Expr::Zero => {
                return match expected {
                    Some(ty) if ty != Type::Error => self.zero(span, ty),
                    _ => self.bad(span),
                };
            }
            Expr::Repeat { value, count } => {
                return self.array_repeat(span, value, count, expected);
            }
            Expr::Index { base, index } => {
                let base = self.expression(base, None);
                return self.index_value(span, base, |checker, expected| {
                    checker.owned(index, expected, false)
                });
            }
            Expr::Access { base, key } => {
                let base = self.expression(base, None);
                if matches!(
                    self.get(base).ty,
                    Type::Array(_) | Type::Buffer(_) | Type::Simd { .. }
                ) && let WorldKey::Component(name) = key
                {
                    return self.index_value(span, base, |checker, expected| {
                        let value = checker.name_value(name);
                        if let Some(ty) = expected {
                            let actual = checker.get(value);
                            checker.require(actual.span, actual.ty, ty);
                        }
                        checker.check_owned(value);
                        value
                    });
                }
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                let actual = self.get(base);
                self.require(actual.span, actual.ty, Type::Entity);
                self.check_owned(base);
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
                if self.parallel_depth > 0 {
                    self.error(
                        "E315",
                        span,
                        "spawn is forbidden inside a parallel for loop",
                    );
                }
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
                    .map(|&source| {
                        // A buffer is watched where it is.
                        let value = self.typed(source, None);
                        if !matches!(self.get(value).ty, Type::Buffer(_)) {
                            self.check_owned(value);
                        }
                        value
                    })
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
                if !matches!(ty, Type::Float { .. } | Type::Int { .. }) {
                    lowered = Some(count);
                } else {
                    value = self.scaled_duration(span, op, value, count);
                    if self.binary_stack.len() > mark
                        && let Some(expected) = self.binary_stack.last().unwrap().3
                    {
                        self.require(span, Type::Duration, expected);
                    }
                    continue;
                }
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

    pub(super) fn binary_operator(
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

    /// The functions of `place T`, when this is its type.
    pub(super) fn place_functions(&self, ty: Type) -> Option<crate::syntax::PlaceType> {
        let Type::Record(owner) = ty else {
            return None;
        };
        (self.ast.places.iter().copied())
            .find(|place| self.symbols[place.name.symbol.index()] == Some(owner))
    }

    /// Operands are read by value, as arguments are.
    pub(super) fn call_operator(&mut self, span: Span, id: DeclId, args: &[ValueId]) -> ValueId {
        let values: Vec<_> = args.iter().map(|&arg| self.pass_value(arg)).collect();
        if self.initial != Initial::Runtime && !self.hir.declarations[id.index()].constant_function
        {
            if self.initial == Initial::Function {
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

    /// Pass or store a value. A plain alias is copied implicitly, as for a
    /// numeric field, but a value that owns a string still needs `copy`.
    fn pass_value(&mut self, arg: ValueId) -> ValueId {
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

    fn constant_place(&self, mut id: ValueId) -> bool {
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

    pub(super) fn owns_storage(&self, ty: Type) -> bool {
        match ty {
            Type::String | Type::Buffer(_) => true,
            Type::Array(id) => self.owns_storage(self.hir.arrays[id.index()].element),
            Type::Record(owner) => self.hir.declarations[owner.index()]
                .fields
                .clone()
                .any(|field| self.owns_storage(self.hir.fields[field as usize].ty)),
            _ => false,
        }
    }

    /// `[a, b, c]`. The expected array type gives the element type and length.
    fn array_literal(&mut self, span: Span, items: &[ExprId], expected: Option<Type>) -> ValueId {
        let target = match expected {
            Some(Type::Array(id)) => Some(self.hir.arrays[id.index()]),
            _ => None,
        };
        let mut element = target.map(|array| array.element);
        let mut values = Vec::with_capacity(items.len());
        for &item in items {
            let value = self.owned(item, element, true);
            element.get_or_insert(self.get(value).ty);
            values.push(value);
        }
        self.array_value(span, values, element, expected)
    }

    fn array_value(
        &mut self,
        span: Span,
        values: Vec<ValueId>,
        element: Option<Type>,
        expected: Option<Type>,
    ) -> ValueId {
        let element = element.unwrap_or(Type::Error);
        let length = values.len();
        let ty = match expected {
            Some(ty @ Type::Array(id)) => {
                let expected_length = self.hir.arrays[id.index()].length;
                if expected_length as usize != length {
                    self.error(
                        "E305",
                        span,
                        format!("expected {expected_length} items, got {length}"),
                    );
                }
                ty
            }
            _ if length > 65536 => {
                self.error("E347", span, "an array has at most 65536 items");
                Type::Error
            }
            _ => self.array_type(span, element, length as u32, None),
        };
        let operands = self.operands(values);
        self.value(span, ty, Place::Owned, Operation::Array(operands))
    }

    fn array_comprehension(
        &mut self,
        span: Span,
        index: Name,
        start: ExprId,
        end: ExprId,
        item: ExprId,
        expected: Option<Type>,
    ) -> ValueId {
        if self.initial != Initial::Const {
            self.error(
                "E347",
                span,
                "an array comprehension requires a constant initializer",
            );
            return self.bad(span);
        }
        let Some(start) = self.array_bound(start) else {
            return self.bad(span);
        };
        let Some(end) = self.array_bound(end) else {
            return self.bad(span);
        };
        let length = end.saturating_sub(start) as usize;
        if !(1..=65536).contains(&length) || length > 1_000_000 - self.array_items {
            self.error(
                "E347",
                span,
                "array comprehension is empty or expands beyond the item limit",
            );
            return self.bad(span);
        }
        self.array_items += length;
        let mut element = match expected {
            Some(Type::Array(id)) => Some(self.hir.arrays[id.index()].element),
            _ => None,
        };
        self.scope.enter();
        let local = self.bind(index, U32, Place::Owned, Origin::Owned);
        self.scope.counters.insert(local);
        let mut values = Vec::with_capacity(length);
        for i in start..end {
            self.array_indices.push((local, i));
            let value = self.owned(item, element, true);
            self.array_indices.pop();
            element.get_or_insert(self.get(value).ty);
            values.push(value);
        }
        self.scope.leave();
        self.array_value(span, values, element, expected)
    }

    fn array_bound(&mut self, expr: ExprId) -> Option<u32> {
        let value = self.owned(expr, Some(U32), false);
        let mut evaluator =
            super::eval::Evaluator::new(self.hir.values.len(), self.has_constant_functions);
        let bound = evaluator.evaluate(self, value)?;
        match self.hir.constants[bound.index()] {
            Constant::Int(number) => u32::try_from(number).ok(),
            _ => None,
        }
    }

    /// `[value; count]` copies one value into every element.
    fn array_repeat(
        &mut self,
        span: Span,
        value: ExprId,
        count: ExprId,
        expected: Option<Type>,
    ) -> ValueId {
        let element = match expected {
            Some(Type::Array(id)) => Some(self.hir.arrays[id.index()].element),
            _ => None,
        };
        let value = self.owned(value, element, true);
        let element = self.get(value).ty;
        let ty = match self.array_dim(count) {
            // `[v; 4]` fills an expected `[T; Enum]` of four variants.
            Some((length, _))
                if expected.is_some_and(|ty| {
                    matches!(ty, Type::Array(id)
                        if self.hir.arrays[id.index()].element == element
                            && self.hir.arrays[id.index()].length == length)
                }) =>
            {
                expected.unwrap()
            }
            Some((length, index)) => self.array_type(span, element, length, index),
            None => Type::Error,
        };
        self.value(span, ty, Place::Owned, Operation::Repeat(value))
    }

    /// `base[index]`. An enum index needs no check. A constant integer index
    /// is checked here, and any other integer index at run time.
    fn index_value(
        &mut self,
        span: Span,
        base: ValueId,
        index: impl FnOnce(&mut Self, Option<Type>) -> ValueId,
    ) -> ValueId {
        self.readable(base);
        let input = self.get(base);
        if let Type::Buffer(id) = input.ty {
            let element = self.hir.arrays[id.index()].element;
            let place = input.place;
            if !self.stored_buffer(base) {
                return self.bad(span);
            }
            let index = index(self, Some(U32));
            let key = self.get(index);
            self.require(key.span, key.ty, U32);
            return self.value(
                span,
                element,
                place,
                Operation::Index {
                    base,
                    index,
                    checked: true,
                },
            );
        }
        if let Type::Simd { lanes } = input.ty {
            let place = input.place;
            let index = index(self, None);
            let key = self.get(index);
            let mut checked = false;
            match key.ty {
                Type::Int { signed, bits } => {
                    if let Operation::Literal(Constant::Int(value)) = key.operation {
                        if !(0..i128::from(lanes)).contains(&value) {
                            self.error(
                                "E347",
                                key.span,
                                format!("lane index {value} is out of bounds for f32x{lanes}"),
                            );
                        }
                    } else {
                        checked = signed || bits >= 32 || (1u64 << bits) > u64::from(lanes);
                    }
                }
                Type::Error => {}
                _ => {
                    self.error("E305", key.span, "SIMD lane index needs an integer");
                }
            }
            return self.value(
                span,
                Type::Float { bits: 32 },
                place,
                Operation::Index {
                    base,
                    index,
                    checked,
                },
            );
        }
        let Type::Array(id) = input.ty else {
            if input.ty != Type::Error {
                let label = self.type_label(input.ty).into_owned();
                self.error("E305", input.span, format!("cannot index {label}"));
            }
            return self.bad(span);
        };
        let place = input.place;
        let array = self.hir.arrays[id.index()];
        let index = index(self, array.index.map(Type::Enum));
        let key = self.get(index);
        let mut checked = false;
        match key.ty {
            Type::Int { signed, bits } if array.index.is_none() => {
                if let Operation::Literal(Constant::Int(value)) = key.operation {
                    if !(0..i128::from(array.length)).contains(&value) {
                        self.error(
                            "E347",
                            key.span,
                            format!("index {value} is out of bounds for length {}", array.length),
                        );
                    }
                } else {
                    // A narrow unsigned index can be proved by its type.
                    checked = signed || bits >= 32 || (1u64 << bits) > u64::from(array.length);
                }
            }
            Type::Enum(index) if array.index == Some(index) => {}
            Type::Error => {}
            // The expected enum type already reported a wrong index.
            _ if array.index.is_some() => {}
            _ => {
                let label = self.type_label(Type::Array(id)).into_owned();
                self.error("E305", key.span, format!("{label} needs an integer index"));
            }
        }
        let place = match place {
            Place::Addressable {
                mutable,
                alias: true,
            } if !matches!(array.element, Type::Record(_) | Type::Array(_)) => Place::Addressable {
                mutable,
                alias: false,
            },
            other => other,
        };
        self.value(
            span,
            array.element,
            place,
            Operation::Index {
                base,
                index,
                checked,
            },
        )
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

    pub(super) fn name_value(&mut self, name: Name) -> ValueId {
        if let Some(local) = self.scope.get(name.symbol) {
            if let Some(&(_, index)) = self.array_indices.iter().rev().find(|(id, _)| *id == local)
            {
                return self.value(
                    name.span,
                    U32,
                    Place::Owned,
                    Operation::Literal(Constant::Int(index.into())),
                );
            }
            let descriptor = self.hir.locals[local.index()];
            let value = self.value(
                name.span,
                descriptor.ty,
                descriptor.place,
                Operation::Local(local),
            );
            if let Some(&column) = self.scope.columns.get(&local) {
                let ty = self.result(column);
                let base = self.value(
                    name.span,
                    ty,
                    Place::Addressable {
                        mutable: true,
                        alias: false,
                    },
                    Operation::Global(column),
                );
                return self.index_value(name.span, base, |_, _| value);
            }
            if let Some(&(place, mutable)) = self.scope.views.get(&local) {
                self.hir.values[value.index()].span = self.get(place).span;
                let item = self.repeated(place);
                self.hir.values[item.index()].span = name.span;
                if !mutable && let Place::Addressable { alias, .. } = self.get(item).place {
                    self.hir.values[item.index()].place = Place::Addressable {
                        mutable: false,
                        alias,
                    };
                }
                return item;
            }
            if let Some(&(base, mutable)) = self.scope.elements.get(&local) {
                // The name's span belongs to the element alone: editors read types
                // from spans.
                self.hir.values[value.index()].span = self.get(base).span;
                let base = self.repeated(base);
                let item = self.index_value(name.span, base, |_, _| value);
                if !mutable && let Place::Addressable { alias, .. } = self.get(item).place {
                    self.hir.values[item.index()].place = Place::Addressable {
                        mutable: false,
                        alias,
                    };
                }
                return item;
            }
            if let Origin::Event(event) = descriptor.origin
                && matches!(
                    self.ast.declaration(event).kind,
                    Decl::MembershipEvent { .. }
                )
            {
                let field = FieldId(self.hir.declarations[event.index()].fields.start);
                return self.value(
                    name.span,
                    Type::Entity,
                    descriptor.place,
                    Operation::Field(value, field),
                );
            }
            return value;
        }
        if let Some(id) = self.find(name) {
            let (ty, place) = match self.ast.declaration(id).kind {
                // A static handle is reserved before startup: it is a constant.
                Decl::Entity { .. } => (Type::Entity, Place::Owned),
                Decl::Global { mutable, .. } => {
                    if mutable && self.initial != Initial::Runtime {
                        self.world_read(name.span);
                    }
                    // An array length can read a constant before the
                    // declarations are resolved in dependency order.
                    if !mutable
                        && self.initial == Initial::Const
                        && self.visits[id.index()] == Visit::New
                    {
                        self.resolve_constant(id);
                    }
                    (
                        self.result(id),
                        Place::Addressable {
                            mutable: mutable
                                && (Some(name.span) == self.ast.persist_import
                                    || !self.ast.persist_api.iter().any(|(_, api)| *api == id)),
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
        self.unknown_name(name);
        self.bad(name.span)
    }

    fn field_value(&mut self, span: Span, base: ExprId, field: Name) -> ValueId {
        if let Expr::Name(name) = self.ast.expression(base).kind
            && self.scope.get(name.symbol).is_none()
        {
            if self.spelling(field) == "subscribed"
                && let Some(id) = self.find(name)
                && matches!(self.ast.declaration(id).kind, Decl::Event { .. })
            {
                return self.value(
                    span,
                    Type::Bool,
                    Place::Owned,
                    Operation::Literal(Constant::Bool(
                        self.ast.subscriptions.contains(&name.symbol)
                            || self.hir.engine.as_ref().is_some_and(|engine| {
                                engine.play_sound == Some(id) || engine.burst == Some(id)
                            }),
                    )),
                );
            }
            if self.spelling(name) == "time" && self.spelling(field) == "step" {
                let Some(owner) = self.step_owner else {
                    self.error(
                        "E305",
                        field.span,
                        "time.step requires a periodic system or handler",
                    );
                    return self.bad(span);
                };
                let value = self.value(
                    span,
                    Type::Duration,
                    Place::Owned,
                    Operation::Literal(Constant::Duration(0)),
                );
                self.step_reads.push((value, owner));
                return value;
            }
            if self.spelling(name) == "time" && self.spelling(field) == "dt" {
                return self.frame_seconds(span, field);
            }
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
                        since: None,
                    },
                );
            }
            if self.spelling(name) == "time" && self.spelling(field) == "spent" {
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                return self.value(span, Type::Duration, Place::Owned, Operation::Spent);
            }
            if let Some(id) = self.find(name)
                && let Decl::Query { locals, .. } = self.ast.declaration(id).kind
            {
                if self.spelling(field) == "count" {
                    return self.query_rows(span, field, id, None);
                }
                for index in locals.start..locals.end {
                    let column = DeclId::from_index(index as usize);
                    let Decl::QueryLocal { name, .. } = self.ast.declaration(column).kind else {
                        unreachable!()
                    };
                    if name.symbol == field.symbol {
                        if self.initial != Initial::Runtime {
                            self.world_read(span);
                        }
                        let ty = self.result(column);
                        return self.value(
                            span,
                            ty,
                            Place::Addressable {
                                mutable: true,
                                alias: false,
                            },
                            Operation::Global(column),
                        );
                    }
                }
            }
            if let Some(id) = self.find(name)
                && matches!(self.ast.declaration(id).kind, Decl::Enum { .. })
            {
                let Some(&index) = self.members.get(&(id, field.symbol)) else {
                    let label = self.spelling(name).to_owned();
                    self.error("E308", field.span, format!("unknown variant of {label}"));
                    return self.bad(span);
                };
                return self.value(
                    span,
                    Type::Enum(id),
                    Place::Owned,
                    Operation::Literal(Constant::Int(index.into())),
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
        if matches!(ty, Type::Buffer(_)) {
            let op = match self.spelling(field) {
                "count" => Some(ir::BufferOp::Count),
                "capacity" => Some(ir::BufferOp::Capacity),
                _ => None,
            };
            if let Some(op) = op {
                if !self.stored_buffer(base) {
                    return self.bad(span);
                }
                return self.value(
                    span,
                    U32,
                    Place::Owned,
                    Operation::Buffer {
                        base,
                        op,
                        arguments: [None; 2],
                    },
                );
            }
        }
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
                } if !matches!(ty, Type::Record(_) | Type::Array(_) | Type::Buffer(_)) => {
                    Place::Addressable {
                        mutable,
                        alias: false,
                    }
                }
                other => other,
            };
            return self.value(span, ty, place, Operation::Field(base, FieldId(index)));
        }
        if self.spelling(field) == "value"
            && let Some(ty) = self.place_functions(ty)
            && let Some(get) = self.find(ty.get)
        {
            return self.call_operator(span, get, &[base]);
        }
        if self.spelling(field) == "age"
            && let Type::Record(owner) = ty
            && self
                .ast
                .machine_state
                .is_some_and(|state| self.members.contains_key(&(owner, state)))
        {
            return self.machine_age(span, base, owner);
        }
        if ty == Type::Entity {
            self.diagnostics.push(
                Diagnostic::new("E308", field.span, "an entity has no fields").help(
                    "its data is in components: `if let t = id[Transform3d] { t.scale = ...; }`",
                ),
            );
        } else if ty != Type::Error {
            let owner = self.type_label(ty).into_owned();
            self.error(
                "E308",
                field.span,
                format!("`{owner}` has no field `{}`", self.spelling(field)),
            );
        }
        self.bad(span)
    }

    /// `trip.age`: the time since the machine is in its variant.
    fn machine_age(&mut self, span: Span, base: ValueId, owner: DeclId) -> ValueId {
        // The variant is followed by the time of entry.
        let since = FieldId(self.hir.declarations[owner.index()].fields.start + 1);
        if self.initial != Initial::Runtime {
            self.world_read(span);
        }
        let place = Place::Addressable {
            mutable: false,
            alias: false,
        };
        let since = self.value(span, Type::Duration, place, Operation::Field(base, since));
        let [now, limit] = [(); 2].map(|()| {
            self.value(
                span,
                Type::Duration,
                Place::Owned,
                Operation::Time {
                    elapsed: true,
                    since: None,
                },
            )
        });
        let operands = self.operands([since, limit]);
        // A variant that has not started yet has no age.
        let start = self.value(
            span,
            Type::Duration,
            Place::Owned,
            Operation::Builtin(Builtin::Min, operands),
        );
        self.value(
            span,
            Type::Duration,
            Place::Owned,
            Operation::Binary(Binary::Subtract, now, start),
        )
    }

    /// The empty value of a type.
    fn zero(&mut self, span: Span, ty: Type) -> ValueId {
        let operation = match ty {
            Type::Bool => Operation::Literal(Constant::Bool(false)),
            Type::Float { bits: 32 } => Operation::Literal(Constant::F32(0.0)),
            Type::Float { .. } => Operation::Literal(Constant::F64(0.0)),
            Type::Duration => Operation::Literal(Constant::Duration(0)),
            Type::Int { .. } | Type::Enum(_) | Type::Entity => Operation::Literal(Constant::Int(0)),
            Type::Record(owner) => {
                let fields = self.hir.declarations[owner.index()].fields.clone();
                let values: Vec<_> = fields
                    .map(|index| {
                        let ty = self.hir.fields[index as usize].ty;
                        (FieldId(index), self.zero(span, ty))
                    })
                    .collect();
                let start = self.hir.record_fields.len() as u32;
                self.hir.record_fields.extend(values);
                Operation::Record(start..self.hir.record_fields.len() as u32)
            }
            Type::Array(id) => {
                let element = self.hir.arrays[id.index()].element;
                Operation::Repeat(self.zero(span, element))
            }
            _ => {
                let label = self.type_label(ty).into_owned();
                self.error("E304", span, format!("a variant cannot hold {label}"));
                return self.bad(span);
            }
        };
        self.value(span, ty, Place::Owned, operation)
    }

    /// `time.dt`: the seconds that one run of this body covers.
    fn frame_seconds(&mut self, span: Span, field: Name) -> ValueId {
        if self.function.is_some() {
            self.diagnostics.push(
                Diagnostic::new(
                    "E305",
                    field.span,
                    "time.dt depends on the system that runs",
                )
                .help("take it as a parameter: fn move(dt: f32)"),
            );
            return self.bad(span);
        }
        let operation = match self.step_owner {
            Some(_) => Operation::Literal(Constant::Duration(0)),
            None => {
                if self.initial != Initial::Runtime {
                    self.world_read(span);
                }
                Operation::Time {
                    elapsed: false,
                    since: None,
                }
            }
        };
        let duration = self.value(span, Type::Duration, Place::Owned, operation);
        if let Some(owner) = self.step_owner {
            self.step_reads.push((duration, owner));
        }
        let operands = self.operands([duration]);
        let seconds = self.value(
            span,
            Type::Float { bits: 64 },
            Place::Owned,
            Operation::Builtin(Builtin::Seconds, operands),
        );
        self.value(
            span,
            Type::Float { bits: 32 },
            Place::Owned,
            Operation::Cast(seconds),
        )
    }

    pub(super) fn variant(&mut self, state: DeclId, name: Name) -> Option<u32> {
        let index = self.members.get(&(state, name.symbol)).copied();
        if index.is_none() {
            self.error("E308", name.span, "unknown state variant");
        }
        index
    }

    /// Whether an expression is the index of a loop, alone.
    fn counter(&self, id: ExprId) -> bool {
        match self.ast.expression(id).kind {
            Expr::Group(inner) => self.counter(inner),
            Expr::Name(name) => self.counts(name),
            _ => false,
        }
    }

    fn counts(&self, name: Name) -> bool {
        (self.scope.get(name.symbol)).is_some_and(|local| self.scope.counters.contains(&local))
    }

    /// Whether an expression only holds number literals and loop counters.
    fn is_scalar(&self, id: ExprId) -> bool {
        match self.ast.expression(id).kind {
            Expr::Number(_) => true,
            Expr::Name(name) => self.counts(name),
            Expr::Group(inner) | Expr::Unary { arg: inner, .. } => self.is_scalar(inner),
            Expr::Binary { left, right, .. } => self.is_scalar(left) && self.is_scalar(right),
            _ => false,
        }
    }

    /// Whether an expression is known to be a float before it is typed.
    fn is_float(&self, id: ExprId) -> bool {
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
                match self.spelling(name) {
                    "sin" | "cos" | "tan" | "atan2" | "sqrt" | "floor" | "fract" | "rand01" => true,
                    "min" | "max" | "abs" | "clamp" | "copy" => {
                        self.ast.args(args).iter().any(|&arg| self.is_float(arg))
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

    fn context_from_right(&mut self, left: ExprId, right: ExprId) -> Option<ValueId> {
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
    fn argument(&mut self, arg: ExprId, ty: Option<Type>, origin: Origin) -> ValueId {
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

    /// The type of a path of variables, fields and elements, without effects.
    /// `remove` is a command on an entity and a method of a buffer.
    pub(super) fn place_type(&self, id: ExprId) -> Option<Type> {
        match self.ast.expression(id).kind {
            Expr::Group(inner) => self.place_type(inner),
            Expr::Name(name) => match self.scope.get(name.symbol) {
                Some(local) => match self.scope.elements.get(&local) {
                    Some(&(base, _)) => match self.get(base).ty {
                        Type::Buffer(id) | Type::Array(id) => {
                            Some(self.hir.arrays[id.index()].element)
                        }
                        _ => None,
                    },
                    None => Some(self.hir.locals[local.index()].ty),
                },
                None => self
                    .find(name)
                    .filter(|&id| matches!(self.ast.declaration(id).kind, Decl::Global { .. }))
                    .and_then(|id| self.hir.declarations[id.index()].result),
            },
            Expr::Member { base, field } => {
                let Some(Type::Record(owner)) = self.place_type(base) else {
                    return None;
                };
                let &index = self.members.get(&(owner, field.symbol))?;
                Some(self.hir.fields[index as usize].ty)
            }
            Expr::Index { base, .. } => match self.place_type(base)? {
                Type::Buffer(id) | Type::Array(id) => Some(self.hir.arrays[id.index()].element),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether a loop can name this place again for each of its elements:
    /// nothing in its path can change meanwhile.
    pub(super) fn repeatable(&self, id: ValueId) -> bool {
        match self.get(id).operation {
            Operation::Global(_) | Operation::Local(_) => true,
            Operation::Field(base, _) => self.repeatable(base),
            Operation::Index { base, index, .. } => {
                self.repeatable(base)
                    && match self.get(index).operation {
                        Operation::Literal(_) => true,
                        Operation::Local(local) => matches!(
                            self.hir.locals[local.index()].place,
                            Place::Addressable { mutable: false, .. }
                        ),
                        _ => false,
                    }
            }
            _ => false,
        }
    }

    /// The same place in a new expression.
    pub(super) fn repeated(&mut self, id: ValueId) -> ValueId {
        let mut value = self.get(id).clone();
        value.operation = match value.operation {
            Operation::Field(base, field) => Operation::Field(self.repeated(base), field),
            Operation::Index {
                base,
                index,
                checked,
            } => Operation::Index {
                base: self.repeated(base),
                index: self.repeated(index),
                checked,
            },
            other => other,
        };
        let id = ValueId(self.hir.values.len() as u32);
        self.hir.values.push(value);
        id
    }

    /// The callee can change the length of a buffer lent with `&mut`.
    fn lend_buffer(&mut self, span: Span, base: ValueId) {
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

    fn same_place(&self, a: ValueId, b: ValueId) -> bool {
        match (&self.get(a).operation, &self.get(b).operation) {
            (Operation::Global(a), Operation::Global(b)) => a == b,
            (Operation::Local(a), Operation::Local(b)) => a == b,
            (&Operation::Field(a, f), &Operation::Field(b, g)) => f == g && self.same_place(a, b),
            (
                &Operation::Index {
                    base: a, index: i, ..
                },
                &Operation::Index {
                    base: b, index: j, ..
                },
            ) => self.same_place(a, b) && self.same_place(i, j),
            _ => false,
        }
    }

    fn buffer_call(&mut self, span: Span, base: ExprId, field: Name, args: &[ExprId]) -> ValueId {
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

    fn call(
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

    /// `Q.count` reads the hidden counter its statement filled first.
    fn query_rows(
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

    pub(super) fn dense_query_domain(&self, query: QueryId) -> bool {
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

    fn clamp_call(&mut self, span: Span, args: &[ExprId], expected: Option<Type>) -> ValueId {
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

    fn simd_call(&mut self, span: Span, lanes: u8, args: &[ExprId]) -> ValueId {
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

    fn ternary_float_call(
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
        let (rest, fields) = match fields.split_first() {
            Some((first, others)) if first.name.is_some_and(|name| self.spelling(name) == "..") => {
                (self.rest_of(owner, first.value), others)
            }
            _ => (None, fields),
        };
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
            if let Some((source, copied)) = rest {
                let value = self.rest_field(span, source, copied, FieldId(index));
                values.push((FieldId(index), value));
                continue;
            }
            if let Some(&from) = self.mirrors.get(&index)
                && let Some(given) = self.given(owner, from, named, fields)
            {
                if !self.repeats(given) {
                    self.diagnostics.push(
                        Diagnostic::new(
                            "E313",
                            self.ast.expression(given).span,
                            "another field takes this value too, and a call runs once",
                        )
                        .help("name the result with let first, or write both fields"),
                    );
                    continue;
                }
                let value = self.owned(given, Some(self.hir.fields[index as usize].ty), true);
                values.push((FieldId(index), value));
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

    /// What a record gives to a field.
    fn given(
        &self,
        owner: DeclId,
        mut field: u32,
        named: bool,
        fields: &[ValueField],
    ) -> Option<ExprId> {
        let first = self.hir.declarations[owner.index()].fields.start;
        loop {
            let value = if named {
                fields.iter().find(|given| {
                    given
                        .name
                        .is_some_and(|name| self.members.get(&(owner, name.symbol)) == Some(&field))
                })
            } else {
                fields.get((field - first) as usize)
            };
            match value {
                Some(value) => return Some(value.value),
                None => field = *self.mirrors.get(&field)?,
            }
        }
    }

    /// Whether reading an expression twice is the same as reading it once.
    fn repeats(&self, id: ExprId) -> bool {
        match self.ast.expression(id).kind {
            Expr::Group(value)
            | Expr::Unary { arg: value, .. }
            | Expr::Cast { value, .. }
            | Expr::Member { base: value, .. } => self.repeats(value),
            Expr::Binary { left, right, .. }
            | Expr::Index {
                base: left,
                index: right,
            } => self.repeats(left) && self.repeats(right),
            Expr::Access { base, .. } => self.repeats(base),
            Expr::Array(items) => self.ast.args(items).iter().all(|&item| self.repeats(item)),
            Expr::Record { fields, .. } => self
                .ast
                .values(fields)
                .iter()
                .all(|field| self.repeats(field.value)),
            Expr::Call { callee, args } => {
                let pure = matches!(self.ast.expression(callee).kind, Expr::Name(name) if match self.find(name) {
                    Some(id) => matches!(self.ast.declaration(id).kind, Decl::Function { constant: true, .. }),
                    None => !matches!(self.spelling(name), "print" | "println"),
                });
                pure && self.ast.args(args).iter().all(|&item| self.repeats(item))
            }
            Expr::Name(_) | Expr::Number(_) | Expr::Bool(_) => true,
            _ => false,
        }
    }

    /// The value whose fields complete `{..value, field: x}`, and whether it is
    /// written `copy(value)`.
    fn rest_of(&mut self, owner: DeclId, value: ExprId) -> Option<(ExprId, bool)> {
        let (source, copied) = match self.ast.expression(value).kind {
            Expr::Call { callee, args }
                if matches!(self.ast.expression(callee).kind, Expr::Name(name) if self.spelling(name) == "copy")
                    && self.ast.args(args).len() == 1 =>
            {
                (self.ast.args(args)[0], true)
            }
            _ => (value, false),
        };
        let span = self.ast.expression(source).span;
        if !self.pure_place(source) {
            self.diagnostics.push(
                Diagnostic::new(
                    "E305",
                    span,
                    ".. takes a variable, a constant or one of its fields",
                )
                .help("name the value first: let base = ...;"),
            );
            return None;
        }
        let known = self.expression(source, None);
        self.readable(known);
        let ty = self.get(known).ty;
        self.require(span, ty, Type::Record(owner));
        (ty == Type::Record(owner)).then_some((source, copied))
    }

    /// Reads one field that `{..value}` completes. Only the fields that the
    /// initializer leaves out are read.
    fn rest_field(&mut self, span: Span, source: ExprId, copied: bool, field: FieldId) -> ValueId {
        let base = self.expression(source, None);
        let ty = self.hir.fields[field.0 as usize].ty;
        let place = self.get(base).place;
        let value = self.value(span, ty, place, Operation::Field(base, field));
        self.check_owned(value);
        if copied || self.constant_place(value) {
            let operands = self.operands([value]);
            return self.value(
                span,
                ty,
                Place::Owned,
                Operation::Builtin(Builtin::Copy, operands),
            );
        }
        self.pass_value(value)
    }

    /// The size or a corner of a mesh, as a `Vec3`.
    fn extent(&mut self, span: Span, index: u32) -> ValueId {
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
