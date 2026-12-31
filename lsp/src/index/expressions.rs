//! Expressions, calls and member access.
use super::*;

impl<'a, 's> Walk<'a, 's> {
    pub(super) fn call_site(
        &mut self,
        callee: Callee,
        open: u32,
        end: u32,
        args: &[ExprId],
        names: Option<Vec<Option<String>>>,
    ) {
        let args = args
            .iter()
            .enumerate()
            .map(|(i, &arg)| {
                let node = self.ast.expression(arg);
                Arg {
                    span: sp(node.span),
                    name: names.as_ref().and_then(|n| n.get(i).cloned().flatten()),
                    plain: match node.kind {
                        Expr::Name(name) => Some(self.name_text(name).to_owned()),
                        Expr::Member { field, .. } => Some(self.name_text(field).to_owned()),
                        _ => None,
                    },
                }
            })
            .collect();
        self.ix.calls.push(CallSite {
            callee,
            span: model::Span::new(open, end),
            args,
        });
    }

    /// An expression that may be a record literal of a type known from context.
    pub(super) fn expr_record(&mut self, id: ExprId, ctx: Ctx, record: Option<DefId>) {
        let node = *self.ast.expression(id);
        if let Expr::Record { ty: None, fields } = node.kind {
            self.record(node.span, fields, record);
        } else {
            self.expr(id, ctx);
        }
    }

    pub(super) fn record(
        &mut self,
        span: recs::source::Span,
        fields: List<ValueField>,
        record: Option<DefId>,
    ) {
        self.fold(span);
        let fields = self.ast.values(fields).to_vec();
        let members: Vec<DefId> = record
            .map(|r| self.ix.def(r).members.clone())
            .unwrap_or_default();
        let used: Vec<String> = fields
            .iter()
            .filter_map(|f| f.name.map(|n| self.name_text(n).to_owned()))
            .collect();
        let mut names = Vec::with_capacity(fields.len());
        for (index, field) in fields.iter().enumerate() {
            let member = match field.name {
                Some(name) if self.name_text(name) == ".." => {
                    let ty = record.map_or(Type::Error, |r| {
                        Type::Record(DeclId::from_index(r as usize))
                    });
                    self.expr_record(field.value, Ctx::value(ty), None);
                    names.push(None);
                    continue;
                }
                Some(name) if self.name_text(name) == "__state" => {
                    names.push(None);
                    continue;
                }
                Some(name) if record.is_some_and(|r| self.ix.machines.contains_key(&r)) => {
                    let payload = self.ix.record(self.payload(name));
                    if let Expr::Record { fields, .. } = self.ast.expression(field.value).kind {
                        self.record(self.ast.expression(field.value).span, fields, payload);
                    }
                    names.push(None);
                    continue;
                }
                Some(name) => {
                    let used = used.clone();
                    self.note(name, |_| Role::RecordField { record, used });
                    let text = self.name_text(name);
                    let member = record.and_then(|r| self.ix.member(r, text));
                    let target = member.map_or(Target::Unresolved, Target::Def);
                    self.push(sp(name.span), target, Access::Write, Want::Member);
                    names.push(Some(text.to_owned()));
                    member
                }
                None => {
                    if let Expr::Name(name) = self.ast.expression(field.value).kind {
                        let used = used.clone();
                        self.note(name, |_| Role::RecordField { record, used });
                    }
                    names.push(None);
                    members.get(index).copied()
                }
            };
            let expect = member.map_or(Type::Error, |m| self.ix.def(m).ty);
            let nested = member.and_then(|m| self.ix.record(self.ix.def(m).ty));
            self.expr_record(field.value, Ctx::value(expect), nested);
        }
        if let Some(record) = record {
            let open = self.find_after(span.start, '{');
            let values: Vec<ExprId> = fields.iter().map(|f| f.value).collect();
            self.call_site(Callee::Record(record), open, span.end, &values, Some(names));
        }
    }

