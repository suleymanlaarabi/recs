//! `persist Prefab;` keeps the spawned instances of a prefab. The rows, their
//! capture and their restoration are the templates of `persist_spawn.ecs`. This
//! module repeats them for each prefab, each saved component and each buffer.
use super::*;

mod relations;

const TEMPLATE: &str = crate::syntax::engine::PERSIST_SPAWN;

/// A component of a saved prefab.
struct Saved {
    component: Name,
    /// Its buffers and texts have tables of their own.
    buffers: Vec<Field>,
    /// The fields left in the row.
    plain: Vec<Field>,
    /// The paths of the instances that it names.
    links: Vec<Vec<Name>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Section {
    Shared,
    Prefab,
    Component,
    Buffer,
    Text,
    Relation,
    Pairs,
    Links,
}

impl Section {
    /// Where the section stands in the text of the engine.
    fn range(self) -> std::ops::Range<usize> {
        let start = crate::syntax::engine::SOURCE.len()
            - crate::syntax::engine::PERSIST.len()
            - TEMPLATE.len();
        let marks = [
            0,
            TEMPLATE.find("// Repeated for each prefab").unwrap(),
            TEMPLATE
                .find("// Repeated for each saved component")
                .unwrap(),
            TEMPLATE.find("// Repeated for each buffer").unwrap(),
            TEMPLATE.find("// Repeated for each text").unwrap(),
            TEMPLATE
                .find("// Repeated for each saved relation")
                .unwrap(),
            TEMPLATE
                .find("// The rows and links of a relation with data")
                .unwrap(),
            TEMPLATE
                .find("// The rows and links of a relation without data")
                .unwrap(),
            TEMPLATE.len(),
        ];
        start + marks[self as usize]..start + marks[self as usize + 1]
    }
}

impl<T: TokenStream> Parser<'_, T> {
    /// Generate the capture and the restoration of each prefab selected by
    /// `persist Prefab;`.
    pub(super) fn kept_prefabs(&mut self, anchor: Span, restore: BlockId) {
        let prefabs: HashMap<Symbol, usize> = (self.scenes.roots.iter().enumerate())
            .filter(|(_, (id, _))| matches!(self.ast.declarations[*id].kind, Decl::Prefab { .. }))
            .map(|(root, (_, scene))| (scene.name.symbol, root))
            .collect();
        let relations: std::collections::HashSet<Symbol> = (self.ast.declarations.iter())
            .filter_map(|node| match node.kind {
                Decl::Relation { name, .. } => Some(name.symbol),
                _ => None,
            })
            .collect();
        let (mut kept, mut pairs, mut selections) = (Vec::new(), Vec::new(), Vec::new());
        for selection in std::mem::take(&mut self.ast.selections) {
            let (_, name, field) = selection;
            if field.is_none() && prefabs.contains_key(&name.symbol) {
                kept.push(selection);
            } else if relations.contains(&name.symbol) {
                if field.is_some() {
                    self.persist_error(name.span, "a saved relation keeps whole pairs");
                } else {
                    pairs.push(selection);
                }
            } else {
                selections.push(selection);
            }
        }
        self.ast.selections = self.kept_resources(selections);
        let hierarchy = self.ast.engine.is_some() && self.needs_hierarchy();
        let mut spawns = Vec::new();
        let mut fills = Vec::new();
        for (index, &(group, prefab, _)) in kept.iter().enumerate() {
            if kept[..index]
                .iter()
                .any(|(_, name, _)| name.symbol == prefab.symbol)
            {
                self.persist_error(prefab.span, "duplicate persistent prefab");
                continue;
            }
            let Some(components) = self.kept_components(prefab, &prefabs) else {
                continue;
            };
            if spawns.is_empty() {
                self.kept_shared(anchor, hierarchy);
            }
            let [spawn, fill] = self.kept_prefab(
                anchor,
                group,
                prefab,
                prefabs[&prefab.symbol],
                components,
                hierarchy,
            );
            spawns.push(spawn);
            fills.push(fill);
        }
        if spawns.is_empty() && !pairs.is_empty() {
            self.kept_shared(anchor, hierarchy);
        }
        let applies = self.kept_relations(anchor, &pairs);
        // Every instance exists before a component names one.
        let whole = Name {
            symbol: self.known_name("whole", anchor).symbol,
            span: anchor,
        };
        let mut calls = Vec::new();
        for spawn in spawns {
            let whole = self.node(anchor, Expr::Name(whole));
            let call = self.kept_call(anchor, spawn, vec![whole]);
            calls.push(self.kept_statement(anchor, Stmt::Expr(call)));
        }
        // Then every component is there, and the pairs can be linked.
        for fill in fills.into_iter().chain(applies) {
            let call = self.kept_call(anchor, fill, vec![]);
            calls.push(self.kept_statement(anchor, Stmt::Expr(call)));
        }
        self.ast.blocks[restore.index()].kind = self.ast.instructions.store(calls);
    }

