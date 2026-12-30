//! Scenes and prefabs: parts, entries, properties and aliases.
use super::*;

impl<'a, 's> Walk<'a, 's> {
    pub(super) fn scene_members(&mut self, owner: DefId, scene: &Scene) {
        self.def = Some(owner);
        for param in self.ast.fields(scene.params) {
            let ty = self.ix.type_name(self.name_text(param.ty.name));
            let local = self.declare_local(param.name, LocalKind::Param, sp(scene.span), ty);
            self.ix.defs[owner as usize].params.push(local);
        }
        self.scope.clear();
        for alias in &scene.aliases {
            if alias.name.span == alias.field.unwrap_or(alias.component).span {
                continue;
            }
            let ty = self
                .record_def(alias.component)
                .map_or(Type::Error, |component| match alias.field {
                    Some(field) => self
                        .ix
                        .member(component, self.name_text(field))
                        .map_or(Type::Error, |id| self.ix.def(id).ty),
                    None => self.record_type(component),
                });
            let id = self.member_def(
                owner,
                DefKind::Field,
                alias.name,
                sp(alias.name.span),
                ty,
                false,
            );
            self.ix.defs[owner as usize].members.push(id);
            self.decl_ref(id);
        }
    }

    fn is_scene_base(&self, name: Name) -> bool {
        self.ix.lookup(self.name_text(name)).is_some_and(|id| {
            let def = self.ix.def(id);
            def.kind == DefKind::Prefab
                || def.library && !scene_properties(|key| key == def.name).is_empty()
        })
    }

    pub(super) fn scene_base(&self, scene: &Scene, prefab: bool) -> Option<Name> {
        scene
            .base
            .or_else(|| (!prefab && self.is_scene_base(scene.name)).then_some(scene.name))
    }

    pub(super) fn scene_args(&mut self, args: &[ValueField], base: Option<DefId>) {
        for arg in args {
            let param = arg.name.and_then(|name| {
                let key = self.name_text(name);
                let param = base.and_then(|id| {
                    self.ix
                        .def(id)
                        .params
                        .iter()
                        .copied()
                        .find(|&param| self.ix.local(param).name == key)
                });
                self.push(
                    sp(name.span),
                    param.map_or(Target::Unresolved, Target::Local),
                    Access::Read,
                    Want::Member,
                );
                param
            });
            let ty = param.map_or(Type::Error, |param| self.ix.local(param).ty);
            self.expr_record(arg.value, Ctx::value(ty), self.ix.record(ty));
        }
    }

    /// A part of a mesh.
    pub(super) fn part(&mut self, scene: &Scene) {
        let kind = scene.base.unwrap_or(scene.name);
        let text = self.name_text(kind);
        let own = MESH_PARTS.iter().find(|(name, _)| *name == text);
        let base = if own.is_some() && self.ix.lookup(text).is_none() {
            self.note(kind, |_| Role::MeshPart);
            None
        } else {
            match self.global(kind, Want::Prefab, |_| Role::MeshPart) {
                Target::Def(id) => Some(id),
                _ => None,
            }
        };
        self.scene_args(&scene.args, base);
        let entries = self.ast.entries(scene.entries);
        self.part_entries(entries, own.map_or(&[], |own| own.1));
        self.scene_items(&scene.children, scene.span.end);
    }