    pub(super) fn expr(&mut self, id: ExprId, ctx: Ctx) {
        // Left-associative and postfix chains can exceed the parser's nesting depth.
        if self.expr_depth >= 384 {
            return;
        }
        self.expr_depth += 1;
        self.expr_inner(id, ctx);
        self.expr_depth -= 1;
    }

    fn expr_inner(&mut self, id: ExprId, ctx: Ctx) {
        if let Some((_, scenes)) = self.ast.editor_scenes()
            && let Some(&(base, field)) = scenes.resolved.get(&id)
        {
            self.member(base, field, ctx);
            return;
        }
        if let Some(scene) = self.spawns.get(&id).copied() {
            self.scene(scene, scene.base);
            return;
        }
        if let Expr::Call { callee, args } = self.ast.expression(id).kind
            && let Expr::Name(function) = self.ast.expression(callee).kind
            && let Some((_, component, path)) = (self.ast.optional.iter())
                .find(|(span, ..)| *span == function.span)
                .cloned()
        {
            let args = self.ast.args(args).to_vec();
            self.expr(args[0], Ctx::value(Type::Entity));
            self.key(WorldKey::Component(component));
            let mut owner = self.record_def(component);
            let mut ty = Type::Error;
            for field in path {
                let text = self.name_text(field);
                let member = owner.and_then(|owner| self.ix.member(owner, text));
                let target = member.map_or(Target::Unresolved, Target::Def);
                self.push(sp(field.span), target, Access::Read, Want::Member);
                ty = member.map_or(Type::Error, |member| self.ix.def(member).ty);
                owner = self.ix.record(ty);
            }
            if let Some(&default) = args.get(1) {
                self.expr(default, Ctx::value(ty));
            }
            return;
        }
        let node = *self.ast.expression(id);
        match node.kind {
            Expr::Name(name) if self.name_text(name) == "_" => {}
            Expr::Name(name) => self.value_name(name, &ctx),
            Expr::Bool(_) | Expr::Number(_) => {}
            Expr::Search(index) => self.search(index, node.span),
            Expr::Extent(index) => {
                let extent = self.ast.extents[index as usize].clone();
                let mesh = match self.global(extent.mesh, Want::Prefab, |_| Role::Prefab) {
                    Target::Def(id) => Some(id),
                    _ => None,
                };
                self.scene_args(&extent.args, mesh);
            }
            Expr::If {
                condition,
                then,
                otherwise,
            } => {
                self.expr(condition, Ctx::value(Type::Bool));
                self.expr(then, Ctx::value(ctx.expect));
                self.expr(otherwise, Ctx::value(ctx.expect));
            }
            Expr::Match { scrutinee, arms } => {
                self.expr(scrutinee, Ctx::value(Type::Error));
                let ty = self.type_of(scrutinee);
                for arm in self.ast.value_arms(arms).to_vec() {
                    self.patterns(arm.patterns, ty);
                    self.expr(arm.value, Ctx::value(ctx.expect));
                }
            }
            Expr::ArrayFor {
                index,
                start,
                end,
                item,
            } => {
                let u32_type = Type::Int {
                    signed: false,
                    bits: 32,
                };
                self.expr(start, Ctx::value(u32_type));
                self.expr(end, Ctx::value(u32_type));
                let mark = self.scope.len();
                self.declare_local(
                    index,
                    LocalKind::Let,
                    sp(self.ast.expression(item).span),
                    u32_type,
                );
                self.expr(item, Ctx::value(Type::Error));
                self.scope.truncate(mark);
            }
            Expr::String(parts) => {
                for part in self.ast.parts(parts).to_vec() {
                    if let StringPart::Interpolation(inner) = part {
                        self.expr(inner, Ctx::value(Type::Error));
                    }
                }
            }
            Expr::Group(inner) => {
                let ctx = Ctx {
                    statement: false,
                    ..ctx
                };
                self.expr(inner, ctx)
            }
            Expr::Unary { op, arg } => {
                let expect = if op == Unary::Not {
                    Type::Bool
                } else {
                    ctx.expect
                };
                let mut inner = Ctx::value(expect);
                inner.condition = ctx.condition;
                self.expr(arg, inner);
            }
            Expr::Binary { op, left, right } => {
                let logic = matches!(op, Binary::And | Binary::Or);
                let comparison = matches!(
                    op,
                    Binary::Less
                        | Binary::LessEqual
                        | Binary::Greater
                        | Binary::GreaterEqual
                        | Binary::Equal
                        | Binary::NotEqual
                );
                let left_expect = if logic {
                    Type::Bool
                } else if comparison {
                    Type::Error
                } else {
                    ctx.expect
                };
                let mut left_ctx = Ctx::value(left_expect);
                left_ctx.condition = ctx.condition;
                left_ctx.statement = ctx.statement;
                self.expr(left, left_ctx);
                let right_expect = if logic {
                    Type::Bool
                } else {
                    self.type_of(left)
                };
                let mut right_ctx = Ctx::value(right_expect);
                right_ctx.condition = ctx.condition;
                self.expr(right, right_ctx);
            }
            Expr::Cast { value, ty } => {
                self.expr(value, Ctx::value(Type::Error));
                self.global(ty, Want::Type, |_| Role::Type {
                    cast: true,
                    borrow: false,
                });
            }
            Expr::Call { callee, args } => self.call(node.span, callee, args, ctx),
            Expr::Zero => {}
            // What the compiler writes about a machine: the uses of its
            // variants are listed apart.
            Expr::Member { base, field } if self.name_text(field) == "__state" => {
                if !self.hidden(base) {
                    self.expr(base, ctx);
                }
            }
            Expr::Member { base, .. } if self.hidden(base) => {
                let name = self.slice(sp(node.span));
                if let Some(local) = self.find_local(name) {
                    self.push(
                        sp(node.span),
                        Target::Local(local),
                        Access::Read,
                        Want::Value,
                    );
                }
            }
            Expr::Member { base, field }
                if matches!(self.ast.expression(base).kind, Expr::Name(name)
                    if self.twins.contains_key(&name.symbol)) =>
            {
                let Expr::Name(name) = self.ast.expression(base).kind else {
                    unreachable!()
                };
                self.machine_variant(name, field);
            }
            Expr::Member { base, field } => self.member(base, field, ctx),
            Expr::Access { base, key } => {
                self.expr(base, Ctx::value(Type::Error));
                match key {
                    // An array indexed by a name, not a component access.
                    WorldKey::Component(name)
                        if matches!(self.type_of(base), Type::Array(_) | Type::Buffer(_)) =>
                    {
                        self.value_name(name, &Ctx::value(Type::Error))
                    }
                    _ => self.key(key),
                }
            }
            Expr::Index { base, index } => {
                self.expr(base, Ctx::value(Type::Error));
                self.expr(index, Ctx::value(Type::Error));
            }
            Expr::Array(items) => {
                let expect = match ctx.expect {
                    Type::Array(id) | Type::Buffer(id) => self
                        .ix
                        .arrays
                        .get(id.index())
                        .map_or(Type::Error, |a| a.element),
                    _ => Type::Error,
                };
                for &item in self.ast.args(items).to_vec().iter() {
                    self.expr(item, Ctx::value(expect));
                }
            }
            Expr::Repeat { value, count } => {
                self.expr(value, Ctx::value(Type::Error));
                self.expr(count, Ctx::value(Type::Error));
            }
            Expr::Pair { relation, target } => {
                let role = if ctx.command {
                    Role::CommandArg
                } else {
                    Role::PairRelation
                };
                self.global(relation, Want::Relation, |_| role);
                self.expr(target, Ctx::value(Type::Entity));
            }
            Expr::Record { ty, fields } => {
                let text = self.slice(sp(node.span));
                if text.starts_with('#') {
                    return;
                }
                if text.starts_with("place ") {
                    if let [_, path] = self.ast.values(fields) {
                        self.expr(path.value, Ctx::value(Type::Error));
                    }
                    return;
                }
                let record = ty.and_then(|t| {
                    let expect = ctx.expect;
                    self.global(t, Want::Type, |_| Role::Expr {
                        expect,
                        statement: false,
                        condition: false,
                    });
                    self.record_def(t)
                });
                self.record(node.span, fields, record);
            }
            Expr::Spawn { prefab, entries } => {
                if let Some(prefab) = prefab {
                    self.global(prefab, Want::Prefab, |_| Role::Prefab);
                }
                self.entries(entries);
            }
            Expr::Changed(paths) => {
                for &path in self.ast.args(paths).to_vec().iter() {
                    self.changed_path(path);
                }
            }
        }
    }

