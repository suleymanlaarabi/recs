//! Expand `Slider(bind: place) {}` into the usual UI binding and entity
//! handler, and a settings panel into such controls.
use super::*;

/// Each control with the property that shows its value, its request and the
/// field that holds the new value.
const CONTROLS: [(&str, &str, &str, &str); 7] = [
    ("Switch", "checked", "ToggleRequested", "checked"),
    ("Checkbox", "checked", "ToggleRequested", "checked"),
    ("TextInput", "value", "EditRequested", "value"),
    ("Select", "selected", "OptionRequested", "key"),
    ("Tabs", "selected", "TabRequested", "index"),
    ("SliderField", "value", "SliderRequested", "value"),
    ("Slider", "value", "SliderRequested", "value"),
];
/// The fields of `__UiPlace`.
const PLACE: [&str; 3] = ["first", "second", "third"];

/// The base and the parameters of each prefab.
type Prefabs = HashMap<Symbol, (Option<Name>, List<Field>)>;

impl<T: TokenStream> Parser<'_, T> {
    fn ui_entry(&mut self, span: Span, key: &'static str, value: ExprId) -> Entry {
        Entry {
            span,
            key: WorldKey::Component(self.known_name(key, span)),
            value: Some(value),
        }
    }
    fn text_node(&mut self, span: Span) -> ExprId {
        let parts = self.ast.parts.store([StringPart::Text(span)]);
        self.node(span, Expr::String(parts))
    }
    fn settings_child(
        &mut self,
        name: Name,
        entries: Vec<Entry>,
        children: Vec<Item>,
        args: Vec<ValueField>,
    ) -> Item {
        Item::Entity(Rc::new(Scene {
            span: name.span,
            name,
            base: None,
            params: List::default(),
            args,
            entries: self.ast.entries.store(entries),
            children,
            aliases: vec![],
            exposed: vec![],
            handlers: vec![],
        }))
    }
    fn widget(&self, f: &PersistField) -> &'static str {
        let Decl::Global { ty: Some(ty), .. } = self.ast.declaration(f.id).kind else {
            unreachable!()
        };
        if self.is(ty.name, "bool") {
            "Switch"
        } else if self.is(ty.name, "string") {
            "TextInput"
        } else if self
            .ast
            .declarations
            .iter()
            .any(|d| matches!(d.kind,Decl::Enum{name,..} if name.symbol==self.enum_symbol(ty.name)))
        {
            "Select"
        } else {
            "Slider"
        }
    }

    /// Replace each `bind: place` argument of a control by the binding that
    /// shows the place and the handler that writes it.
    pub(super) fn bind_controls(&mut self, scenes: &mut Scenes) {
        let prefabs: Prefabs = (scenes.roots.iter())
            .filter(|(id, _)| matches!(self.ast.declarations[*id].kind, Decl::Prefab { .. }))
            .map(|(_, scene)| (scene.name.symbol, (scene.base, scene.params)))
            .collect();
        for index in 0..scenes.roots.len() {
            let (id, mut scene) = scenes.roots[index].clone();
            if !self.bind_scene(&mut scene, &prefabs, &mut Vec::new(), scenes) {
                continue;
            }
            if let Decl::Prefab { entries, .. } | Decl::Entity { entries, .. } =
                &mut self.ast.declarations[id].kind
            {
                *entries = scene.entries;
            }
            scenes.roots[index].1 = scene;
        }
        for index in 0..scenes.spawns.len() {
            let (id, mut scene) = scenes.spawns[index].clone();
            if !self.bind_scene(&mut scene, &prefabs, &mut Vec::new(), scenes) {
                continue;
            }
            if let Expr::Spawn { entries, .. } = &mut self.ast.expressions[id.index()].kind {
                *entries = scene.entries;
            }
            scenes.spawns[index].1 = scene;
        }
    }

    /// `locals` are the parameters and the loop variables in scope.
    fn bind_scene(
        &mut self,
        scene: &mut Rc<Scene>,
        prefabs: &Prefabs,
        locals: &mut Vec<Symbol>,
        scenes: &mut Scenes,
    ) -> bool {
        let known = locals.len();
        locals.extend(self.ast.fields(scene.params).iter().map(|p| p.name.symbol));
        let mut children = scene.children.clone();
        let mut changed = self.bind_items(&mut children, prefabs, locals, scenes);
        let widget = scene.base.unwrap_or(scene.name);
        let bound = (scene.args.iter())
            .position(|arg| arg.name.is_some_and(|name| self.is(name, "bind")))
            .filter(|_| self.ast.ui.is_some())
            // A prefab can have a parameter of this name.
            .filter(|_| {
                prefabs.get(&widget.symbol).is_none_or(|(_, params)| {
                    !(self.ast.fields(*params).iter()).any(|p| self.is(p.name, "bind"))
                })
            });
        if changed || bound.is_some() {
            Rc::make_mut(scene).children = children;
        }
        if let Some(position) = bound {
            let target = Rc::make_mut(scene).args.remove(position).value;
            let mut kind = Some(widget);
            let mut depth = 0;
            while let Some(name) = kind
                && !CONTROLS.iter().any(|(control, ..)| self.is(name, control))
            {
                kind = prefabs.get(&name.symbol).and_then(|(base, _)| *base);
                depth += 1;
                kind = kind.filter(|_| depth <= prefabs.len());
            }
            if let Some(control) = kind {
                let control = *(CONTROLS.iter())
                    .find(|(name, ..)| self.is(control, name))
                    .unwrap();
                self.bind_control(Rc::make_mut(scene), control, target, locals, scenes);
            } else {
                self.bind_error(widget.span, "`bind:` needs a control that edits a value");
            }
            changed = true;
        }
        locals.truncate(known);
        changed
    }

    fn bind_items(
        &mut self,
        items: &mut [Item],
        prefabs: &Prefabs,
        locals: &mut Vec<Symbol>,
        scenes: &mut Scenes,
    ) -> bool {
        let mut changed = false;
        for item in items {
            changed |= match item {
                Item::Slot(_) => false,
                Item::Entity(scene) => self.bind_scene(scene, prefabs, locals, scenes),
                Item::With(_, inner) => self.bind_items(inner, prefabs, locals, scenes),
                Item::Repeat(name, _, inner) => {
                    locals.push(name.symbol);
                    let changed = self.bind_items(inner, prefabs, locals, scenes);
                    locals.pop();
                    changed
                }
                Item::If(_, then, otherwise) => {
                    self.bind_items(then, prefabs, locals, scenes)
                        | self.bind_items(otherwise, prefabs, locals, scenes)
                }
            };
        }
        changed
    }

    fn bind_error(&mut self, span: Span, message: &'static str) {
        self.diagnostics
            .push(Diagnostic::new("E209", span, message));
    }

    /// The type of a place that a program can write, as far as the
    /// declarations tell.
    fn place_type(&self, place: ExprId) -> Option<TypeRef> {
        let element = |mut ty: TypeRef| {
            // Dimensions go from the innermost.
            let dims = self.ast.args(ty.dims).len();
            if ty.buffer {
                ty.buffer = false;
                return Some(ty);
            }
            (dims == 1).then(|| TypeRef {
                dims: List::default(),
                ..ty
            })
        };
        match self.ast.expression(place).kind {
            Expr::Group(inner) => self.place_type(inner),
            Expr::Name(name) => self
                .ast
                .declarations
                .iter()
                .find_map(|node| match node.kind {
                    Decl::Global {
                        name: found, ty, ..
                    } if found.symbol == name.symbol => ty,
                    _ => None,
                }),
            Expr::Member { base, field } => {
                let owner = self.place_type(base)?;
                self.field_type(owner.name, field)
            }
            Expr::Access {
                base,
                key: WorldKey::Component(key),
            } => match self.place_type(base) {
                Some(ty) if !self.is(ty.name, "entity") => element(ty),
                _ => Some(TypeRef {
                    span: key.span,
                    name: key,
                    mode: PassMode::Value,
                    dims: List::default(),
                    buffer: false,
                }),
            },
            Expr::Index { base, .. } => element(self.place_type(base)?),
            _ => None,
        }
    }
    pub(in crate::syntax::parser) fn field_type(
        &self,
        owner: Name,
        field: Name,
    ) -> Option<TypeRef> {
        self.ast
            .declarations
            .iter()
            .find_map(|node| match node.kind {
                Decl::Struct { name, fields } | Decl::Relation { name, fields, .. }
                    if name.symbol == owner.symbol =>
                {
                    (self.ast.fields(fields).iter())
                        .find(|f| f.name.symbol == field.symbol)
                        .map(|f| f.ty)
                }
                _ => None,
            })
    }

    /// The component of an entity that a place goes through.
    fn place_component(&self, place: ExprId) -> Option<(ExprId, Name)> {
        match self.ast.expression(place).kind {
            Expr::Group(base) | Expr::Member { base, .. } | Expr::Index { base, .. } => {
                self.place_component(base)
            }
            Expr::Access {
                base,
                key: WorldKey::Component(key),
            } => {
                let array = self
                    .place_type(base)
                    .is_some_and(|ty| !self.is(ty.name, "entity"));
                if array {
                    self.place_component(base)
                } else {
                    Some((place, key))
                }
            }
            _ => None,
        }
    }

    /// Copy a place. `from` becomes the alias `to`, and the parameters and
    /// loop variables in its indices are read in `keys`.
    fn copy_place(
        &mut self,
        place: ExprId,
        change: Option<(ExprId, Name)>,
        keys: &mut Option<(ExprId, Vec<Name>)>,
        locals: &[Symbol],
    ) -> ExprId {
        if let Some((from, to)) = change
            && from == place
        {
            return self.node(to.span, Expr::Name(to));
        }
        let Node { span, kind } = *self.ast.expression(place);
        let kind = match kind {
            Expr::Group(base) => Expr::Group(self.copy_place(base, change, keys, locals)),
            Expr::Member { base, field } => Expr::Member {
                base: self.copy_place(base, change, keys, locals),
                field,
            },
            Expr::Access {
                base,
                key: WorldKey::Component(name),
            } if locals.contains(&name.symbol) && keys.is_some() => {
                let base = self.copy_place(base, change, keys, locals);
                let (record, names) = keys.as_mut().unwrap();
                let slot = (names.iter())
                    .position(|n| n.symbol == name.symbol)
                    .unwrap_or_else(|| {
                        names.push(name);
                        names.len() - 1
                    });
                let record = *record;
                let field = self.known_name(PLACE[slot.min(PLACE.len() - 1)], span);
                let index = self.node(
                    span,
                    Expr::Member {
                        base: record,
                        field,
                    },
                );
                Expr::Index { base, index }
            }
            Expr::Access { base, key } => Expr::Access {
                base: self.copy_place(base, change, keys, locals),
                key,
            },
            Expr::Index { base, index } => Expr::Index {
                base: self.copy_place(base, change, keys, locals),
                index,
            },
            _ => return place,
        };
        self.node(span, kind)
    }

    pub(in crate::syntax::parser) fn bind_block(
        &mut self,
        span: Span,
        statements: Vec<Stmt>,
    ) -> BlockId {
        let first = self.ast.statements.len();
        (self.ast.statements).extend(statements.into_iter().map(|kind| Node { span, kind }));
        let ids = (first..self.ast.statements.len()).map(StmtId::from_index);
        self.ast.blocks.push(Node {
            span,
            kind: self.ast.instructions.store(ids.collect::<Vec<_>>()),
        });
        BlockId::from_index(self.ast.blocks.len() - 1)
    }

    /// `if let [&mut] alias = place { body }`
    pub(in crate::syntax::parser) fn bind_let(
        &mut self,
        alias: Name,
        write: bool,
        value: ExprId,
        body: BlockId,
    ) -> Stmt {
        Stmt::If {
            condition: Condition::Let {
                binding: alias,
                borrow: write.then_some(PassMode::Exclusive),
                value,
            },
            body,
            alternative: None,
        }
    }

    /// A function without parameters, for a binding to call.
    fn bind_reader(&mut self, span: Span, result: Name, statements: Vec<Stmt>) -> ExprId {
        let body = self.bind_block(span, statements);
        let name = self.fresh(span);
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Function {
                name,
                constant: false,
                inline: false,
                operator: None,
                params: List::default(),
                result: Some(TypeRef {
                    span,
                    name: result,
                    mode: PassMode::Value,
                    dims: List::default(),
                    buffer: false,
                }),
                body,
            },
        });
        let callee = self.node(span, Expr::Name(name));
        self.node(
            span,
            Expr::Call {
                callee,
                args: List::default(),
            },
        )
    }

    fn bind_control(
        &mut self,
        scene: &mut Scene,
        (kind, prop, event, payload): (&'static str, &'static str, &'static str, &'static str),
        target: ExprId,
        locals: &[Symbol],
        scenes: &mut Scenes,
    ) {
        let span = self.ast.expression(target).span;
        let setting = match self.ast.expression(target).kind {
            Expr::Name(name) => (self.ast.persist.iter())
                .find(|f| {
                    matches!(self.ast.declaration(f.id).kind, Decl::Global { name: g, .. } if g.symbol == name.symbol)
                })
                .cloned(),
            _ => None,
        };
        let Some(ty) = self.place_type(target).filter(|ty| !ty.buffer) else {
            return self.bind_error(
                span,
                "`bind:` needs a global, a field or a component with a declared type",
            );
        };
        let variants = self.ast.declarations.iter().find_map(|d| match d.kind {
            Decl::Enum { name, variants } if name.symbol == self.enum_symbol(ty.name) => {
                Some(variants)
            }
            _ => None,
        });
        let shown = match kind {
            "Switch" | "Checkbox" => "bool",
            "TextInput" => "string",
            "Select" | "Tabs" => "u32",
            _ => "f32",
        };
        let numeric = [
            "f32", "f64", "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64",
        ]
        .iter()
        .any(|name| self.is(ty.name, name));
        let fits = match shown {
            "f32" => numeric,
            "u32" => variants.is_some() || (kind == "Tabs" && self.is(ty.name, "u32")),
            _ => self.is(ty.name, shown),
        };
        if !fits {
            return self.bind_error(span, "use the control that matches the type of this place");
        }
        let shown_ty = self.known_name(shown, span);
        let cast = shown_ty.symbol != ty.name.symbol;
        let component = self.place_component(target);

        // What the control shows.
        let mut display = target;
        if cast {
            display = self.node(
                span,
                Expr::Cast {
                    value: target,
                    ty: shown_ty,
                },
            );
        }
        let mut disabled = None;
        if let Some((access, key)) = component {
            // The entity can be gone, or change its components.
            let alias = self.fresh(span);
            let mut value = self.copy_place(target, Some((access, alias)), &mut None, locals);
            if cast {
                value = self.node(
                    span,
                    Expr::Cast {
                        value,
                        ty: shown_ty,
                    },
                );
            } else if shown == "string" {
                value = self.call_scene(span, "copy", vec![value]);
            }
            let body = self.bind_block(span, vec![Stmt::Return(Some(value))]);
            let read = self.bind_let(alias, false, access, body);
            let nothing = match shown {
                "bool" => Expr::Bool(false),
                "string" => Expr::String(self.ast.parts.store([])),
                _ => Expr::Number(Number::Generated(0)),
            };
            let nothing = self.node(span, nothing);
            display = self.bind_reader(span, shown_ty, vec![read, Stmt::Return(Some(nothing))]);
            let [yes, no] = [true, false].map(|v| self.node(span, Expr::Bool(v)));
            let body = self.bind_block(span, vec![Stmt::Return(Some(no))]);
            let bool_ty = self.known_name("bool", span);
            let alias = self.fresh(key.span);
            let has = self.bind_let(alias, false, access, body);
            disabled = Some(self.bind_reader(span, bool_ty, vec![has, Stmt::Return(Some(yes))]));
        }

        // What it writes.
        let binding = self.fresh(span);
        let base = self.node(span, Expr::Name(binding));
        let field = self.known_name(payload, span);
        let mut value = self.node(span, Expr::Member { base, field });
        if cast {
            let float = ["f64"].iter().any(|name| self.is(ty.name, name));
            if kind.starts_with("Slider") && !float {
                // The nearest integer.
                let two = self.node(span, Expr::Number(Number::Generated(2)));
                let one = self.node(span, Expr::Number(Number::Generated(1)));
                let half = self.node(
                    span,
                    Expr::Binary {
                        op: Binary::Divide,
                        left: one,
                        right: two,
                    },
                );
                let sum = self.node(
                    span,
                    Expr::Binary {
                        op: Binary::Add,
                        left: value,
                        right: half,
                    },
                );
                value = self.call_scene(span, "floor", vec![sum]);
            }
            value = self.node(span, Expr::Cast { value, ty: ty.name });
        } else if shown == "string" {
            value = self.call_scene(span, "copy", vec![value]);
        }
        let record = self.fresh(span);
        let record_value = self.node(span, Expr::Name(record));
        let mut keys = Some((record_value, Vec::new()));
        let alias = component.map(|(access, _)| (access, self.fresh(span)));
        let place = self.copy_place(target, alias, &mut keys, locals);
        let mut write = Stmt::Assign {
            target: place,
            value,
            op: Assign::Set,
        };
        if let Some((access, alias)) = alias {
            let access = self.copy_place(access, None, &mut keys, locals);
            let body = self.bind_block(span, vec![write]);
            write = self.bind_let(alias, true, access, body);
        }
        let names = keys.unwrap().1;
        if names.len() > PLACE.len() {
            return self.bind_error(
                span,
                "`bind:` reads at most three loop variables or parameters",
            );
        }
        let mut entries = self.ast.entries.get(scene.entries).to_vec();
        if !names.is_empty() {
            // The handler is shared: each control holds its own indices.
            let part = self.known_name("__UiPlace", self.ast.ui.unwrap());
            let own = self.known_name("target", span);
            let own = self.node(span, Expr::Member { base, field: own });
            let access = self.node(
                span,
                Expr::Access {
                    base: own,
                    key: WorldKey::Component(part),
                },
            );
            let body = self.bind_block(span, vec![write]);
            write = self.bind_let(record, false, access, body);
            let index_ty = self.known_name("u32", span);
            let mut values = Vec::new();
            for (name, field) in names.into_iter().zip(PLACE) {
                let index = self.node(span, Expr::Name(name));
                let value = self.node(
                    span,
                    Expr::Cast {
                        value: index,
                        ty: index_ty,
                    },
                );
                let name = Some(self.known_name(field, span));
                values.push(ValueField { name, value });
            }
            let fields = self.ast.values.store(values);
            let value = self.node(span, Expr::Record { ty: None, fields });
            entries.push(Entry {
                span,
                key: WorldKey::Component(part),
                value: Some(value),
            });
        }
        let body = self.bind_block(span, vec![write]);
        scene.handlers.insert(
            0,
            SceneHandler {
                event: self.known_name(event, span),
                binding: Some(binding),
                body,
                captures: List::default(),
            },
        );

        let mut generated = vec![(prop, display, true)];
        generated.extend(disabled.map(|value| ("disabled", value, true)));
        if kind.starts_with("Slider")
            && let Some(f) = &setting
        {
            if let Some([min, max]) = f.bounds {
                generated.extend([("min", min, false), ("max", max, false)]);
            }
            generated.extend(f.step.map(|step| ("step", step, false)));
        }
        for (key, value, reactive) in generated {
            // The program can set the rest itself.
            let set = (entries.iter())
                .any(|e| matches!(e.key, WorldKey::Component(name) if self.is(name, key)));
            if set && key != prop {
                continue;
            }
            if reactive {
                scenes.reactive.insert(value);
            }
            entries.push(self.ui_entry(span, key, value));
        }
        scene.entries = self.ast.entries.store(entries);
        if kind == "Select" && scene.children.is_empty() {
            for variant in self.ast.variants(variants.unwrap()).to_vec() {
                let label = self.text_node(variant.span);
                let base = self.node(span, Expr::Name(ty.name));
                let v = self.node(
                    span,
                    Expr::Member {
                        base,
                        field: variant,
                    },
                );
                let u32_ty = self.known_name("u32", span);
                let key = self.node(
                    span,
                    Expr::Cast {
                        value: v,
                        ty: u32_ty,
                    },
                );
                let option = self.known_name("Option", variant.span);
                let entries = vec![
                    self.ui_entry(span, "key", key),
                    self.ui_entry(span, "label", label),
                ];
                let child = self.settings_child(option, entries, vec![], vec![]);
                scene.children.push(child);
            }
        }
    }
    pub(super) fn settings_panel(&mut self, name: Name) -> Parsed<Item> {
        self.bump();
        let group = self.name()?;
        self.require(Kind::RParen, "expected SettingsPanel(Group)")?;
        self.require(Kind::LBrace, "expected an empty panel body")?;
        self.require(Kind::RBrace, "expected an empty panel body")?;
        let mut children = Vec::new();
        for f in self
            .ast
            .persist
            .clone()
            .into_iter()
            .filter(|f| f.scope == 0 && f.group.symbol == group.symbol)
        {
            let span = f.field.span;
            let target = self.node(span, Expr::Name(group));
            let target = self.node(
                span,
                Expr::Member {
                    base: target,
                    field: f.field,
                },
            );
            let kind = self.widget(&f);
            let widget = self.known_name(kind, span);
            let bind = self.known_name("bind", span);
            let args = vec![ValueField {
                name: Some(bind),
                value: target,
            }];
            let control = self.settings_child(widget, vec![], vec![], args);
            let label = f.label.unwrap_or_else(|| self.text_node(span));
            let mut entries = vec![self.ui_entry(span, "label", label)];
            if let Some(desc) = f.description {
                entries.push(self.ui_entry(span, "description", desc));
            }
            let field = self.known_name("Field", span);
            children.push(self.settings_child(field, entries, vec![control], vec![]));
        }
        if children.is_empty() {
            return self.expected("expected a previously declared settings group");
        }
        let panel = self.known_name("Panel", name.span);
        Ok(self.settings_child(panel, vec![], children, vec![]))
    }
}
