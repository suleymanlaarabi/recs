use super::*;

impl<T: TokenStream> Parser<'_, T> {
    fn persist_number(&mut self) -> Parsed<(f64, ExprId)> {
        let start = self.current.start as usize;
        let id = self.expr()?;
        let text = &self.source[start..self.previous_end as usize];
        if let Ok(v) = text.parse::<f64>()
            && v.is_finite()
        {
            return Ok((v, id));
        }
        self.diagnostics.push(Diagnostic::new(
            "E209",
            self.ast.expression(id).span,
            "expected a finite numeric literal",
        ));
        Err(Failed)
    }

    pub(super) fn persist_group(&mut self) -> Parsed<()> {
        let scope = if self.word("settings") {
            0
        } else if self.word("profile") {
            1
        } else {
            2
        };
        self.bump();
        let group = self.name()?;
        if self
            .ast
            .persist
            .iter()
            .any(|f| f.group.symbol == group.symbol)
            || self
                .ast
                .selections
                .iter()
                .any(|(g, _, _)| g.symbol == group.symbol)
        {
            self.diagnostics.push(Diagnostic::new(
                "E209",
                group.span,
                "duplicate persistence group",
            ));
        }
        self.require(Kind::LBrace, "expected { before persistent fields")?;
        let mut names = std::collections::HashSet::new();
        let mut keys = std::collections::HashSet::new();
        while !self.at(Kind::RBrace) {
            if scope == 2 && self.word("persist") && self.next.kind == Kind::Name {
                self.bump();
                let component = self.name()?;
                let field = if self.eat(Kind::Dot) {
                    Some(self.name()?)
                } else {
                    None
                };
                self.require(Kind::Semicolon, "end the component selection with ;")?;
                self.ast.selections.push((group, component, field));
                continue;
            }
            let start = self.current.start;
            let field = self.name()?;
            self.require(Kind::Colon, "expected : before the field type")?;
            let ty = self.type_ref(false)?;
            self.require(Kind::Equal, "provide a default value for this field")?;
            let value = if ty.buffer && self.at(Kind::LBracket) && self.next.kind == Kind::RBracket
            {
                let start = self.bump().start;
                self.bump();
                self.expression_node(start, Expr::Array(Default::default()))
            } else {
                self.expr()?
            };
            let mut bounds = None;
            let range = if self.word("range") {
                self.bump();
                self.require(Kind::LParen, "expected range(min, max)")?;
                let (lo, min) = self.persist_number()?;
                self.require(Kind::Comma, "expected , before the maximum")?;
                let (hi, max) = self.persist_number()?;
                self.require(Kind::RParen, "expected ) after the maximum")?;
                if lo > hi {
                    return self.error("E209", "empty range", "put the lower bound first");
                }
                bounds = Some([min, max]);
                Some((lo, hi))
            } else {
                None
            };
            let mut step = None;
            let mut label = None;
            let mut description = None;
            while self.word("step") || self.word("label") || self.word("description") {
                let numeric = self.word("step");
                let target = if numeric {
                    &mut step
                } else if self.word("label") {
                    &mut label
                } else {
                    &mut description
                };
                self.bump();
                self.require(Kind::LParen, "expected ( before metadata")?;
                let expr = if numeric {
                    let (n, id) = self.persist_number()?;
                    if n <= 0. {
                        return self.expected("expected a positive step");
                    }
                    id
                } else {
                    if !self.at(Kind::Quote) {
                        return self.expected("expected a label string");
                    }
                    self.expr()?
                };
                if target.replace(expr).is_some() {
                    return self.expected("duplicate field metadata");
                }
                self.require(Kind::RParen, "expected ) after metadata")?;
            }
            let key = format!(
                "{}.{}",
                &self.source[group.span.range()],
                &self.source[field.span.range()]
            );
            let storage_key = if self.word("renamed") {
                self.bump();
                self.require(Kind::LParen, "expected renamed(\"old_name\")")?;
                self.require(Kind::Quote, "expected a previous field name")?;
                if !self.at(Kind::Text) {
                    return self.expected("expected a previous field name");
                }
                let token = self.bump();
                let previous = &self.source[token.span(self.file).range()];
                if !crate::syntax::is_name(previous) {
                    return self.expected("expected a valid field name");
                }
                self.require(Kind::Quote, "expected end of name")?;
                self.require(Kind::RParen, "expected )")?;
                format!("{}.{}", &self.source[group.span.range()], previous)
            } else {
                key.clone()
            };
            if !names.insert(field.symbol) || !keys.insert(storage_key.clone()) {
                self.diagnostics.push(Diagnostic::new(
                    "E209",
                    field.span,
                    "duplicate persistent field",
                ));
            }
            // Keep a distinct global symbol even when groups share field names.
            let symbol = Symbol::from_index(self.ast.symbols.len());
            self.ast.symbols.push(field.span);
            let name = Name {
                symbol,
                span: field.span,
            };
            let id = DeclId::from_index(self.ast.declarations.len());
            self.ast.persist.push(PersistField {
                scope,
                group,
                field,
                key,
                storage_key,
                id,
                path: Vec::new(),
                range,
                bounds,
                step,
                label,
                description,
            });
            self.ast.declarations.push(Node {
                span: self.span_from(start),
                kind: Decl::Global {
                    mutable: true,
                    name,
                    ty: Some(ty),
                    value,
                },
            });
            if !self.eat(Kind::Comma) {
                break;
            }
        }
        self.require(Kind::RBrace, "expected } after persistent fields")
    }

    pub(super) fn expand_persist(&mut self) {
        let Some(anchor) = self.ast.persist_import else {
            if let Some(&(group, _, _)) = self.ast.selections.first() {
                self.diagnostics.push(Diagnostic::new(
                    "E208",
                    group.span,
                    "world selections require use persist;",
                ));
            }
            if let Some(first) = self.ast.persist.first() {
                self.diagnostics.push(Diagnostic::new(
                    "E208",
                    first.group.span,
                    "persistent groups require use persist;",
                ));
            }
            return;
        };
        let text = crate::syntax::engine::SOURCE;
        let end = text.len() - crate::syntax::engine::TWEEN.len();
        let start = end - crate::syntax::engine::PERSIST.len();
        let source =
            Source::new(crate::syntax::engine::file(self.file), "<persist>", text).unwrap();
        let mut p = Parser::new(&source, Lexer::range(&source, start, end));
        std::mem::swap(&mut self.ast, &mut p.ast);
        std::mem::swap(&mut self.symbols, &mut p.symbols);
        p.synthetic = Some(anchor);
        let first = p.ast.declarations.len();
        p.declarations();
        assert!(
            p.diagnostics.finish().is_empty(),
            "invalid persist declarations"
        );
        self.ast = p.ast;
        self.symbols = p.symbols;
        let mut members = HashMap::default();
        let mut actions = HashMap::default();
        for f in &self.ast.persist {
            let Decl::Global { name, .. } = self.ast.declaration(f.id).kind else {
                unreachable!()
            };
            members.insert((f.group.symbol, f.field.symbol), name.symbol);
        }
        for (i, node) in self.ast.declarations.iter().enumerate().skip(first) {
            let name = match node.kind {
                Decl::Global { name, .. } => {
                    let key = self
                        .symbols
                        .iter()
                        .find(|(_, s)| **s == name.symbol)
                        .unwrap()
                        .0;
                    self.ast
                        .persist_api
                        .push(((*key).to_owned(), DeclId::from_index(i)));
                    name
                }
                Decl::Function { name, .. } => name,
                _ => continue,
            };
            let key = self
                .symbols
                .iter()
                .find(|(_, s)| **s == name.symbol)
                .unwrap()
                .0;
            if let Decl::Function { body, .. } = node.kind {
                actions.insert(*key, body);
                if matches!(*key, "__save_at" | "__profile_at") {
                    self.ast
                        .persist_api
                        .push(((*key).to_owned(), DeclId::from_index(i)));
                }
            }
            if let Some((group, field)) = key.trim_start_matches('_').split_once('_')
                && let (Some(&base), Some(&member)) =
                    (self.symbols.get(group), self.symbols.get(field))
            {
                if !matches!(field, "op" | "arg" | "interval" | "result" | "step") {
                    members.insert((base, member), name.symbol);
                }
            }
        }
        for i in 0..self.ast.expressions.len() {
            if let Expr::Member { base, field } = self.ast.expressions[i].kind
                && let Expr::Name(group) = self.ast.expression(base).kind
                && let Some(&symbol) = members.get(&(group.symbol, field.symbol))
            {
                self.ast.persist_steps |= self.symbols.get("__save_mark") == Some(&symbol);
                self.ast.expressions[i].kind = Expr::Name(Name {
                    symbol,
                    span: field.span,
                });
            }
        }
        self.settings_actions(anchor, &actions);
        self.kept_prefabs(anchor, actions["__persist_restore"]);
    }

    /// Generate the capture and the restoration of each prefab selected by
    /// `persist Prefab;`.
    fn kept_prefabs(&mut self, anchor: Span, restore: BlockId) {
        let prefabs: HashMap<Symbol, usize> = (self.scenes.roots.iter().enumerate())
            .filter(|(_, (id, _))| matches!(self.ast.declarations[*id].kind, Decl::Prefab { .. }))
            .map(|(root, (_, scene))| (scene.name.symbol, root))
            .collect();
        let (kept, selections): (Vec<_>, Vec<_>) = std::mem::take(&mut self.ast.selections)
            .into_iter()
            .partition(|(_, name, field)| field.is_none() && prefabs.contains_key(&name.symbol));
        self.ast.selections = selections;
        let engine = crate::syntax::engine::SOURCE;
        let template = crate::syntax::engine::PERSIST_SPAWN;
        let start = engine.len()
            - crate::syntax::engine::TWEEN.len()
            - crate::syntax::engine::PERSIST.len()
            - template.len();
        let tree = template.find("fn __kept_tree").unwrap();
        let repeated = template.find("// Repeated").unwrap();
        let hierarchy = self.ast.engine.is_some() && self.needs_hierarchy();
        let mut calls = Vec::new();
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
            if calls.is_empty() {
                let end = if hierarchy { repeated } else { tree };
                self.persist_template(anchor, start..start + end, &[]);
            }
            let names = [
                "__Kept",
                "__KeptRow",
                "__kept_rows",
                "__kept_restore",
                "__kept_capture",
            ]
            .map(|key| (key, self.fresh(prefab.span).symbol));
            let mut symbols = names.to_vec();
            symbols.push(("__Prefab", prefab.symbol));
            let first = self.ast.declarations.len();
            let range = start + repeated..start + template.len();
            self.persist_template(anchor, range, &symbols);
            self.kept_fields(anchor, first, &components, hierarchy);
            let tag = Name {
                symbol: names[0].1,
                span: prefab.span,
            };
            let root = prefabs[&prefab.symbol];
            let (declaration, scene) = &mut self.scenes.roots[root];
            let mut entries = self.ast.entries.get(scene.entries).to_vec();
            entries.push(Entry {
                span: prefab.span,
                key: WorldKey::Component(tag),
                value: None,
            });
            let list = self.ast.entries.store(entries);
            std::rc::Rc::make_mut(scene).entries = list;
            let Decl::Prefab { entries, .. } = &mut self.ast.declarations[*declaration].kind else {
                unreachable!()
            };
            *entries = list;
            self.ast.kept.push(DeclId::from_index(first));
            let key = format!(
                "{}.{}",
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
            self.ast.persist.push(PersistField {
                scope: 2,
                group,
                field: prefab,
                storage_key: key.clone(),
                key,
                id: DeclId::from_index(first + 2),
                path: Vec::new(),
                range: None,
                bounds: None,
                step: None,
                label: None,
                description: None,
            });
            let callee = self.node(
                anchor,
                Expr::Name(Name {
                    symbol: names[3].1,
                    span: anchor,
                }),
            );
            let call = self.node(
                anchor,
                Expr::Call {
                    callee,
                    args: List::default(),
                },
            );
            calls.push(StmtId::from_index(self.ast.statements.len()));
            self.ast.statements.push(Node {
                span: anchor,
                kind: Stmt::Expr(call),
            });
        }
        self.ast.blocks[restore.index()].kind = self.ast.instructions.store(calls);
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
    ) -> Option<Vec<Name>> {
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
        for &component in &components {
            let fields = self
                .ast
                .declarations
                .iter()
                .find_map(|node| match node.kind {
                    Decl::Struct { name, fields } if name.symbol == component.symbol => {
                        Some(fields)
                    }
                    _ => None,
                });
            let excluded = ["string", "entity"].map(|name| self.symbols.get(name).copied());
            let excluded = self
                .ast
                .fields(fields.unwrap_or_default())
                .iter()
                .find(|field| field.ty.buffer || excluded.contains(&Some(field.ty.name.symbol)));
            if let Some(field) = excluded {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E209",
                        field.ty.span,
                        "a saved prefab cannot keep text, buffers or entities",
                    )
                    .note(prefab.span, "its spawned instances are saved here"),
                );
                return None;
            }
        }
        Some(components)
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

    /// Put the saved components in the row, the spawn and the capture of a
    /// template, which starts at the declaration `first`.
    fn kept_fields(&mut self, span: Span, first: usize, components: &[Name], hierarchy: bool) {
        let ty = |name| TypeRef {
            span,
            name,
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        };
        let fields = components.iter().map(|&name| Field {
            name,
            ty: ty(name),
            default: None,
            constant: false,
        });
        let row = self.ast.fields.store(fields);
        let Decl::Struct { fields, .. } = &mut self.ast.declarations[first + 1].kind else {
            unreachable!()
        };
        *fields = row;

        let tree = self
            .symbols
            .get("__kept_tree")
            .copied()
            .filter(|_| hierarchy);
        let Decl::Function { body, .. } = self.ast.declarations[first + 3].kind else {
            unreachable!()
        };
        let statements = self
            .ast
            .instructions
            .get(self.ast.block(body).kind)
            .to_vec();
        let Stmt::For { body: living, .. } = self.ast.statement(statements[0]).kind else {
            unreachable!()
        };
        let remove = self.ast.instructions.get(self.ast.block(living).kind)[0];
        let Stmt::Expr(call) = self.ast.statement(remove).kind else {
            unreachable!()
        };
        let Expr::Call { callee, args } = self.ast.expression(call).kind else {
            unreachable!()
        };
        match tree {
            Some(symbol) => {
                self.ast.expressions[callee.index()].kind = Expr::Name(Name { symbol, span });
            }
            None => {
                let root = self.ast.args.get(args)[0];
                self.ast.statements[remove.index()].kind = Stmt::Despawn(root);
            }
        }

        // spawn Prefab { Component: copy(rows[at].Component) }
        let (id, scene) = self.scenes.spawns.last().unwrap();
        let (id, old) = (*id, self.ast.entries.get(scene.entries)[0]);
        let Expr::Call { args, .. } = self.ast.expression(old.value.unwrap()).kind else {
            unreachable!()
        };
        let member = self.ast.args.get(args)[0];
        let Expr::Member { base, .. } = self.ast.expression(member).kind else {
            unreachable!()
        };
        let mut entries = Vec::new();
        for &name in components {
            let field = self.node(span, Expr::Member { base, field: name });
            let value = self.call_scene(span, "copy", vec![field]);
            entries.push(Entry {
                span,
                key: WorldKey::Component(name),
                value: Some(value),
            });
        }
        let list = self.ast.entries.store(entries);
        std::rc::Rc::make_mut(&mut self.scenes.spawns.last_mut().unwrap().1).entries = list;
        let Expr::Spawn { entries, .. } = &mut self.ast.expressions[id.index()].kind else {
            unreachable!()
        };
        *entries = list;

        // for Kept, value: Component, ... { let row = Row { copy(value), ... }; }
        let Decl::System { body, .. } = self.ast.declarations[first + 4].kind else {
            unreachable!()
        };
        let scan = self.ast.instructions.get(self.ast.block(body).kind)[1];
        let Stmt::For {
            terms, body: each, ..
        } = self.ast.statement(scan).kind
        else {
            unreachable!()
        };
        let old = self.ast.terms.get(terms).to_vec();
        let mut terms = vec![old[0]];
        let mut values = Vec::new();
        for &name in components {
            let binding = self.fresh(span);
            terms.push(QueryTerm {
                binding: Some(binding),
                selector: Selector::Name(name),
                ..old[1]
            });
            let value = self.node(span, Expr::Name(binding));
            let value = self.call_scene(span, "copy", vec![value]);
            values.push(ValueField { name: None, value });
        }
        let list = self.ast.terms.store(terms);
        let Stmt::For { terms, .. } = &mut self.ast.statements[scan.index()].kind else {
            unreachable!()
        };
        *terms = list;
        let bind = self.ast.instructions.get(self.ast.block(each).kind)[0];
        let Stmt::Bind { value, .. } = self.ast.statement(bind).kind else {
            unreachable!()
        };
        let list = self.ast.values.store(values);
        let Expr::Record { fields, .. } = &mut self.ast.expressions[value.index()].kind else {
            unreachable!()
        };
        *fields = list;
    }

    fn settings_actions(&mut self, span: Span, actions: &HashMap<&str, BlockId>) {
        let mut resets = std::collections::HashMap::<Symbol, Vec<StmtId>>::new();
        let mut assignments = [Vec::new(), Vec::new(), Vec::new()];
        for f in self
            .ast
            .persist
            .clone()
            .into_iter()
            .filter(|f| f.scope == 0)
        {
            let Decl::Global {
                name, ty, value, ..
            } = self.ast.declaration(f.id).kind
            else {
                unreachable!()
            };
            let backup = Name {
                symbol: Symbol::from_index(self.ast.symbols.len()),
                span,
            };
            self.ast.symbols.push(f.field.span);
            self.ast.declarations.push(Node {
                span,
                kind: Decl::Global {
                    mutable: true,
                    name: backup,
                    ty,
                    value,
                },
            });
            let current = self.node(span, Expr::Name(name));
            let original = self.node(span, Expr::Name(backup));
            let capture = self.call_scene(span, "copy", vec![current]);
            let restore = self.call_scene(span, "copy", vec![original]);
            for (list, (target, value)) in assignments.iter_mut().zip([
                (original, capture),
                (current, restore),
                (current, value),
            ]) {
                let id = StmtId::from_index(self.ast.statements.len());
                self.ast.statements.push(Node {
                    span,
                    kind: Stmt::Assign {
                        target,
                        value,
                        op: Assign::Set,
                    },
                });
                list.push(id);
            }
            resets
                .entry(f.group.symbol)
                .or_default()
                .push(*assignments[2].last().unwrap());
        }
        // Resolve reset(Group) at compile time. Emit only the requested functions.
        let mut functions = std::collections::HashMap::new();
        for i in 0..self.ast.expressions.len() {
            let Expr::Call { callee, args } = self.ast.expressions[i].kind else {
                continue;
            };
            let Expr::Member { base, field } = self.ast.expression(callee).kind else {
                continue;
            };
            let Expr::Name(owner) = self.ast.expression(base).kind else {
                continue;
            };
            if self.symbols.get("settings") != Some(&owner.symbol)
                || self.symbols.get("reset") != Some(&field.symbol)
            {
                continue;
            }
            let [arg] = self.ast.args.get(args) else {
                continue;
            };
            let Expr::Name(group) = self.ast.expression(*arg).kind else {
                continue;
            };
            let Some(ids) = resets.get(&group.symbol) else {
                self.diagnostics.push(Diagnostic::new(
                    "E209",
                    group.span,
                    "expected a settings group",
                ));
                continue;
            };
            let name = *functions.entry(group.symbol).or_insert_with(|| {
                let name = self.fresh(span);
                let body = BlockId::from_index(self.ast.blocks.len());
                self.ast.blocks.push(Node {
                    span,
                    kind: self.ast.instructions.store(ids.iter().copied()),
                });
                self.ast.declarations.push(Node {
                    span,
                    kind: Decl::Function {
                        name,
                        constant: false,
                        inline: true,
                        operator: None,
                        params: List::default(),
                        result: None,
                        body,
                    },
                });
                name
            });
            self.ast.expressions[callee.index()].kind = Expr::Name(name);
            self.ast.expressions[i].kind = Expr::Call {
                callee,
                args: List::default(),
            };
        }
        for (name, assignments) in [
            "__settings_begin",
            "__settings_cancel",
            "__settings_reset_all",
        ]
        .into_iter()
        .zip(assignments)
        {
            let block = &mut self.ast.blocks[actions[name].index()];
            let mut ids = self.ast.instructions.get(block.kind).to_vec();
            ids.extend(assignments);
            block.kind = self.ast.instructions.store(ids);
        }
    }
}