    fn changed_path(&mut self, id: ExprId) {
        let node = *self.ast.expression(id);
        match node.kind {
            Expr::Name(name) => {
                self.note(name, |_| Role::ChangedPath);
                self.resolve_value(name, Want::Value);
            }
            Expr::Member { base, field } => {
                self.changed_path(base);
                self.member_ref(base, field);
            }
            _ => {}
        }
    }

    pub(super) fn key(&mut self, key: WorldKey) {
        match key {
            WorldKey::Component(name) => {
                self.global(name, Want::Component, |_| Role::AccessKey);
            }
            WorldKey::Pair { relation, target } => {
                self.global(relation, Want::Relation, |_| Role::PairRelation);
                self.expr(target, Ctx::value(Type::Entity));
            }
        }
    }

    /// Whether an expression is a name that only the compiler wrote.
    pub(super) fn hidden(&self, id: ExprId) -> bool {
        matches!(self.ast.expression(id).kind, Expr::Name(name) if self.name_text(name) == "_")
    }

    pub(super) fn value_name(&mut self, name: Name, ctx: &Ctx) {
        let role = if ctx.command {
            Role::CommandArg
        } else {
            Role::Expr {
                expect: ctx.expect,
                statement: ctx.statement,
                condition: ctx.condition,
            }
        };
        self.note(name, |_| role);
        let want = if ctx.command {
            Want::Component
        } else {
            Want::Value
        };
        self.resolve_value(name, want);
    }

