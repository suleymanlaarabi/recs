//! Expand a settings control into the usual UI binding and entity handler.
use super::*;

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn bound_setting(&mut self, target: ExprId) -> Parsed<PersistField> {
        if let Expr::Member { base, field } = self.ast.expression(target).kind
            && let Expr::Name(group) = self.ast.expression(base).kind
            && let Some(f) = self.ast.persist.iter().find(|f| {
                f.scope == 0 && group.symbol == f.group.symbol && field.symbol == f.field.symbol
            })
        {
            return Ok(f.clone());
        }
        self.expected("bind a previously declared setting")
    }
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
        handlers: Vec<SceneHandler>,
    ) -> Item {
        Item::Entity(Rc::new(Scene {
            span: name.span,
            name,
            base: None,
            params: List::default(),
            args: vec![],
            entries: self.ast.entries.store(entries),
            children,
            aliases: vec![],
            exposed: vec![],
            handlers,
        }))
    }
    fn widget(&self, f: &PersistField) -> (&'static str, Name) {
        let Decl::Global { ty: Some(ty), .. } = self.ast.declaration(f.id).kind else {
            unreachable!()
        };
        (
            if self.is(ty.name, "bool") {
                "Switch"
            } else if self.is(ty.name, "string") {
                "TextInput"
            } else if self
                .ast
                .declarations
                .iter()
                .any(|d| matches!(d.kind,Decl::Enum{name,..} if name.symbol==ty.name.symbol))
            {
                "Select"
            } else {
                "Slider"
            },
            ty.name,
        )
    }
    pub(super) fn setting_control(
        &mut self,
        widget: Name,
        target: ExprId,
        f: &PersistField,
        handlers: &mut Vec<SceneHandler>,
        children: &mut Vec<Item>,
    ) -> Parsed<()> {
        let span = widget.span;
        let (kind, ty) = self.widget(f);
        if !self.is(widget, kind) {
            return self.expected("use the setting's matching control type");
        }
        let (prop, event, payload) = match kind {
            "Switch" => ("checked", "ToggleRequested", "checked"),
            "TextInput" => ("value", "EditRequested", "value"),
            "Select" => ("selected", "OptionRequested", "key"),
            _ => ("value", "SliderRequested", "value"),
        };
        let binding = self.fresh(span);
        let base = self.node(span, Expr::Name(binding));
        let field = self.known_name(payload, span);
        let mut value = self.node(span, Expr::Member { base, field });
        let mut display = target;
        if kind == "Slider" || kind == "Select" {
            let display_ty = self.known_name(if kind == "Slider" { "f32" } else { "u32" }, span);
            if display_ty.symbol != ty.symbol {
                display = self.node(
                    span,
                    Expr::Cast {
                        value: target,
                        ty: display_ty,
                    },
                );
                value = self.node(span, Expr::Cast { value, ty });
            }
        }
        if kind == "TextInput" {
            value = self.call_scene(span, "copy", vec![value]);
        }
        self.scenes.reactive.insert(display);
        let entry = self.ui_entry(span, prop, display);
        self.ast.entries.push(entry);
        if kind == "Slider" {
            if let Some([min, max]) = f.bounds {
                for (key, n) in [("min", min), ("max", max)] {
                    let entry = self.ui_entry(span, key, n);
                    self.ast.entries.push(entry);
                }
            }
            if let Some(step) = f.step {
                let entry = self.ui_entry(span, "step", step);
                self.ast.entries.push(entry);
            }
        }
        if kind == "Select" {
            let variants = self
                .ast
                .declarations
                .iter()
                .find_map(|d| match d.kind {
                    Decl::Enum { name, variants } if name.symbol == ty.symbol => Some(variants),
                    _ => None,
                })
                .unwrap();
            for variant in self.ast.variants(variants).to_vec() {
                let label = self.text_node(variant.span);
                let base = self.node(span, Expr::Name(ty));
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
                children.push(self.settings_child(option, entries, vec![], vec![]));
            }
        }
        let stmt = StmtId::from_index(self.ast.statements.len());
        self.ast.statements.push(Node {
            span,
            kind: Stmt::Assign {
                target,
                value,
                op: Assign::Set,
            },
        });
        let body = BlockId::from_index(self.ast.blocks.len());
        self.ast.blocks.push(Node {
            span,
            kind: self.ast.instructions.store([stmt]),
        });
        handlers.push(SceneHandler {
            event: self.known_name(event, span),
            binding: Some(binding),
            body,
            captures: List::default(),
        });
        Ok(())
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
            let (kind, _) = self.widget(&f);
            let widget = self.known_name(kind, span);
            let mark = self.ast.entries.mark();
            let (mut handlers, mut options) = (vec![], vec![]);
            self.setting_control(widget, target, &f, &mut handlers, &mut options)?;
            let entries = self.ast.entries.finish(mark);
            let control = self.settings_child(
                widget,
                self.ast.entries(entries).to_vec(),
                options,
                handlers,
            );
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
