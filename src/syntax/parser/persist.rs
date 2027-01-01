//! Persistent values, expanded to ordinary declarations.
use super::*;

mod instances;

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
        let end = text.len();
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
        self.ast.persist_kept = Some((anchor, actions["__persist_restore"]));
    }

    /// Generate what `persist Name;` keeps in a save. This waits for the
    /// engine declarations: a saved prefab can inherit from `Spatial` and keep
    /// its `Transform3d`.
    pub(super) fn expand_kept(&mut self) {
        if let Some((anchor, restore)) = self.ast.persist_kept.take() {
            self.kept_prefabs(anchor, restore);
        }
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