    fn resolve_value(&mut self, name: Name, want: Want) -> Target {
        let text = self.name_text(name);
        let target = if let Some(id) = self.ast.persistent_global(name.symbol) {
            Target::Def(id.index() as DefId)
        } else if self.surface && matches!(text, "u" | "v") {
            Target::Builtin(Builtin::SurfaceAxis)
        } else if let Some(local) = self.find_local(text) {
            Target::Local(local)
        } else if let Some(builtin) = Builtin::value(text)
            && !(builtin.replaceable() && self.ix.lookup(text).is_some())
        {
            Target::Builtin(builtin)
        } else {
            self.ix.lookup(text).map_or(Target::Unresolved, Target::Def)
        };
        self.push(sp(name.span), target, Access::Read, want);
        target
    }

    pub(super) fn call(
        &mut self,
        span: recs::source::Span,
        callee: ExprId,
        args: List<ExprId>,
        ctx: Ctx,
    ) {
        let args = self.ast.args(args).to_vec();
        if let Some((path, mix)) = self.ast.editor_tracks.get(&callee) {
            // Generated calls erase the target and repeat it for every key.
            let mut ty = self.ix.type_name(self.name_text(path[0]));
            let mut owner = self.ix.lookup(self.name_text(path[0]));
            for (i, &part) in path.iter().enumerate() {
                if i > 0 {
                    owner = self
                        .ix
                        .record(ty)
                        .and_then(|d| self.ix.member(d, self.name_text(part)));
                    ty = owner.map_or(Type::Error, |d| self.ix.def(d).ty);
                }
                let access = if i + 1 == path.len() {
                    Access::Write
                } else {
                    Access::Read
                };
                self.push(
                    sp(part.span),
                    owner.map_or(Target::Unresolved, Target::Def),
                    access,
                    if i == 0 {
                        Want::Component
                    } else {
                        Want::Member
                    },
                );
            }
            if let Some(mix) = mix {
                self.resolve_value(*mix, Want::Function);
            }
            if self
                .def
                .is_none_or(|d| self.ix.def(d).kind != DefKind::Animation)
            {
                self.expr(args[0], Ctx::value(Type::Entity));
            }
            self.expr(args[1], Ctx::value(ty));
            for &arg in &args[2..4] {
                if self.ast.expression(arg).span != span {
                    self.expr(arg, Ctx::value(Type::Duration));
                }
            }
            return;
        }
        let callee_node = *self.ast.expression(callee);
        let mut expects: Vec<Type> = Vec::new();
        let mut command = false;
        let site = match callee_node.kind {
            Expr::Name(name) => {
                let role = Role::Expr {
                    expect: ctx.expect,
                    statement: ctx.statement,
                    condition: ctx.condition,
                };
                self.note(name, |_| role);
                match self.resolve_value(name, Want::Function) {
                    Target::Def(def) if self.ix.def(def).kind == DefKind::Function => {
                        let signature = if args.len() <= 1 {
                            self.ix.def(def).primary_overload.unwrap_or(def)
                        } else {
                            def
                        };
                        expects = self
                            .ix
                            .def(signature)
                            .params
                            .iter()
                            .map(|&p| self.ix.local(p).ty)
                            .collect();
                        Some(Callee::Function { def, signature })
                    }
                    Target::Builtin(builtin) if builtin.is_function() => {
                        if matches!(builtin, Builtin::Function(op) if op.row().operands == 2) {
                            expects = vec![ctx.expect, ctx.expect];
                        }
                        Some(Callee::Builtin(builtin))
                    }
                    _ => None,
                }
            }
            Expr::Member { base, field } => {
                let mut base_ctx = Ctx::value(Type::Error);
                base_ctx.statement = ctx.statement;
                self.expr(base, base_ctx);
                let base_ty = self.type_of(base);
                let state = self.state_of(base);
                self.note(field, |_| Role::Member {
                    base: base_ty,
                    state,
                    time: false,
                });
                let builtin = match self.name_text(field) {
                    "add" => Some(Builtin::Add),
                    "remove" => Some(Builtin::Remove),
                    "seconds" => Some(Builtin::Seconds),
                    _ => None,
                };
                let target = builtin.map_or(Target::Unresolved, Target::Builtin);
                self.push(sp(field.span), target, Access::Read, Want::Member);
                command = matches!(builtin, Some(Builtin::Add | Builtin::Remove));
                match builtin {
                    Some(Builtin::Add) => Some(Callee::Add),
                    Some(Builtin::Remove) => Some(Callee::Remove),
                    _ => None,
                }
            }
            _ => {
                self.expr(callee, Ctx::value(Type::Error));
                None
            }
        };
        // `e.add(Data, {..})` and `e.add((Rel, t), {..})` type their record.
        let command_record = if command {
            args.first()
                .and_then(|&first| match self.ast.expression(first).kind {
                    Expr::Name(name) => self.record_def(name),
                    Expr::Pair { relation, .. } => self.record_def(relation),
                    _ => None,
                })
        } else {
            None
        };
        for (index, &arg) in args.iter().enumerate() {
            let mut arg_ctx = Ctx::value(expects.get(index).copied().unwrap_or(Type::Error));
            arg_ctx.command = command && index == 0;
            if command && index == 1 {
                self.expr_record(arg, arg_ctx, command_record);
            } else {
                self.expr(arg, arg_ctx);
            }
        }
        if let Some(site) = site {
            let open = self.find_after(callee_node.span.end, '(');
            self.call_site(site, open, span.end, &args, None);
        }
    }

