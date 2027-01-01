//! Expressions, lowered to typed values. Each kind has its file in `expr/`.
use super::numeric::{literal, number_type};
use super::*;

mod arrays;
mod builtins;
mod calls;
mod names;
mod numbers;
mod operators;
mod ownership;
mod records;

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
        let length = matches!(expected, Some(Type::Record(owner)) if self.hir.engine.as_ref().is_some_and(|e|e.id(Known::UiLength)==Some(owner)));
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
                engine.id(Known::Pixels)
            } else if Some(owner) == engine.id(Known::UiPaint)
                && engine.id(Known::Color).map(Type::Record) == Some(value.ty)
            {
                engine.id(Known::Paint)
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
        // `mood` of an entity where a plain `Mood` is expected.
        if let Some(Type::Enum(wanted)) = expected
            && let Type::Record(owner) = self.get(result).ty
            && self.enum_value(owner) == Some(wanted)
        {
            return self.variant_of(result, owner);
        }
        result
    }

    /// The variant that a component made of an enum is in.
    pub(super) fn variant_of(&mut self, base: ValueId, owner: DeclId) -> ValueId {
        self.readable(base);
        let state = FieldId(self.hir.declarations[owner.index()].fields.start);
        let ty = self.hir.fields[state.0 as usize].ty;
        let place = Place::Addressable {
            mutable: false,
            alias: false,
        };
        let span = self.get(base).span;
        self.value(span, ty, place, Operation::Field(base, state))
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
            Expr::Name(name) => return self.name_or_variant(span, name, expected),
            Expr::Group(inner) => return self.expression(inner, expected),
            Expr::Match { scrutinee, arms } => {
                return self.match_value(span, scrutinee, arms, expected);
            }
            Expr::If {
                condition,
                then,
                otherwise,
            } => return self.if_value(span, condition, then, otherwise, expected),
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
            Expr::String(parts) => return self.string_value(span, parts),
            Expr::Unary { op, arg } => return self.unary_value(span, op, arg, expected),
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
            Expr::Access { base, key } => return self.access_value(span, base, key),
            Expr::Record { ty, fields } => {
                // A component made of an enum has the name of its value.
                let component = ty
                    .and_then(|name| self.find(name))
                    .filter(|&id| self.enum_value(id).is_some());
                let ty = match (component, ty) {
                    (Some(id), _) => Some(Type::Record(id)),
                    (None, Some(name)) => Some(self.type_name(name)),
                    (None, None) => expected,
                };
                let Some(Type::Record(owner)) = ty else {
                    self.error("E305", span, "record initializer needs a record type");
                    return self.bad(span);
                };
                return self.record(span, owner, ast.values(fields));
            }
            Expr::Spawn { prefab, entries } => return self.spawn_value(span, prefab, entries),
            Expr::SpawnValue { value, choices, .. } => {
                return self.spawn_chosen(span, value, choices);
            }
            Expr::Changed(sources) => return self.changed_value(span, sources),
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

    fn changed_value(&mut self, span: Span, sources: List<ExprId>) -> ValueId {
        if self.initial != Initial::Runtime {
            self.world_read(span);
        }
        let values: Vec<_> = self
            .ast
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
        let values = self.operands(values);
        self.value(span, Type::Bool, Place::Owned, Operation::Changed(values))
    }

    fn spawn_value(
        &mut self,
        span: Span,
        prefab: Option<Name>,
        entries: List<ast::Entry>,
    ) -> ValueId {
        if self.initial != Initial::Runtime {
            self.world_read(span);
        }
        let prefab = if let Some(name) = prefab {
            let Some(prefab) =
                self.expect_decl(name, "a prefab", |kind| matches!(kind, Decl::Prefab { .. }))
            else {
                return self.bad(span);
            };
            Some(prefab)
        } else {
            None
        };
        let entries = self.world_entries(self.ast.entries(entries));
        if self.parallel_depth > 0 {
            self.error(
                "E315",
                span,
                "spawn is forbidden inside a parallel for loop",
            );
        }
        self.value(
            span,
            Type::Entity,
            Place::Owned,
            Operation::Spawn(prefab, entries),
        )
    }

    /// `spawn value { ... }`: the spawns for the prefabs of the type of `value`.
    fn spawn_chosen(&mut self, span: Span, value: ExprId, choices: u32) -> ValueId {
        let node = *self.ast.expression(value);
        if let Expr::Name(name) = node.kind
            && self.scope.get(name.symbol).is_none()
            && self.find(name).is_none()
        {
            self.error("E303", name.span, "expected a prefab");
            return self.bad(span);
        }
        let read = self.expression(value, None);
        let ty = self.get(read).ty;
        let ast = self.ast;
        let choice = match ty {
            Type::Error => return self.bad(span),
            Type::Enum(id) => decl_name(ast.declaration(id).kind).and_then(|name| {
                (ast.spawn_choices.get(choices as usize)?.iter()).find(|c| c.ty == name.symbol)
            }),
            _ => None,
        };
        let Some(choice) = choice else {
            self.error(
                "E303",
                node.span,
                "spawn needs a prefab or a value of type prefab<B>",
            );
            return self.bad(span);
        };
        if !choice.errors.is_empty() {
            for error in &choice.errors {
                self.diagnostics.push(error.clone());
            }
            return self.bad(span);
        }
        let Expr::Match { scrutinee, arms } = ast.expression(choice.matched).kind else {
            unreachable!("the parser writes a match");
        };
        self.match_value(span, scrutinee, arms, Some(Type::Entity))
    }

    fn access_value(&mut self, span: Span, base: ExprId, key: WorldKey) -> ValueId {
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
                !matches!(self.ast.declaration(owner).kind, Decl::Projection { .. }),
            ),
            Key::Pair { relation, .. } => (relation, true),
        };
        self.value(
            span,
            Type::Record(owner),
            Place::Optional { mutable },
            Operation::Access(base, key),
        )
    }

    fn unary_value(
        &mut self,
        span: Span,
        op: Unary,
        arg: ExprId,
        expected: Option<Type>,
    ) -> ValueId {
        if op == Unary::Negate {
            let inner = *self.ast.expression(arg);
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
        self.value(span, ty, place, Operation::Unary(op, value))
    }

    fn string_value(&mut self, span: Span, parts: List<StringPart>) -> ValueId {
        let mut args = Vec::new();
        for part in self.ast.parts(parts) {
            let value = match *part {
                StringPart::Text(span) => self.value(
                    self.ast.diagnostic_span(self.source, span),
                    Type::String,
                    Place::Owned,
                    Operation::Literal(Constant::String(part.text(self.source).unwrap().into())),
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
        let args = self.operands(args);
        self.value(span, Type::String, Place::Owned, Operation::String(args))
    }

    fn if_value(
        &mut self,
        span: Span,
        condition: ExprId,
        then: ExprId,
        otherwise: ExprId,
        expected: Option<Type>,
    ) -> ValueId {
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
        let otherwise = early.unwrap_or_else(|| self.owned(otherwise, expected.or(Some(ty)), true));
        self.value(
            span,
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

    fn name_or_variant(&mut self, span: Span, name: Name, expected: Option<Type>) -> ValueId {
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
        // `Ready` where the enum is expected.
        if let Some(Type::Enum(owner)) = expected
            && self.scope.get(name.symbol).is_none()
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
        value
    }
}
