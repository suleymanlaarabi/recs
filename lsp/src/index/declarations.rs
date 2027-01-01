//! Declarations: their names, members, types and schedules.
use super::*;

impl<'a, 's> Walk<'a, 's> {
    pub(super) fn decl_type(&self, index: usize) -> Type {
        let Some(hir) = self.hir else {
            return Type::Error;
        };
        let Some(decl) = hir.declarations.get(index) else {
            return Type::Error;
        };
        if let Some(result) = decl.result {
            return result;
        }
        decl.value
            .and_then(|v| hir.values.get(v.index()))
            .map_or(Type::Error, |v| v.ty)
    }

    /// The declaration header without its body.
    pub(super) fn head(&self, node: &Node<Decl>) -> model::Span {
        let body = match node.kind {
            Decl::Function { body, .. }
            | Decl::System { body, .. }
            | Decl::Handler { body, .. } => Some(self.ast.block(body).span.start),
            Decl::Entity { .. }
            | Decl::Prefab { .. }
            | Decl::State { .. }
            | Decl::Projection { .. } => self
                .slice(sp(node.span))
                .find('{')
                .map(|i| node.span.start + i as u32),
            _ => None,
        };
        let end = body.unwrap_or(node.span.end);
        let head = self
            .slice(model::Span::new(node.span.start, end))
            .trim_end();
        model::Span::new(node.span.start, node.span.start + head.len() as u32)
    }

    /// A state has the variants of its enum.
    pub(super) fn state_members(&mut self, count: usize) {
        for index in 0..count {
            let Decl::State { ty, .. } = self.ast.declaration(DeclId::from_index(index)).kind else {
                continue;
            };
            let of = (0..count).find(|&other| {
                matches!(self.ast.declaration(DeclId::from_index(other)).kind,
                    Decl::Enum { name, .. } if name.symbol == ty.name.symbol)
            });
            if let Some(of) = of {
                self.ix.defs[index].members = self.ix.defs[of].members.clone();
            }
        }
    }

    pub(super) fn members(&mut self, index: usize) {
        let node = self.ast.declaration(DeclId::from_index(index));
        let owner = index as DefId;
        let fields: Vec<(Name, Option<TypeRef>, Option<ExprId>, model::Span)> = match node.kind {
            Decl::Struct { fields, .. }
            | Decl::Relation { fields, .. }
            | Decl::Event { fields, .. } => self
                .ast
                .fields(fields)
                .iter()
                .map(|f| {
                    let end = f
                        .default
                        .map_or(f.ty.span.end, |d| self.ast.expression(d).span.end);
                    (
                        f.name,
                        Some(f.ty),
                        f.default,
                        model::Span::new(f.name.span.start, end),
                    )
                })
                .collect(),
            Decl::Projection { fields, .. } => self
                .ast
                .values(fields)
                .iter()
                .filter_map(|f| {
                    let name = f.name?;
                    let end = self.ast.expression(f.value).span.end;
                    Some((
                        name,
                        None,
                        Some(f.value),
                        model::Span::new(name.span.start, end),
                    ))
                })
                .collect(),
            Decl::Query { locals, .. } => {
                self.ix.defs[owner as usize].members = (locals.start..locals.end).collect();
                for index in locals.start..locals.end {
                    self.ix.defs[index as usize].parent = Some(owner);
                }
                return;
            }
            Decl::Enum { variants, .. } => {
                for &variant in self.ast.variants(variants) {
                    let def = self.member_def(
                        owner,
                        DefKind::Variant,
                        variant,
                        sp(variant.span),
                        Type::Error,
                        false,
                    );
                    self.ix.defs[owner as usize].members.push(def);
                }
                return;
            }
            _ => return,
        };
        let hir_fields: Vec<Type> = self
            .hir
            .and_then(|hir| {
                let decl = hir.declarations.get(index)?;
                Some(
                    hir.fields[decl.fields.start as usize..decl.fields.end as usize]
                        .iter()
                        .map(|f| f.ty)
                        .collect(),
                )
            })
            .unwrap_or_default();
        for (position, (name, ty, default, full)) in fields.into_iter().enumerate() {
            let hir_ty = hir_fields.get(position).copied().unwrap_or(Type::Error);
            let ty = if hir_ty != Type::Error {
                hir_ty
            } else {
                ty.map_or(Type::Error, |t| self.ix.type_name(self.name_text(t.name)))
            };
            let def = self.member_def(owner, DefKind::Field, name, full, ty, default.is_some());
            self.ix.defs[owner as usize].members.push(def);
        }
    }

