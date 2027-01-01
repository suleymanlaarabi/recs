//! Values of scene properties: colors, substitution and shorthand forms.
use super::*;

pub(super) type Bindings = HashMap<Symbol, ExprId>;

impl<T: TokenStream> Parser<'_, T> {
    pub(in crate::syntax::parser) fn hex_color(&mut self) -> Parsed<ExprId> {
        let span = self.bump().span(self.file);
        let rgb = u32::from_str_radix(&self.source[span.range()][1..], 16).unwrap();
        let alpha = span.end - span.start == 9;
        let span = self.synthetic.unwrap_or(span);
        let shifts: &[u32] = if alpha { &[24, 16, 8, 0] } else { &[16, 8, 0] };
        let fields: Vec<_> = shifts
            .iter()
            .map(|shift| ValueField {
                name: None,
                value: self.node(span, Expr::Number(Number::Generated((rgb >> shift) & 255))),
            })
            .collect();
        let ty = Some(self.known_name(if alpha { "UiPaint" } else { "Color" }, span));
        let fields = self.ast.values.store(fields);
        Ok(self.node(span, Expr::Record { ty, fields }))
    }

    pub(in crate::syntax::parser) fn issue(&mut self, span: Span, message: &'static str) {
        self.diagnostics
            .push(Diagnostic::new("E209", span, message));
    }

    pub(in crate::syntax::parser) fn is(&self, name: Name, text: &str) -> bool {
        self.symbols.get(text) == Some(&name.symbol)
    }

    /// Whether `name` was made by `fresh`. Such names share the `_` source.
    pub(super) fn generated(&self, name: Name) -> bool {
        self.symbols.get("_").is_some_and(|&placeholder| {
            placeholder != name.symbol
                && self.ast.symbols[placeholder.index()] == self.ast.symbols[name.symbol.index()]
        })
    }

    /// Replace bound names. An expression without one keeps its identity, so
    /// every instance of a prefab shares it.
    pub(super) fn substitute(&mut self, id: ExprId, bindings: &Bindings) -> ExprId {
        if bindings.is_empty() || !self.mentions_any(id, bindings) {
            return id;
        }
        let Node { span, kind } = *self.ast.expression(id);
        if self.depth >= MAX_DEPTH {
            self.issue(span, "scene expression nesting limit reached");
            return id;
        }
        self.depth += 1;
        let result = match kind {
            Expr::Name(name) => bindings.get(&name.symbol).copied().unwrap_or(id),
            Expr::Number(_) | Expr::Bool(_) => id,
            _ => {
                let mut sub = |v| self.substitute(v, bindings);
                let kind = match kind {
                    Expr::Group(v) => Expr::Group(sub(v)),
                    Expr::Unary { op, arg } => Expr::Unary { op, arg: sub(arg) },
                    Expr::Binary { op, left, right } => Expr::Binary {
                        op,
                        left: sub(left),
                        right: sub(right),
                    },
                    Expr::Cast { value, ty } => Expr::Cast {
                        value: sub(value),
                        ty,
                    },
                    Expr::Member { base, field } => Expr::Member {
                        base: sub(base),
                        field,
                    },
                    Expr::Call { callee, args } => {
                        let mut args = self.ast.args(args).to_vec();
                        for arg in &mut args {
                            *arg = self.substitute(*arg, bindings);
                        }
                        Expr::Call {
                            callee,
                            args: self.ast.args.store(args),
                        }
                    }
                    Expr::Record { ty, fields } => {
                        let mut fields = self.ast.values(fields).to_vec();
                        for field in &mut fields {
                            field.value = self.substitute(field.value, bindings);
                        }
                        Expr::Record {
                            ty,
                            fields: self.ast.values.store(fields),
                        }
                    }
                    Expr::String(parts) => {
                        let mut parts = self.ast.parts(parts).to_vec();
                        for part in &mut parts {
                            if let StringPart::Interpolation(v) = part {
                                *v = self.substitute(*v, bindings);
                            }
                        }
                        Expr::String(self.ast.parts.store(parts))
                    }
                    Expr::Array(items) => {
                        let mut items = self.ast.args(items).to_vec();
                        for item in &mut items {
                            *item = self.substitute(*item, bindings);
                        }
                        Expr::Array(self.ast.args.store(items))
                    }
                    Expr::Repeat { value, count } => Expr::Repeat {
                        value: sub(value),
                        count: sub(count),
                    },
                    Expr::Match { scrutinee, arms } => {
                        let scrutinee = sub(scrutinee);
                        let mut arms = self.ast.value_arms(arms).to_vec();
                        for arm in &mut arms {
                            arm.value = self.substitute(arm.value, bindings);
                        }
                        Expr::Match {
                            scrutinee,
                            arms: self.ast.value_arms.store(arms),
                        }
                    }
                    Expr::If {
                        condition,
                        then,
                        otherwise,
                    } => Expr::If {
                        condition: sub(condition),
                        then: sub(then),
                        otherwise: sub(otherwise),
                    },
                    Expr::ArrayFor {
                        index,
                        start,
                        end,
                        item,
                    } => {
                        let start = sub(start);
                        let end = sub(end);
                        let item = if bindings.contains_key(&index.symbol) {
                            let mut inner = bindings.clone();
                            inner.remove(&index.symbol);
                            self.substitute(item, &inner)
                        } else {
                            sub(item)
                        };
                        Expr::ArrayFor {
                            index,
                            start,
                            end,
                            item,
                        }
                    }
                    Expr::Extent(index) => {
                        let mut extent = self.ast.extents[index as usize].clone();
                        for arg in &mut extent.args {
                            arg.value = self.substitute(arg.value, bindings);
                        }
                        self.extent(extent)
                    }
                    Expr::Index { base, index } => Expr::Index {
                        base: sub(base),
                        index: sub(index),
                    },
                    Expr::Pair { relation, target } => Expr::Pair {
                        relation,
                        target: sub(target),
                    },
                    // `table[d]` parses as a component key. A bound name
                    // makes it an index.
                    Expr::Access {
                        base,
                        key: WorldKey::Component(name),
                    } => match bindings.get(&name.symbol) {
                        Some(&index) => Expr::Index {
                            base: sub(base),
                            index,
                        },
                        None => Expr::Access {
                            base: sub(base),
                            key: WorldKey::Component(name),
                        },
                    },
                    Expr::Access {
                        base,
                        key: WorldKey::Pair { relation, target },
                    } => Expr::Access {
                        base: sub(base),
                        key: WorldKey::Pair {
                            relation,
                            target: sub(target),
                        },
                    },
                    _ => kind,
                };
                self.node(span, kind)
            }
        };
        self.depth -= 1;
        result
    }

    pub(in crate::syntax::parser) fn call_scene(
        &mut self,
        span: Span,
        function: &'static str,
        args: Vec<ExprId>,
    ) -> ExprId {
        let anchor = if function.starts_with("__engine_") {
            self.ast.engine.unwrap()
        } else {
            span
        };
        let name = self.known_name(function, anchor);
        let callee = self.node(span, Expr::Name(name));
        let args = self.ast.args.store(args);
        self.node(span, Expr::Call { callee, args })
    }

    pub(super) fn properties(&mut self, entries: Vec<Entry>, aliases: &[Alias]) -> Vec<Entry> {
        if aliases.is_empty() {
            return entries;
        }
        let mut result = Vec::new();
        let mut records: Vec<(Name, Vec<ValueField>)> = Vec::new();
        let mut target = None;
        for mut entry in entries {
            let WorldKey::Component(key) = entry.key else {
                result.push(entry);
                continue;
            };
            let Some(alias) = aliases.iter().find(|alias| alias.name.symbol == key.symbol) else {
                if self.ast.ui.is_some()
                    && key.span.file == self.file
                    && let Some(text) = self.source.get(key.span.range())
                    && text.starts_with(char::is_lowercase)
                    && !self.ast.declarations.iter().any(|d| {
                        matches!(d.kind,
                        Decl::Struct {name, ..} | Decl::Tag {name} if name.symbol == key.symbol)
                    })
                {
                    let nearest = aliases
                        .iter()
                        .filter_map(|alias| {
                            let name = self
                                .symbols
                                .iter()
                                .find(|(_, id)| **id == alias.name.symbol)?
                                .0;
                            Some((property_distance(text.as_bytes(), name.as_bytes()), name))
                        })
                        .min();
                    if let Some((distance, name)) = nearest {
                        let light = ["emissive", "emission", "glow"].contains(&text);
                        let message = if light {
                            format!(
                                "unknown property `{text}`, did you mean the component `Bloom: {{#ffd080, 1}}`?"
                            )
                        } else if distance <= (name.len().max(text.len()) / 2).max(1) {
                            format!("unknown property `{text}`, did you mean `{name}`?")
                        } else {
                            format!("unknown property `{text}`")
                        };
                        self.diagnostics
                            .push(Diagnostic::new("E209", key.span, message));
                    }
                }
                result.push(entry);
                continue;
            };
            let Some(mut value) = entry.value else {
                self.issue(key.span, "expected a value for this exposed property");
                continue;
            };
            let component = Name {
                span: key.span,
                ..alias.component
            };
            if self.scenes.reactive.contains(&value) {
                if alias.field.is_none() && self.is(component, "UiTheme") {
                    let theme = self.known_name("UiDark", entry.span);
                    entry.key = WorldKey::Component(component);
                    entry.value = Some(self.node(entry.span, Expr::Name(theme)));
                    result.push(entry);
                    continue;
                }
                if !records.iter().any(|(n, _)| n.symbol == component.symbol) {
                    records.push((component, Vec::new()));
                }
                continue;
            }
            if self.ast.ui.is_some() {
                value = self.ui_shown(*alias, value);
                value = self.ui_value(component, alias.field, value);
                entry.value = Some(value);
            }
            let Some(field) = alias.field else {
                entry.key = WorldKey::Component(component);
                result.push(entry);
                continue;
            };
            let index = records
                .iter()
                .position(|(name, _)| name.symbol == component.symbol)
                .unwrap_or_else(|| {
                    records.push((component, Vec::new()));
                    records.len() - 1
                });
            let fields = &mut records[index].1;
            let record = match self.ast.expression(value).kind {
                Expr::Record { ty: None, fields } => Some(self.ast.values(fields).to_vec()),
                _ => None,
            };
            if self.ast.engine.is_some() && self.is(component, "Transform3d") {
                if self.is(field, "rotation") {
                    if let Some(angles) = record
                        && angles.len() == 3
                        && angles[0].name.is_none()
                    {
                        value = self.call_scene(
                            entry.span,
                            "rotation_euler",
                            angles.iter().map(|v| v.value).collect(),
                        );
                    }
                } else if self.is(field, "scale")
                    && record.is_none()
                    && !matches!(
                        self.ast.expression(value).kind,
                        Expr::Record { .. } | Expr::Extent(_)
                    )
                {
                    value = self.call_scene(entry.span, "__engine_uniform", vec![value]);
                } else if self.is(field, "look_at") {
                    target = Some((index, value, key.span));
                    continue;
                }
            } else if self.is(component, "Window") && self.is(field, "size") {
                if let Some(size) = record
                    && size.len() == 2
                    && size[0].name.is_none()
                {
                    for (dimension, v) in ["width", "height"].into_iter().zip(size) {
                        fields.push(ValueField {
                            name: Some(self.known_name(dimension, key.span)),
                            value: v.value,
                        });
                    }
                } else {
                    self.issue(entry.span, "window size needs {width, height}");
                }
                continue;
            }
            fields.push(ValueField {
                name: Some(Name {
                    span: key.span,
                    ..field
                }),
                value,
            });
        }
        if let Some((index, target, span)) = target {
            let fields = &mut records[index].1;
            let eye = fields
                .iter()
                .find(|v| v.name.is_some_and(|n| self.is(n, "position")))
                .map(|v| v.value)
                .unwrap_or_else(|| {
                    self.node(
                        span,
                        Expr::Record {
                            ty: None,
                            fields: List::default(),
                        },
                    )
                });
            let one = self.node(span, Expr::Number(Number::Generated(1)));
            let up_fields = [ValueField {
                name: Some(self.known_name("y", span)),
                value: one,
            }];
            let up_fields = self.ast.values.store(up_fields);
            let up = self.node(
                span,
                Expr::Record {
                    ty: None,
                    fields: up_fields,
                },
            );
            let rotation = self.call_scene(span, "look_at", vec![eye, target, up]);
            fields.push(ValueField {
                name: Some(self.known_name("rotation", span)),
                value: rotation,
            });
        }
        for (component, mut fields) in records {
            // `UiControl: {role: Button} hit: SelfOnly`: one record has both.
            let written = result.iter().position(|entry| {
                matches!(entry.key, WorldKey::Component(name) if name.symbol == component.symbol)
                    && entry.value.is_some_and(|value| {
                        matches!(self.ast.expression(value).kind, Expr::Record { fields, .. }
                            if self.ast.values(fields).iter().all(|field| field.name.is_some()))
                    })
            });
            if let Some(index) = written
                && let Some(value) = result.remove(index).value
                && let Expr::Record { fields: first, .. } = self.ast.expression(value).kind
            {
                fields.splice(0..0, self.ast.values(first).iter().copied());
            }
            let fields = self.ast.values.store(fields);
            let value = self.node(
                component.span,
                Expr::Record {
                    ty: Some(component),
                    fields,
                },
            );
            result.push(Entry {
                span: component.span,
                key: WorldKey::Component(component),
                value: Some(value),
            });
        }
        result
    }
}

pub(super) fn property_distance(a: &[u8], b: &[u8]) -> usize {
    let mut row: Vec<_> = (0..=b.len()).collect();
    for (i, &x) in a.iter().enumerate() {
        let mut diagonal = i;
        row[0] = i + 1;
        for (j, &y) in b.iter().enumerate() {
            let cost = (diagonal + usize::from(x != y)).min(row[j].min(row[j + 1]) + 1);
            diagonal = std::mem::replace(&mut row[j + 1], cost);
        }
    }
    row[b.len()]
}