    fn part_entries(&mut self, entries: &[Entry], own: &[&'static str]) {
        let mut listed: Vec<String> = Vec::new();
        for entry in entries {
            let WorldKey::Component(key) = entry.key else {
                continue;
            };
            let text = self.name_text(key).to_owned();
            let known = listed.clone();
            if let Some(surface) = self
                .ix
                .lookup(&text)
                .filter(|id| self.ix.surfaces.contains(id))
            {
                self.global(key, Want::Component, |_| Role::PartProperty {
                    properties: Vec::new(),
                });
                if let Some(value) = entry.value {
                    self.expr_record(value, Ctx::value(Type::Error), Some(surface));
                }
                listed.push(text);
                continue;
            }
            self.note(key, |_| Role::PartProperty {
                properties: PART_PROPERTIES
                    .iter()
                    .chain(own)
                    .copied()
                    .filter(|name| known.iter().all(|used| used != name))
                    .collect(),
            });
            if let Some(value) = entry.value {
                let record = match text.as_str() {
                    "position" | "scale" | "look_at" => Some("Vec3"),
                    "rotation" => Some("Quat"),
                    "color" => Some("Color"),
                    _ => None,
                };
                let record = record.and_then(|name| self.ix.lookup(name));
                self.surface = text == "at";
                let angles = text == "rotation"
                    && matches!(self.ast.expression(value).kind,
                        Expr::Record { ty: None, fields } if self.ast.values(fields).len() == 3);
                self.expr_record(value, Ctx::value(Type::Error), record.filter(|_| !angles));
                self.surface = false;
            }
            listed.push(text);
        }
    }

    pub(super) fn scene(&mut self, scene: &Scene, base: Option<Name>) -> Vec<String> {
        let base = base.and_then(
            |name| match self.global(name, Want::Prefab, |_| Role::Prefab) {
                Target::Def(id) => Some(id),
                _ => None,
            },
        );
        if let (Some(owner), Some(base)) = (self.def, base)
            && self
                .scenes
                .get(&(owner as usize))
                .is_some_and(|root| std::ptr::eq(*root, scene))
        {
            self.ix.scene_bases.insert(owner, base);
        }
        self.scene_args(&scene.args, base);
        for alias in &scene.aliases {
            self.global(alias.component, Want::Component, |_| Role::AccessKey);
            if let Some(field) = alias.field {
                let member = self
                    .record_def(alias.component)
                    .and_then(|id| self.ix.member(id, self.name_text(field)));
                self.push(
                    sp(field.span),
                    member.map_or(Target::Unresolved, Target::Def),
                    Access::Read,
                    Want::Member,
                );
            }
        }
        for alias in &scene.exposed {
            let target = self.exposed_property(scene, alias);
            self.push(
                sp(alias.field.unwrap_or(alias.component).span),
                target.unwrap_or(Target::Unresolved),
                Access::Read,
                Want::Member,
            );
        }
        let listed = self.scene_entries(self.ast.entries(scene.entries), base);
        for handler in &scene.handlers {
            let mark = self.scope.len();
            let target = self.global(handler.event, Want::Event, |_| Role::EntityTrigger);
            if let Some(binding) = handler.binding {
                self.note(binding, |this| Role::EventBinding {
                    event: this.name_text(handler.event).to_owned(),
                });
                let ty = match target {
                    Target::Def(id) => self.record_type(id),
                    _ => Type::Error,
                };
                self.declare_local(
                    binding,
                    LocalKind::Event,
                    sp(self.ast.block(handler.body).span),
                    ty,
                );
            }
            self.block(handler.body);
            self.scope.truncate(mark);
        }
        self.scene_items(&scene.children, scene.span.end);
        listed
    }

    pub(super) fn patterns(&mut self, patterns: recs::syntax::ast::List<Pattern>, ty: Type) {
        let owner = match ty {
            Type::Enum(id) if id.index() < self.ix.defs.len() => Some(id.index() as DefId),
            _ => (self.ix.record(ty)).and_then(|record| self.ix.machines.get(&record).copied()),
        };
        for pattern in self.ast.patterns(patterns).to_vec() {
            match pattern {
                Pattern::Variant(name) => {
                    let text = self.name_text(name);
                    let target = owner
                        .and_then(|owner| self.ix.member(owner, text))
                        .map_or(Target::Unresolved, Target::Def);
                    self.push(sp(name.span), target, Access::Read, Want::Value);
                }
                Pattern::Value(expr) => self.expr(expr, Ctx::value(ty)),
                Pattern::Wildcard(_) => {}
            }
        }
    }

    pub(super) fn scene_items(&mut self, items: &[SceneItem], end: u32) {
        for item in items {
            match item {
                SceneItem::Slot(_) => {}
                SceneItem::Entity(scene) if self.in_mesh => self.part(scene),
                SceneItem::Entity(scene) => {
                    self.scene(scene, self.scene_base(scene, false));
                }
                SceneItem::With(entries, children) => {
                    if self.in_mesh {
                        self.part_entries(entries, &[]);
                    } else {
                        self.scene_entries(entries, None);
                    }
                    self.scene_items(children, end);
                }
                SceneItem::Repeat(var, iteration, children) => {
                    let ty = match iteration {
                        SceneIteration::Query { query, bindings, key, order } => {
                            let mark = self.scope.len();
                            let target = self.global(*query, Want::Query, |_| Role::Query);
                            let types = match target {
                                Target::Def(def) => self.query_binding_types(def),
                                _ => Vec::new(),
                            };
                            for (i, &name) in bindings.iter().enumerate() {
                                self.declare_local(name, LocalKind::SceneIteration,
                                    model::Span::new(name.span.end, end),
                                    types.get(i).copied().unwrap_or(Type::Error));
                            }
                            for &name in key {
                                self.value_name(name, &Ctx::value(Type::Entity));
                            }
                            if let Some(value) = order {
                                self.expr(*value, Ctx::value(Type::Error));
                            }
                            self.scene_items(children, end);
                            self.scope.truncate(mark);
                            continue;
                        }
                        SceneIteration::Range(from, to) => {
                            let ty = Type::Int {
                                signed: false,
                                bits: 32,
                            };
                            let span = model::Span::new(
                                self.ast.expression(*from).span.start,
                                self.ast.expression(*to).span.end,
                            );
                            self.ix.scene_ranges.push(span);
                            for &bound in [from, to] {
                                self.expr(bound, Ctx::value(ty));
                            }
                            ty
                        }
                        SceneIteration::List(values) => {
                            let mut types = values.iter().map(|&value| self.type_of(value));
                            let first = types.next().unwrap_or(Type::Error);
                            let ty = if types.all(|ty| ty == first) {
                                first
                            } else {
                                Type::Error
                            };
                            for &value in values {
                                self.expr(value, Ctx::value(Type::Error));
                            }
                            ty
                        }
                        SceneIteration::Array(value) => {
                            if let Expr::Name(query) = self.ast.expression(*value).kind
                                && self.ast.declarations().any(|(_, d)| matches!(d.kind, Decl::Query { name, .. } if name.symbol == query.symbol))
                            {
                                self.global(query, Want::Query, |_| Role::Query);
                                Type::Entity
                            } else {
                                self.expr(*value, Ctx::value(Type::Error));
                                match self.type_of(*value) {
                                    Type::Array(id) => self.ix.arrays[id.index()].element,
                                    _ => Type::Error,
                                }
                            }
                        }
                    };
                    let mark = self.scope.len();
                    self.declare_local(
                        *var,
                        LocalKind::SceneIteration,
                        model::Span::new(var.span.end, end),
                        ty,
                    );
                    self.scene_items(children, end);
                    self.scope.truncate(mark);
                }
                SceneItem::If(condition, then, otherwise) => {
                    self.expr(*condition, Ctx::value(Type::Bool));
                    self.scene_items(then, end);
                    self.scene_items(otherwise, end);
                }
            }
        }
    }

    /// What `expose child.property` gives access to: a property of the prefab
    /// of the child, or one of its components.
    fn exposed_property(&self, scene: &Scene, alias: &SceneAlias) -> Option<Target> {
        let field = alias.field?;
        let key = self.name_text(field);
        let child = scene.child(alias.component)?;
        let base = self.ix.lookup(self.name_text(child.base?))?;
        self.property(base, key)
            .or_else(|| self.record_def(field).map(Target::Def))
    }

    pub(super) fn property(&self, mut base: DefId, key: &str) -> Option<Target> {
        for _ in 0..48 {
            let def = self.ix.def(base);
            if def.library && def.kind == DefKind::Struct {
                if scene_properties(|name| name == def.name).contains(&key) {
                    return if def.name == "Window" && key == "size" {
                        Some(Target::Builtin(Builtin::WindowSize))
                    } else {
                        self.ix.member(base, key).map(Target::Def)
                    };
                }
                if def.name != "Window"
                    && !scene_properties(|name| name == def.name).is_empty()
                    && TRANSFORM_PROPERTIES.contains(&key)
                {
                    return if key == "look_at" {
                        Some(Target::Builtin(Builtin::LookAtProperty))
                    } else {
                        self.ix
                            .lookup("Transform3d")
                            .and_then(|id| self.ix.member(id, key))
                            .map(Target::Def)
                    };
                }
            }
            let scene = self.prefabs.get(&base)?;
            if let Some(alias) = self.ix.member(base, key) {
                return Some(Target::Def(alias));
            }
            if let Some(alias) = scene
                .aliases
                .iter()
                .find(|alias| self.name_text(alias.name) == key)
            {
                let component = self.ix.lookup(self.name_text(alias.component))?;
                return match alias.field {
                    Some(field) => self
                        .ix
                        .member(component, self.name_text(field))
                        .map(Target::Def),
                    None => Some(Target::Def(component)),
                };
            }
            if let Some(alias) =
                (scene.exposed.iter()).find(|alias| self.name_text(alias.name) == key)
            {
                return self.exposed_property(scene, alias);
            }
            base = self.ix.lookup(self.name_text(scene.base?))?;
        }
        None
    }

    /// World entries of an entity, prefab or spawn. Returns the listed keys.
    pub(super) fn entries(&mut self, entries: List<Entry>) -> Vec<String> {
        self.scene_entries(self.ast.entries(entries), None)
    }

    fn property_completions(&self, base: Option<DefId>) -> Vec<(String, DefId, Option<String>)> {
        let Some(root) = base else { return Vec::new() };
        let mut current = Some(root);
        let mut properties = Vec::new();
        let mut defaults = HashMap::new();
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = current
            && seen.insert(id)
            && let Some(scene) = self.prefabs.get(&id)
        {
            for entry in self.ast.entries(scene.entries) {
                if let WorldKey::Component(key) = entry.key
                    && let Some(value) = entry.value
                    && let Some(text) = self.ast.scene_value_text(self.source, value)
                {
                    defaults.entry(self.name_text(key)).or_insert(text);
                }
            }
            for alias in scene.aliases.iter().chain(&scene.exposed) {
                let key = self.name_text(alias.name);
                if let Some(Target::Def(field)) = self.property(root, key) {
                    properties.push((
                        key.to_owned(),
                        field,
                        defaults.get(key).map(|s| s.to_string()),
                    ));
                }
            }
            current = scene.base.and_then(|b| self.ix.lookup(self.name_text(b)));
        }
        properties
    }

    fn scene_entries(&mut self, entries: &[Entry], base: Option<DefId>) -> Vec<String> {
        let library = self.def.is_some_and(|id| self.ix.def(id).library);
        let mut listed = Vec::new();
        for entry in entries {
            let record = match entry.key {
                WorldKey::Component(name) => {
                    if library {
                        listed.push(self.name_text(name).to_owned());
                        continue;
                    }
                    if let Some(target) =
                        base.and_then(|id| self.property(id, self.name_text(name)))
                    {
                        self.push(sp(name.span), target, Access::Write, Want::Member);
                        if let Some(value) = entry.value {
                            let record = match target {
                                Target::Def(id) if self.ix.def(id).kind == DefKind::Field => {
                                    self.ix.record(self.ix.def(id).ty)
                                }
                                Target::Def(id) => Some(id),
                                _ => None,
                            };
                            let expected = match target {
                                Target::Def(id) => self.ix.def(id).ty,
                                _ => Type::Error,
                            };
                            if let Expr::Name(cursor) = self.ast.expression(value).kind
                                && self.is_cursor(cursor)
                                && self.ix.lookup("Transform3d").is_some()
                                && !self
                                    .ast
                                    .scene_value_text(self.source, value)
                                    .is_some_and(|s| s.starts_with("bind "))
                            {
                                self.note(cursor, |_| Role::PropertyValue { expect: expected });
                            }
                            self.expr_record(value, Ctx::value(expected), record);
                        }
                        listed.push(self.name_text(name).to_owned());
                        continue;
                    }
                    let snapshot = listed.clone();
                    self.global(name, Want::Component, move |walk| Role::WorldKey {
                        properties: walk.property_completions(base),
                        listed: snapshot,
                    });
                    listed.push(self.name_text(name).to_owned());
                    self.record_def(name)
                }
                WorldKey::Pair { .. } if library => continue,
                WorldKey::Pair { relation, target } => {
                    self.global(relation, Want::Relation, |_| Role::PairRelation);
                    self.expr(target, Ctx::value(Type::Entity));
                    listed.push(format!(
                        "({}, {})",
                        self.name_text(relation),
                        self.slice(sp(self.ast.expression(target).span))
                    ));
                    self.record_def(relation)
                }
            };
            if let Some(value) = entry.value {
                self.expr_record(value, Ctx::value(Type::Error), record);
            }
        }
        listed
    }
}