    fn state_of(&self, base: ExprId) -> Option<DefId> {
        let Expr::Name(name) = self.ast.expression(base).kind else {
            return None;
        };
        let text = self.name_text(name);
        if self.find_local(text).is_some() {
            return None;
        }
        let def = self.ix.lookup(text)?;
        if let Some(&state) = self.ix.machines.get(&def) {
            return Some(state);
        }
        matches!(self.ix.def(def).kind, DefKind::State | DefKind::Enum).then_some(def)
    }

    pub(super) fn member(&mut self, base: ExprId, field: Name, ctx: Ctx) {
        let mut base_ctx = Ctx::value(Type::Error);
        base_ctx.statement = ctx.statement;
        base_ctx.condition = ctx.condition;
        self.expr(base, base_ctx);
        self.member_ref(base, field);
    }

    pub(super) fn child_ref(&mut self, owner: DefId, field: Name) -> Target {
        self.note(field, |_| Role::EntityChildren(owner));
        let target = self
            .ix
            .scene_children
            .get(&owner)
            .and_then(|children| children.get(self.name_text(field)))
            .copied()
            .map_or(Target::Unresolved, Target::Def);
        self.push(sp(field.span), target, Access::Read, Want::Member);
        target
    }

    fn member_ref(&mut self, base: ExprId, field: Name) {
        if let Expr::Name(name) = self.ast.expression(base).kind
            && let Some(&owner) = self.entities.get(&name.symbol)
            && self.find_local(self.name_text(name)).is_none()
        {
            self.child_ref(owner, field);
            return;
        }
        if let Expr::Name(name) = self.ast.expression(base).kind {
            let name = self.name_text(name);
            if self.find_local(name).is_none()
                && let Some(query) = self.ix.lookup(name)
                && self.ix.def(query).kind == DefKind::Query
            {
                self.note(field, |_| Role::QueryMember);
                let target = match self.name_text(field) {
                    "count" => Target::Builtin(Builtin::QueryCount),
                    "nth" => Target::Builtin(Builtin::QueryNth),
                    _ => self
                        .ix
                        .member(query, self.name_text(field))
                        .map_or(Target::Unresolved, Target::Def),
                };
                self.push(sp(field.span), target, Access::Read, Want::Member);
                return;
            }
        }
        let base_ty = match (self.type_of(base), self.ast.expression(base).kind) {
            (Type::Error, Expr::Name(name)) => self
                .find_local(self.name_text(name))
                .map_or(Type::Error, |id| self.ix.local(id).ty),
            (ty, _) => ty,
        };
        let state = self.state_of(base);
        let time = matches!(self.ast.expression(base).kind, Expr::Name(n) if self.name_text(n) == "time" && self.find_local("time").is_none());
        self.note(field, |_| Role::Member {
            base: base_ty,
            state,
            time,
        });
        let text = self.name_text(field);
        let target = if let Some(state) = state {
            self.ix
                .member(state, text)
                .map_or(Target::Unresolved, Target::Def)
        } else if time {
            match text {
                "delta" => Target::Builtin(Builtin::Delta),
                "elapsed" => Target::Builtin(Builtin::Elapsed),
                "spent" => Target::Builtin(Builtin::Spent),
                "step" => Target::Builtin(Builtin::Step),
                "dt" => Target::Builtin(Builtin::Dt),
                "since" => Target::Builtin(Builtin::Since),
                _ => Target::Unresolved,
            }
        } else if text == "value"
            && matches!(base_ty, Type::Record(id) if self.ast.hidden.contains(&id))
        {
            return;
        } else if let Some(record) = self.ix.record(base_ty) {
            self.ix
                .member(record, text)
                .map_or(Target::Unresolved, Target::Def)
        } else {
            Target::Unresolved
        };
        self.push(sp(field.span), target, Access::Read, Want::Member);
    }
}