    /// What the saved prefabs and relations have in common, once.
    fn kept_shared(&mut self, anchor: Span, hierarchy: bool) {
        let whole = Section::Shared.range();
        if hierarchy {
            self.persist_template(anchor, whole, &[]);
        } else {
            let text = &crate::syntax::engine::SOURCE[whole.clone()];
            let tree = whole.start + text.find("fn __kept_tree").unwrap();
            let alone = whole.start + text.find("fn __kept_alone").unwrap();
            self.persist_template(anchor, whole.start..tree, &[]);
            self.persist_template(anchor, alone..whole.end, &[]);
        }
        for key in [
            "__kept_bits",
            "__kept_handle",
            "__kept_text_length",
            "__kept_text_byte",
            "__kept_text_read",
        ] {
            let id = self.kept_declaration(self.symbols[key]);
            self.ast.persist_api.push((key.to_owned(), id));
        }
    }

    /// Repeat the templates for one prefab. Returns the functions that spawn
    /// its instances and give them their components back.
    fn kept_prefab(
        &mut self,
        anchor: Span,
        group: Name,
        prefab: Name,
        root: usize,
        components: Vec<Saved>,
        hierarchy: bool,
    ) -> [Symbol; 2] {
        let mut symbols: Vec<(&'static str, Symbol)> = [
            "__Kept",
            "__KeptRow",
            "__KeptAll",
            "__kept_rows",
            "__kept_ids",
            "__kept_slots",
            "__kept_moved",
            "__kept_row",
            "__kept_place",
            "__kept_index",
            "__kept_spawn",
            "__kept_fill",
            "__kept_enter",
        ]
        .map(|key| (key, self.fresh(prefab.span).symbol))
        .to_vec();
        let of = |symbols: &[(&'static str, Symbol)], key| {
            symbols.iter().find(|(name, _)| *name == key).unwrap().1
        };
        let drop = if hierarchy {
            "__kept_tree"
        } else {
            "__kept_alone"
        };
        symbols.push(("__kept_drop", self.symbols[drop]));
        symbols.push(("__Prefab", prefab.symbol));
        self.persist_template(anchor, Section::Prefab.range(), &symbols);

        let base = prefab.span;
        let mut fields = Vec::new();
        let mut packs = Vec::new();
        let mut puts = Vec::new();
        for saved in &components {
            self.ast.kept_components.insert(saved.component.symbol);
            let part = if saved.buffers.is_empty() {
                saved.component.symbol
            } else {
                let part = self.fresh(saved.component.span);
                let mut plain = saved.plain.clone();
                // A row needs a field, also when all of them have tables.
                if plain.is_empty() {
                    let value = self.node(anchor, Expr::Bool(false));
                    plain.push(Field {
                        name: self.fresh(saved.component.span),
                        ty: self.kept_value_type(anchor, "bool"),
                        default: Some(value),
                        constant: false,
                    });
                }
                let fields = self.ast.fields.store(plain);
                self.ast.declarations.push(Node {
                    span: anchor,
                    kind: Decl::Struct { name: part, fields },
                });
                part.symbol
            };
            let mut own: Vec<(&'static str, Symbol)> = [
                "__kept_pack",
                "__kept_unpack",
                "__kept_take",
                "__kept_fits",
                "__kept_put",
            ]
            .map(|key| (key, self.fresh(base).symbol))
            .to_vec();
            packs.push(of(&own, "__kept_pack"));
            puts.push(of(&own, "__kept_put"));
            own.push(("__Component", saved.component.symbol));
            own.push(("__Part", part));
            own.extend(&symbols);
            self.persist_template(anchor, Section::Component.range(), &own);
            fields.push(Field {
                name: saved.component,
                ty: TypeRef {
                    span: anchor,
                    name: Name {
                        symbol: part,
                        span: saved.component.span,
                    },
                    mode: PassMode::Value,
                    dims: List::default(),
                    buffer: false,
                },
                default: None,
                constant: false,
            });
            self.kept_component(anchor, group, prefab, saved, part, &own);
        }

        // struct KeptRow(Component: Part, ...)
        let row = self.kept_declaration(of(&symbols, "__KeptRow"));
        let list = self.ast.fields.store(fields);
        let Decl::Struct { fields, .. } = &mut self.ast.declarations[row.index()].kind else {
            unreachable!()
        };
        *fields = list;
        // fn fill() { ... put_component(instance, at); ... }
        let fill = self.kept_body(of(&symbols, "__kept_fill"));
        let each = self.kept_statements(fill)[1];
        let Stmt::While { body, .. } = self.ast.statement(each).kind else {
            unreachable!()
        };
        self.repeat_call(body, 1, &puts);
        // for id, Kept, k, value: Component, ... { ... KeptRow { pack(&value), ... } }
        let enter = self.kept_body(of(&symbols, "__kept_enter"));
        let scan = self.kept_statements(enter)[0];
        let Stmt::For { terms, body, .. } = self.ast.statement(scan).kind else {
            unreachable!()
        };
        let old = self.ast.terms.get(terms).to_vec();
        let mut terms = old[..3].to_vec();
        let mut values = Vec::new();
        for (saved, &pack) in components.iter().zip(&packs) {
            let binding = self.fresh(base);
            terms.push(QueryTerm {
                binding: Some(binding),
                selector: Selector::Name(saved.component),
                ..old[3]
            });
            let value = self.node(anchor, Expr::Name(binding));
            let value = self.node(
                anchor,
                Expr::Unary {
                    op: Unary::Borrow,
                    arg: value,
                },
            );
            let value = self.kept_call(anchor, pack, vec![value]);
            values.push(ValueField { name: None, value });
        }
        let list = self.ast.terms.store(terms);
        let Stmt::For { terms, .. } = &mut self.ast.statements[scan.index()].kind else {
            unreachable!()
        };
        *terms = list;
        let new = self.kept_statements(body)[1];
        let Stmt::If { body, .. } = self.ast.statement(new).kind else {
            unreachable!()
        };
        let push = self.kept_statements(body)[2];
        let Stmt::Expr(call) = self.ast.statement(push).kind else {
            unreachable!()
        };
        let Expr::Call { args, .. } = self.ast.expression(call).kind else {
            unreachable!()
        };
        let record = self.ast.args.get(args)[0];
        let list = self.ast.values.store(values);
        let Expr::Record { fields, .. } = &mut self.ast.expressions[record.index()].kind else {
            unreachable!()
        };
        *fields = list;

        // The prefab gives every instance its tag and its number.
        let tag = of(&symbols, "__Kept");
        let number = self.symbols["__KeptId"];
        let (declaration, scene) = &mut self.scenes.roots[root];
        let mut entries = self.ast.entries.get(scene.entries).to_vec();
        entries.extend([tag, number].map(|symbol| Entry {
            span: base,
            key: WorldKey::Component(Name { symbol, span: base }),
            value: None,
        }));
        let list = self.ast.entries.store(entries);
        std::rc::Rc::make_mut(scene).entries = list;
        let Decl::Prefab { entries, .. } = &mut self.ast.declarations[*declaration].kind else {
            unreachable!()
        };
        *entries = list;
        let tag = self.kept_declaration(tag);
        self.ast.kept.push(tag);

        self.kept_field(group, prefab, "", of(&symbols, "__kept_rows"));
        self.kept_field(group, prefab, ".id", of(&symbols, "__kept_ids"));
        [of(&symbols, "__kept_spawn"), of(&symbols, "__kept_fill")]
    }

    /// Complete the functions of one component: what leaves the row, and the
    /// numbers that stand for instances.
    fn kept_component(
        &mut self,
        span: Span,
        group: Name,
        prefab: Name,
        saved: &Saved,
        part: Symbol,
        own: &[(&'static str, Symbol)],
    ) {
        let of = |key| own.iter().find(|(name, _)| *name == key).unwrap().1;
        for (function, ty, rename) in [
            ("__kept_pack", part, "__kept_name"),
            ("__kept_unpack", saved.component.symbol, "__kept_instance"),
        ] {
            let body = self.kept_body(of(function));
            let mut statements = self.kept_statements(body);
            let Stmt::Bind { name, value, .. } = self.ast.statement(statements[0]).kind else {
                unreachable!()
            };
            if !saved.buffers.is_empty() {
                let Expr::Call { args, .. } = self.ast.expression(value).kind else {
                    unreachable!()
                };
                let from = self.ast.args.get(args)[0];
                let mut values = Vec::new();
                for field in &saved.plain {
                    let member = self.node(
                        span,
                        Expr::Member {
                            base: from,
                            field: field.name,
                        },
                    );
                    let value = self.call_scene(span, "copy", vec![member]);
                    values.push(ValueField {
                        name: Some(field.name),
                        value,
                    });
                }
                // The texts follow the record, from their own tables.
                for field in &saved.buffers {
                    if function == "__kept_unpack" && self.is_text(&field.ty) {
                        let value = self.node(span, Expr::String(List::default()));
                        values.push(ValueField {
                            name: Some(field.name),
                            value,
                        });
                    }
                }
                let fields = self.ast.values.store(values);
                self.ast.expressions[value.index()].kind = Expr::Record {
                    ty: Some(Name { symbol: ty, span }),
                    fields,
                };
            }
            let mut added = Vec::new();
            for path in &saved.links {
                let mut place = self.node(span, Expr::Name(name));
                for &field in path {
                    place = self.node(span, Expr::Member { base: place, field });
                }
                let value = self.call_scene(span, rename, vec![place]);
                added.push(self.kept_statement(
                    span,
                    Stmt::Assign {
                        target: place,
                        op: Assign::Set,
                        value,
                    },
                ));
            }
            statements.splice(1..1, added);
            self.ast.blocks[body.index()].kind = self.ast.instructions.store(statements);
        }
        for field in &saved.buffers {
            let mut symbols: Vec<(&'static str, Symbol)> = [
                "__kept_items",
                "__kept_ends",
                "__kept_seen",
                "__kept_from",
                "__kept_same",
                "__kept_gather",
                "__kept_pour",
            ]
            .map(|key| (key, self.fresh(prefab.span).symbol))
            .to_vec();
            let new = |key| symbols.iter().find(|(name, _)| *name == key).unwrap().1;
            let text = self.is_text(&field.ty);
            let [items, ends, same, gather, pour] = [
                "__kept_items",
                "__kept_ends",
                "__kept_same",
                "__kept_gather",
                "__kept_pour",
            ]
            .map(new);
            symbols.push(("__field", field.name.symbol));
            symbols.extend(own);
            let section = if text { Section::Text } else { Section::Buffer };
            self.persist_template(span, section.range(), &symbols);
            if !text {
                let table = self.kept_declaration(items);
                let Decl::Global { ty, .. } = &mut self.ast.declarations[table.index()].kind else {
                    unreachable!()
                };
                *ty = Some(field.ty);
            }
            let name = |parser: &Self, name: Name| parser.source[name.span.range()].to_owned();
            let key = format!(
                ".{}.{}",
                name(self, saved.component),
                name(self, field.name)
            );
            self.kept_field(group, prefab, &key, items);
            self.kept_field(group, prefab, &format!("{key}.ends"), ends);

            // fits: ... && same(at, &value)
            let body = self.kept_body(of("__kept_fits"));
            let last = self.kept_statements(body)[0];
            let Stmt::Return(Some(left)) = self.ast.statement(last).kind else {
                unreachable!()
            };
            let Decl::Function { params, .. } =
                self.ast.declarations[self.kept_declaration(of("__kept_fits")).index()].kind
            else {
                unreachable!()
            };
            let params = self.ast.fields.get(params).to_vec();
            let at = self.node(span, Expr::Name(params[0].name));
            let value = self.node(span, Expr::Name(params[1].name));
            let value = self.node(
                span,
                Expr::Unary {
                    op: Unary::Borrow,
                    arg: value,
                },
            );
            let right = self.kept_call(span, same, vec![at, value]);
            let both = self.node(
                span,
                Expr::Binary {
                    op: Binary::And,
                    left,
                    right,
                },
            );
            self.ast.statements[last.index()].kind = Stmt::Return(Some(both));

            // unpack: pour(at, &mut value); before the end
            let body = self.kept_body(of("__kept_unpack"));
            let mut statements = self.kept_statements(body);
            let Stmt::Bind { name, .. } = self.ast.statement(statements[0]).kind else {
                unreachable!()
            };
            let at = self.node(span, Expr::Name(params[0].name));
            let value = self.node(span, Expr::Name(name));
            let value = self.node(
                span,
                Expr::Unary {
                    op: Unary::BorrowMut,
                    arg: value,
                },
            );
            let call = self.kept_call(span, pour, vec![at, value]);
            let call = self.kept_statement(span, Stmt::Expr(call));
            statements.insert(statements.len() - 1, call);
            self.ast.blocks[body.index()].kind = self.ast.instructions.store(statements);

            // take: gather(some); at the end
            let body = self.kept_body(of("__kept_take"));
            let mut statements = self.kept_statements(body);
            let Stmt::Bind { name, .. } = self.ast.statement(statements[0]).kind else {
                unreachable!()
            };
            let some = self.node(span, Expr::Name(name));
            let call = self.kept_call(span, gather, vec![some]);
            statements.push(self.kept_statement(span, Stmt::Expr(call)));
            self.ast.blocks[body.index()].kind = self.ast.instructions.store(statements);
        }
    }

    /// Repeat the call at `index` of a block with each of these functions.
    fn repeat_call(&mut self, body: BlockId, index: usize, functions: &[Symbol]) {
        let mut statements = self.kept_statements(body);
        let Stmt::Expr(call) = self.ast.statement(statements[index]).kind else {
            unreachable!()
        };
        let Node { span, kind } = *self.ast.expression(call);
        let Expr::Call { args, .. } = kind else {
            unreachable!()
        };
        let args = self.ast.args.get(args).to_vec();
        let calls: Vec<_> = functions
            .iter()
            .map(|&function| {
                let call = self.kept_call(span, function, args.clone());
                self.kept_statement(span, Stmt::Expr(call))
            })
            .collect();
        statements.splice(index..=index, calls);
        self.ast.blocks[body.index()].kind = self.ast.instructions.store(statements);
    }

    /// Store a generated table under the name of the prefab.
    fn kept_field(&mut self, group: Name, prefab: Name, suffix: &str, table: Symbol) {
        let key = format!(
            "{}.{}{suffix}",
            &self.source[group.span.range()],
            &self.source[prefab.span.range()]
        );
        if self
            .ast
            .persist
            .iter()
            .any(|field| field.storage_key == key)
        {
            self.persist_error(prefab.span, "duplicate persistent field");
        }
        let id = self.kept_declaration(table);
        self.ast.kept_tables.insert(id);
        self.ast.persist.push(PersistField {
            scope: 2,
            group,
            field: prefab,
            storage_key: key.clone(),
            key,
            id,
            path: Vec::new(),
            range: None,
            bounds: None,
            step: None,
            label: None,
            description: None,
        });
    }

    fn kept_declaration(&self, symbol: Symbol) -> DeclId {
        let index = self.ast.declarations.iter().rposition(|node| {
            matches!(node.kind, Decl::Struct { name, .. } | Decl::Tag { name }
                | Decl::Global { name, .. } | Decl::Function { name, .. }
                | Decl::System { name, .. } if name.symbol == symbol)
        });
        DeclId::from_index(index.expect("template declaration"))
    }
    fn kept_body(&self, symbol: Symbol) -> BlockId {
        match self.ast.declarations[self.kept_declaration(symbol).index()].kind {
            Decl::Function { body, .. } | Decl::System { body, .. } => body,
            _ => unreachable!("a template function"),
        }
    }
    fn kept_statements(&self, body: BlockId) -> Vec<StmtId> {
        self.ast
            .instructions
            .get(self.ast.block(body).kind)
            .to_vec()
    }
    fn kept_statement(&mut self, span: Span, kind: Stmt) -> StmtId {
        self.ast.statements.push(Node { span, kind });
        StmtId::from_index(self.ast.statements.len() - 1)
    }
    fn kept_call(&mut self, span: Span, function: Symbol, args: Vec<ExprId>) -> ExprId {
        let callee = self.node(
            span,
            Expr::Name(Name {
                symbol: function,
                span,
            }),
        );
        let args = self.ast.args.store(args);
        self.node(span, Expr::Call { callee, args })
    }

    fn is_text(&self, ty: &TypeRef) -> bool {
        !ty.buffer && self.symbols.get("string") == Some(&ty.name.symbol)
    }

    fn kept_value_type(&mut self, span: Span, name: &'static str) -> TypeRef {
        TypeRef {
            span,
            name: Name {
                symbol: self.known_name(name, span).symbol,
                span,
            },
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        }
    }

    fn persist_error(&mut self, span: Span, message: &'static str) {
        self.diagnostics
            .push(Diagnostic::new("E209", span, message));
    }

    /// The components of a prefab and of its bases that a group selects.
    fn kept_components(
        &mut self,
        prefab: Name,
        prefabs: &HashMap<Symbol, usize>,
    ) -> Option<Vec<Saved>> {
        let mut components: Vec<Name> = Vec::new();
        let mut partial = None;
        let mut current = Some(prefab.symbol);
        let mut depth = 0;
        while let Some(&root) = current.and_then(|name| prefabs.get(&name))
            && depth < prefabs.len()
        {
            depth += 1;
            let scene = &self.scenes.roots[root].1;
            for entry in self.ast.entries.get(scene.entries) {
                let WorldKey::Component(name) = entry.key else {
                    continue;
                };
                for (_, selected, field) in &self.ast.selections {
                    if selected.symbol != name.symbol {
                        continue;
                    }
                    if field.is_some() {
                        partial = Some(selected.span);
                    } else if components.iter().all(|other| other.symbol != name.symbol) {
                        components.push(*selected);
                    }
                }
            }
            current = scene.base.map(|name| name.symbol);
        }
        if let Some(span) = partial {
            self.diagnostics.push(
                Diagnostic::new("E209", span, "a saved prefab keeps whole components")
                    .note(prefab.span, "its spawned instances are saved here")
                    .help("select the component without a field"),
            );
            return None;
        }
        if components.is_empty() {
            self.diagnostics.push(
                Diagnostic::new("E209", prefab.span, "no saved component in this prefab")
                    .help("select a component it declares, such as persist Health;"),
            );
            return None;
        }
        components
            .into_iter()
            .map(|component| self.kept_layout(prefab, component))
            .collect()
    }

    fn struct_fields(&self, symbol: Symbol) -> Option<Vec<Field>> {
        self.ast
            .declarations
            .iter()
            .find_map(|node| match node.kind {
                Decl::Struct { name, fields } | Decl::Relation { name, fields, .. }
                    if name.symbol == symbol =>
                {
                    Some(self.ast.fields(fields).to_vec())
                }
                _ => None,
            })
    }

    fn kept_layout(&mut self, prefab: Name, component: Name) -> Option<Saved> {
        let (mut buffers, mut plain) = (Vec::new(), Vec::new());
        for field in self.struct_fields(component.symbol).unwrap_or_default() {
            if field.ty.buffer || (self.is_text(&field.ty) && field.ty.dims == List::default()) {
                buffers.push(field);
            } else {
                plain.push(field);
            }
        }
        let mut saved = Saved {
            component,
            buffers,
            plain,
            links: Vec::new(),
        };
        let buffers = saved.buffers.clone();
        let plain = saved.plain.clone();
        let refused = (buffers.iter())
            .filter(|field| !self.is_text(&field.ty))
            .find_map(|field| self.kept_type(&field.ty, None, 0))
            .or_else(|| {
                plain.iter().find_map(|field| {
                    let mut path = vec![field.name];
                    self.kept_type(&field.ty, Some((&mut path, &mut saved.links)), 0)
                })
            });
        if let Some((span, message)) = refused {
            self.diagnostics.push(
                Diagnostic::new("E209", span, message)
                    .note(prefab.span, "its spawned instances are saved here"),
            );
            return None;
        }
        Some(saved)
    }

    /// Collect the paths to the instances named by a value, or say why it
    /// cannot be saved. The elements of arrays and buffers name none.
    fn kept_type(
        &self,
        ty: &TypeRef,
        mut links: Option<(&mut Vec<Name>, &mut Vec<Vec<Name>>)>,
        depth: u32,
    ) -> Option<(Span, &'static str)> {
        let is = |name| self.symbols.get(name) == Some(&ty.name.symbol);
        if is("string") {
            return Some((
                ty.span,
                "text is saved only as a field of the component itself",
            ));
        }
        if is("entity") {
            return match links {
                Some((path, links)) if ty.dims == List::default() => {
                    links.push(path.clone());
                    None
                }
                _ => Some((ty.span, "a saved array or buffer cannot name entities")),
            };
        }
        if depth > 64 {
            return None;
        }
        for field in self.struct_fields(ty.name.symbol)? {
            if field.ty.buffer {
                return Some((
                    field.ty.span,
                    "a saved prefab keeps buffers only in its components",
                ));
            }
            let inner = match &mut links {
                Some((path, links)) if ty.dims == List::default() => {
                    path.push(field.name);
                    Some((&mut **path, &mut **links))
                }
                _ => None,
            };
            let refused = self.kept_type(&field.ty, inner, depth + 1);
            if let Some((path, _)) = &mut links
                && ty.dims == List::default()
            {
                path.pop();
            }
            if refused.is_some() {
                return refused;
            }
        }
        None
    }

    fn persist_template(
        &mut self,
        anchor: Span,
        range: std::ops::Range<usize>,
        symbols: &[(&'static str, Symbol)],
    ) {
        let text = crate::syntax::engine::SOURCE;
        let source =
            Source::new(crate::syntax::engine::file(self.file), "<persist>", text).unwrap();
        let mut p = Parser::new(&source, Lexer::range(&source, range.start, range.end));
        std::mem::swap(&mut self.ast, &mut p.ast);
        std::mem::swap(&mut self.symbols, &mut p.symbols);
        p.synthetic = Some(anchor);
        p.symbols.extend(symbols.iter().copied());
        p.declarations();
        assert!(p.diagnostics.is_empty(), "invalid persist template");
        self.ast = p.ast;
        self.symbols = p.symbols;
        self.scenes.spawns.append(&mut p.scenes.spawns);
    }
}