    pub(super) fn member_def(
        &mut self,
        owner: DefId,
        kind: DefKind,
        name: Name,
        full: model::Span,
        ty: Type,
        default: bool,
    ) -> DefId {
        let library = self.ix.def(owner).library;
        let full = if library {
            model::Span::default()
        } else {
            full
        };
        let def = Def {
            kind,
            name: self.name_text(name).to_owned(),
            name_span: if library { full } else { sp(name.span) },
            full,
            head: full,
            parent: Some(owner),
            library,
            members: Vec::new(),
            doc: if library {
                None
            } else {
                doc_before(self.text, full.start)
            },
            ty,
            default,
            params: Vec::new(),
            primary_overload: None,
            bindings: Vec::new(),
            listed: Vec::new(),
            origin: None,
        };
        self.declare_def(def)
    }

    pub(super) fn decl_ref(&mut self, id: DefId) {
        let def = &self.ix.defs[id as usize];
        if !def.name.is_empty() {
            let span = def.name_span;
            self.push(span, Target::Def(id), Access::Decl, Want::Value);
        }
    }

    pub(super) fn declaration(&mut self, index: usize) {
        let node = *self.ast.declaration(DeclId::from_index(index));
        let id = index as DefId;
        self.def = Some(id);
        self.in_fn = false;
        self.loops = 0;
        self.scope.clear();
        if self.ix.def(id).library {
            match node.kind {
                Decl::Function { params, .. } => {
                    self.function_params(id, params, model::Span::default())
                }
                Decl::Prefab { entries, .. } => {
                    self.ix.defs[id as usize].listed = self.entries(entries)
                }
                _ => {}
            }
            return;
        }
        self.fold(node.span);
        // Names being declared: only the cursor role matters.
        let decl_name = |w: &mut Self, name: Name, role: Role| w.note(name, |_| role);
        match node.kind {
            Decl::Struct { name, .. }
                if (self.ast.machines.iter()).any(|m| m.name.symbol == name.symbol) =>
            {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
            }
            Decl::Struct { name, fields } if self.twins.contains_key(&name.symbol) => {
                self.field_decls(id, fields);
            }
            Decl::Enum { name, .. } if self.twins.contains_key(&name.symbol) => {
                for member in self.ix.defs[id as usize].members.clone() {
                    self.decl_ref(member);
                }
            }
            Decl::Struct { name, fields }
            | Decl::Relation { name, fields, .. }
            | Decl::Event { name, fields } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.field_decls(id, fields);
            }
            Decl::Tag { name } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
            }
            Decl::Global {
                name, ty, value, ..
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                let expect = ty.map_or(Type::Error, |t| self.type_ref(t, false));
                self.expr_record(
                    value,
                    Ctx::value(expect),
                    ty.and_then(|t| self.record_def(t.name)),
                );
            }
            Decl::Entity { .. } | Decl::Prefab { .. } => {
                self.scene_declaration(id, matches!(node.kind, Decl::Prefab { .. }))
            }
            Decl::Function {
                name, params, body, ..
            } if self.hook(name, node.span, body) => {
                let end = sp(self.ast.block(body).span).end;
                for field in self.ast.fields(params).to_vec() {
                    self.note(field.name, |_| Role::NewName);
                    let ty = match self.twins.get(&field.ty.name.symbol) {
                        Some(&def) => self.record_type(def),
                        None => Type::Entity,
                    };
                    let scope = model::Span::new(field.name.span.end, end);
                    self.declare_local(field.name, LocalKind::Event, scope, ty);
                }
                self.block(body);
            }
            Decl::Function {
                name,
                params,
                result,
                body,
                ..
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.in_fn = true;
                self.function_params(id, params, sp(self.ast.block(body).span));
                if let Some(result) = result {
                    self.type_ref(result, false);
                }
                if self.in_focus(node.span) {
                    self.block(body);
                }
            }
            Decl::MembershipEvent { .. } => {}
            Decl::QueryLocal { name, ty, default } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                let expected = self.type_ref(ty, false);
                self.expr_record(default, Ctx::value(expected), self.record_def(ty.name));
            }
            Decl::Query { name, terms, .. } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.terms(terms, None);
            }
            Decl::State { name, ty, initial } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.type_ref(ty, false);
                self.state_variant(name, initial);
            }
            Decl::Enum { name, .. } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                for member in self.ix.defs[id as usize].members.clone() {
                    self.decl_ref(member);
                }
            }
            Decl::Phase {
                name,
                repeat,
                cadence,
                order,
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                if let Some((count, parent)) = repeat {
                    self.header_expr(count, Type::Int { signed: false, bits: 32 }, false);
                    self.global(parent, Want::Phase, |_| Role::Phase);
                }
                if let Some(cadence) = cadence {
                    self.header_expr(cadence.period, Type::Duration, false);
                }
                self.orders(order);
            }
            Decl::System {
                name,
                schedule,
                body,
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                let scope = model::Span::new(node.span.start, node.span.end);
                self.schedule(schedule, scope);
                self.block(body);
            }
            Decl::Handler {
                trigger,
                name,
                schedule,
                body,
            } => self.handler(id, trigger, name, schedule, body, sp(node.span)),
            Decl::Derive { name, value, .. } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.expr(value, Ctx::value(Type::Error));
            }
            Decl::Projection {
                name,
                query,
                fields,
            } => {
                decl_name(self, name, Role::NewName);
                self.decl_ref(id);
                self.terms(query, Some(sp(node.span)));
                let members = self.ix.defs[id as usize].members.clone();
                let mut members = members.into_iter();
                for field in self.ast.values(fields).to_vec() {
                    if let Some(name) = field.name {
                        self.note(name, |_| Role::NewName);
                        if let Some(member) = members.next() {
                            self.decl_ref(member);
                        }
                    }
                    self.expr(field.value, Ctx::value(Type::Error));
                }
            }
        }
    }

    fn scene_declaration(&mut self, id: DefId, prefab: bool) {
        let Some(scene) = self.scenes.get(&(id as usize)).copied() else {
            return;
        };
        let name = scene.name;
        if prefab {
            self.note(name, |_| Role::NewName);
            for (position, param) in self.ast.fields(scene.params).iter().enumerate() {
                self.note(param.name, |_| Role::NewName);
                let expect = self.type_ref(param.ty, false);
                if let Some(value) = param.default {
                    self.expr_record(value, Ctx::value(expect), self.ix.record(expect));
                }
                // A prefab with a parse error has no parameters of its own.
                if let Some(&local) = self.ix.def(id).params.get(position) {
                    self.scope.push(local);
                }
            }
        } else if self.at_line_start(name.span.start) {
            self.note(name, |_| Role::DeclStart);
        }
        let parts = self
            .ast
            .editor_scenes()
            .and_then(|(_, scenes)| scenes.meshes.get(&name.symbol))
            .filter(|_| prefab);
        // The compiler gives a mesh its base.
        let base = parts
            .is_none()
            .then(|| self.scene_base(scene, prefab))
            .flatten();
        self.decl_ref(id);
        let listed = self.scene(scene, base);
        self.ix.defs[id as usize].listed = listed;
        if let Some(parts) = parts {
            if let Some((size, triangles)) = self.ast.mesh_summary(name.symbol) {
                let [x, y, z] = size;
                self.ix.meshes.insert(
                    id,
                    format!("{x:.2} × {y:.2} × {z:.2} · {triangles} triangles"),
                );
            }
            self.in_mesh = true;
            self.scene_items(parts, scene.span.end);
            self.in_mesh = false;
        }
    }

    fn handler(
        &mut self,
        id: DefId,
        trigger: Trigger,
        name: Option<Name>,
        schedule: Schedule,
        body: BlockId,
        scope: model::Span,
    ) {
        match trigger {
            Trigger::Event {
                event,
                binding,
                filters,
            } => {
                for filter in self.ast.groups(filters) {
                    self.global(filter.component, Want::Component, |_| Role::Term);
                    self.declare_local(filter.name, LocalKind::Event, scope, Type::Entity);
                }
                let target = self.global(event, Want::Event, |_| Role::OnTrigger);
                let event_text = self.name_text(event).to_owned();
                self.note(binding, |_| Role::EventBinding { event: event_text });
                let fallback = match target {
                    Target::Def(def) => self.record_type(def),
                    _ => Type::Error,
                };
                self.declare_local(binding, LocalKind::Event, scope, fallback);
            }
            Trigger::Membership {
                query,
                binding,
                old,
                ..
            } => {
                let target = self.global(query, Want::Query, |_| Role::OnTrigger);
                self.declare_local(binding, LocalKind::Event, scope, Type::Entity);
                if let Some(old) = old {
                    let ty = match target {
                        // The row that the entity had.
                        Target::Def(def) if self.ix.def(def).kind == DefKind::Query => Type::Int {
                            signed: false,
                            bits: 32,
                        },
                        Target::Def(def) => self.record_type(def),
                        _ => Type::Error,
                    };
                    self.declare_local(old, LocalKind::Event, scope, ty);
                }
            }
            Trigger::State { state, variant, .. } => self.state_variant(state, variant),
        }
        if let Some(name) = name {
            self.note(name, |_| Role::NewName);
            self.decl_ref(id);
        }
        self.schedule(schedule, scope);
        self.block(body);
    }

    /// Whether a function is the body of a hook or a timer of a machine.
    pub(super) fn hook(
        &self,
        name: Name,
        span: recs::source::Span,
        body: recs::syntax::ast::BlockId,
    ) -> bool {
        let body = self.ast.block(body).span;
        self.name_text(name) == "_" && body.start > span.start && body.end == span.end
    }

    /// `Trip.Home`, where the machine and its variant are written.
    pub(super) fn machine_variant(&mut self, machine: Name, variant: Name) {
        let target = self.global(machine, Want::State, |_| Role::State);
        let state = match target {
            Target::Def(def) => self.ix.machines.get(&def).copied(),
            _ => None,
        };
        self.note(variant, |_| Role::Variant { state });
        let text = self.name_text(variant);
        let target = state
            .and_then(|state| self.ix.member(state, text))
            .map_or(Target::Unresolved, Target::Def);
        self.push(sp(variant.span), target, Access::Read, Want::Member);
    }

    /// The type of the payload of a variant.
    pub(super) fn payload(&self, variant: Name) -> Type {
        (self.ast.machines.iter())
            .flat_map(|machine| &machine.variants)
            .find(|(name, _)| name.symbol == variant.symbol)
            .and_then(|(_, payload)| self.twins.get(&(*payload)?.symbol))
            .map_or(Type::Error, |&def| self.record_type(def))
    }

    fn function_params(&mut self, id: DefId, params: List<Field>, scope: model::Span) {
        let library = self.ix.def(id).library;
        for field in self.ast.fields(params).to_vec() {
            let ty = if library {
                self.ix.type_name(self.name_text(field.ty.name))
            } else {
                self.note(field.name, |_| Role::NewName);
                self.type_ref(field.ty, true)
            };
            let kind = match field.ty.mode {
                PassMode::Value => LocalKind::Param,
                PassMode::Shared => LocalKind::ParamRef,
                PassMode::Exclusive => LocalKind::ParamMut,
            };
            let local = self.declare_local(field.name, kind, scope, ty);
            self.ix.defs[id as usize].params.push(local);
        }
    }

    fn at_line_start(&self, offset: u32) -> bool {
        let before = &self.text[..offset as usize];
        before[before.rfind('\n').map_or(0, |i| i + 1)..]
            .trim()
            .is_empty()
    }

    pub(super) fn record_type(&self, def: DefId) -> Type {
        Type::Record(DeclId::from_index(def as usize))
    }

    pub(super) fn record_def(&self, name: Name) -> Option<DefId> {
        self.ix.lookup(self.name_text(name)).filter(|&d| {
            matches!(
                self.ix.def(d).kind,
                DefKind::Struct | DefKind::Relation | DefKind::Event | DefKind::Projection
            )
        })
    }

    fn field_decls(&mut self, owner: DefId, fields: List<Field>) {
        let members = self.ix.defs[owner as usize].members.clone();
        for (field, member) in self.ast.fields(fields).to_vec().into_iter().zip(members) {
            self.note(field.name, |_| Role::NewName);
            self.decl_ref(member);
            let ty = self.type_ref(field.ty, false);
            if let Some(default) = field.default {
                let record = self.record_def(field.ty.name);
                self.expr_record(default, Ctx::value(ty), record);
            }
        }
    }

    pub(super) fn type_ref(&mut self, ty: TypeRef, borrow: bool) -> Type {
        self.global(ty.name, Want::Type, |_| Role::Type {
            cast: false,
            borrow,
        });
        let mut result = self.ix.type_name(self.name_text(ty.name));
        for &dim in self.ast.args(ty.dims).to_vec().iter() {
            self.expr(dim, Ctx::value(Type::Error));
            let (length, index) = match self.ast.expression(dim).kind {
                Expr::Name(name) => match self
                    .ix
                    .lookup(self.name_text(name))
                    .map(|def| self.ix.enum_values.get(&def).copied().unwrap_or(def))
                {
                    Some(def) if self.ix.def(def).kind == DefKind::Enum => (
                        self.ix.def(def).members.len() as u32,
                        Some(DeclId::from_index(def as usize)),
                    ),
                    _ => (0, None),
                },
                _ => (
                    self.slice(sp(self.ast.expression(dim).span))
                        .parse()
                        .unwrap_or(0),
                    None,
                ),
            };
            result = self
                .ix
                .arrays
                .iter()
                .position(|array| {
                    array.element == result && array.length == length && array.index == index
                })
                .map_or(Type::Error, |id| Type::Array(recs::ir::ArrayId::new(id)));
        }
        if ty.buffer {
            result = self
                .ix
                .arrays
                .iter()
                .position(|shape| {
                    shape.element == result && shape.length == 1 && shape.index.is_none()
                })
                .map_or(Type::Error, |id| Type::Buffer(recs::ir::ArrayId::new(id)));
        }
        result
    }

    fn schedule(&mut self, schedule: Schedule, scope: model::Span) {
        if let Some(phase) = schedule.phase {
            self.global(phase, Want::Phase, |_| Role::Phase);
        }
        if let Some(query) = schedule.query {
            self.terms(query, Some(scope));
        }
        if let Some(cadence) = schedule.cadence {
            self.header_expr(cadence.period, Type::Duration, false);
        }
        if let Some(condition) = schedule.condition {
            self.header_expr(condition, Type::Bool, true);
        }
        self.orders(schedule.order);
    }

    pub(super) fn header_expr(&mut self, expr: ExprId, expect: Type, condition: bool) {
        let mut ctx = Ctx::value(expect);
        ctx.condition = condition;
        self.expr(expr, ctx);
    }

    pub(super) fn orders(&mut self, order: List<Order>) {
        for order in self.ast.orders(order).to_vec() {
            self.global(order.target, Want::Schedulable, |_| Role::OrderTarget);
        }
    }

    pub(super) fn state_variant(&mut self, state: Name, variant: Name) {
        let target = self.global(state, Want::State, |_| Role::State);
        let state_def = match target {
            Target::Def(def) if self.ix.def(def).kind == DefKind::State => Some(def),
            _ => None,
        };
        self.note(variant, |_| Role::Variant { state: state_def });
        let text = self.name_text(variant);
        let target = state_def
            .and_then(|s| self.ix.member(s, text))
            .map_or(Target::Unresolved, Target::Def);
        self.push(sp(variant.span), target, Access::Read, Want::Member);
    }
}
