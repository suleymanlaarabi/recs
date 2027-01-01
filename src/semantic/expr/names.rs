//! Names, fields and variants read as values.
use super::*;

impl Checker<'_, '_> {
    pub(in super::super) fn name_value(&mut self, name: Name) -> ValueId {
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
                // The entity, then the component that it had.
                let old = self.leaving == Some(name.symbol);
                let start = self.hir.declarations[event.index()].fields.start;
                let field = FieldId(start + u32::from(old));
                return self.value(
                    name.span,
                    self.hir.fields[field.index()].ty,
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
                    if mutable && !matches!(self.initial, Initial::Runtime | Initial::Surface) {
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
                Decl::State { .. } => {
                    if !matches!(self.initial, Initial::Runtime | Initial::Surface) {
                        self.world_read(name.span);
                    }
                    let ty = self.result(id);
                    return self.value(name.span, ty, Place::Owned, Operation::Current(id));
                }
                Decl::Derive { .. } => {
                    if !matches!(self.initial, Initial::Runtime | Initial::Surface) {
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

    pub(super) fn field_value(&mut self, span: Span, base: ExprId, field: Name) -> ValueId {
        if let Expr::Name(name) = self.ast.expression(base).kind
            && self.scope.get(name.symbol).is_none()
        {
            if let Some(value) = self.named_field(span, name, field) {
                return value;
            }
        }
        let base = self.expression(base, None);
        self.readable(base);
        let ty = self.get(base).ty;
        let place = self.get(base).place;
        // `mood == Mood.Calm`, where `mood` is already the value.
        if matches!(ty, Type::Enum(_)) && Some(field.symbol) == self.ast.machine_state {
            return base;
        }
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

    /// A field of a declared name: an event, `time`, a query, an enum or a state.
    fn named_field(&mut self, span: Span, name: Name, field: Name) -> Option<ValueId> {
        if self.spelling(field) == "subscribed"
            && let Some(id) = self.find(name)
            && matches!(self.ast.declaration(id).kind, Decl::Event { .. })
        {
            return Some(self.value(
                span,
                Type::Bool,
                Place::Owned,
                Operation::Literal(Constant::Bool(
                    self.ast.subscriptions.contains(&name.symbol)
                        || self.hir.engine.as_ref().is_some_and(|engine| {
                            engine.id(Known::PlaySound) == Some(id)
                                || engine.id(Known::SpawnParticleBurst) == Some(id)
                        }),
                )),
            ));
        }
        if self.spelling(name) == "time"
            && let Some(value) = self.time_field(span, field)
        {
            return Some(value);
        }
        if let Some(id) = self.find(name)
            && let Decl::Query { locals, .. } = self.ast.declaration(id).kind
        {
            let rows = self.spelling(field) == "rows" && locals.start != locals.end;
            if rows || self.spelling(field) == "count" {
                return Some(self.query_rows(span, field, id, None));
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
                    return Some(self.value(
                        span,
                        ty,
                        Place::Addressable {
                            mutable: true,
                            alias: false,
                        },
                        Operation::Global(column),
                    ));
                }
            }
        }
        if let Some(id) = self.enum_named(name) {
            let Some(&index) = self.members.get(&(id, field.symbol)) else {
                let label = self.spelling(name).to_owned();
                self.error("E308", field.span, format!("unknown variant of {label}"));
                return Some(self.bad(span));
            };
            return Some(self.value(
                span,
                Type::Enum(id),
                Place::Owned,
                Operation::Literal(Constant::Int(index.into())),
            ));
        }
        None
    }

    /// `time.step`, `time.dt`, `time.delta`, `time.elapsed` or `time.spent`.
    fn time_field(&mut self, span: Span, field: Name) -> Option<ValueId> {
        if self.spelling(field) == "step" {
            let Some(owner) = self.step_owner else {
                self.error(
                    "E305",
                    field.span,
                    "time.step requires a periodic system or handler",
                );
                return Some(self.bad(span));
            };
            let value = self.value(
                span,
                Type::Duration,
                Place::Owned,
                Operation::Literal(Constant::Duration(0)),
            );
            self.step_reads.push((value, owner));
            return Some(value);
        }
        if self.spelling(field) == "dt" {
            return Some(self.frame_seconds(span, field));
        }
        if matches!(self.spelling(field), "delta" | "elapsed") {
            if self.initial != Initial::Runtime {
                self.world_read(span);
            }
            return Some(self.value(
                span,
                Type::Duration,
                Place::Owned,
                Operation::Time {
                    elapsed: self.spelling(field) == "elapsed",
                    since: None,
                },
            ));
        }
        if self.spelling(field) == "spent" {
            if self.initial != Initial::Runtime {
                self.world_read(span);
            }
            return Some(self.value(span, Type::Duration, Place::Owned, Operation::Spent));
        }
        None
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

    pub(in super::super) fn variant(&mut self, state: DeclId, name: Name) -> Option<u32> {
        let index = self.members.get(&(state, name.symbol)).copied();
        if index.is_none() {
            self.error("E308", name.span, "unknown state variant");
        }
        index
    }
}
