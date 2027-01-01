//! Declarations.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum FieldContext {
    Fields,
    Resource,
    Prefab,
    Parameters,
}

/// What the terms of a query can hold.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Takes {
    /// Whole components: a declared query.
    Components,
    /// Also a variant or a field: a system.
    Parts,
    /// Also a computed pair target, read once before the rows: a loop.
    Values,
}

#[derive(Clone, Copy)]
pub(super) enum ScheduleContext {
    Phase,
    System,
    Event,
    Hook,
}

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn declaration(&mut self) -> Parsed<Decl> {
        if self.word("mesh") && self.next.kind == Kind::Name {
            return self.mesh_declaration();
        }
        if self.at(Kind::Enum) {
            return self.enum_declaration();
        }
        if self.word("bind") && self.next.kind == Kind::Name {
            self.bump();
            return self.bind_declaration();
        }
        if self.word("track") && self.next.kind == Kind::Name {
            return self.track_declaration();
        }
        if self.word("surface") && self.next.kind == Kind::Name {
            return self.surface_declaration();
        }
        let token = self.bump();
        match token.kind {
            Kind::Name => {
                let name = self.intern(token);
                self.scene_declaration(name, false)
            }
            Kind::Struct => {
                let name = self.name()?;
                let fields = self.fields(FieldContext::Fields)?;
                Ok(Decl::Struct { name, fields })
            }
            Kind::Tag => {
                let name = self.name()?;
                self.require(Kind::LParen, "write () after a tag name")?;
                self.require(Kind::RParen, "tags have no fields; write ()")?;
                Ok(Decl::Tag { name })
            }
            Kind::Relation => {
                let name = self.name()?;
                let fields = self.fields(FieldContext::Fields)?;
                let mut exclusive = false;
                let mut acyclic = false;
                let mut unique = false;
                loop {
                    let flag = match self.current.kind {
                        // `exclusive(A, B);` is the next declaration.
                        Kind::Exclusive if self.next.kind != Kind::LParen => &mut exclusive,
                        Kind::Acyclic => &mut acyclic,
                        // Not a keyword: a program can name a thing `unique`.
                        Kind::Name if self.word("unique") && self.next.kind != Kind::Colon && self.next.kind != Kind::LBrace => &mut unique,
                        _ => break,
                    };
                    if *flag {
                        return self.error(
                            "E204",
                            "duplicate relation modifier",
                            "write exclusive, acyclic and unique at most once each",
                        );
                    }
                    *flag = true;
                    self.bump();
                }
                Ok(Decl::Relation {
                    name,
                    fields,
                    exclusive,
                    acyclic,
                    unique,
                })
            }
            Kind::Event => {
                let name = self.name()?;
                let fields = self.fields(FieldContext::Fields)?;
                Ok(Decl::Event { name, fields })
            }
            Kind::Const if self.eat(Kind::Fn) => self.function(true, false),
            Kind::Const if self.eat(Kind::Operator) => self.operator(true, false),
            Kind::Operator => self.operator(false, false),
            // What the compiler writes itself keeps its plain variables.
            Kind::Mut if self.synthetic.is_none() => self.error_at(
                token,
                "E203",
                "`mut` is a variable of a body: what the program keeps is a resource",
                "write resource Match(score: u32 = 0) and read Match.score",
            ),
            Kind::Mut | Kind::Const => {
                let (name, ty, value) = self.binding_value()?;
                self.statement_end("end the declaration with ;")?;
                Ok(Decl::Global {
                    mutable: token.kind == Kind::Mut,
                    name,
                    ty,
                    value,
                })
            }
            Kind::Prefab => {
                let name = self.name()?;
                self.scene_declaration(name, true)
            }
            Kind::Fn => self.function(false, false),
            Kind::Inline => {
                let constant = self.eat(Kind::Const);
                if self.eat(Kind::Operator) {
                    return self.operator(constant, true);
                }
                self.require(Kind::Fn, "inline applies to a function or an operator")?;
                self.function(constant, true)
            }
            Kind::Query => {
                let name = self.name()?;
                let terms = self.query_terms(Takes::Components)?;
                for term in self.ast.terms(terms) {
                    if term.borrow.is_some() {
                        self.diagnostics.push(Diagnostic::new(
                            "E207",
                            term.span,
                            "put the borrow on the loop that uses this query",
                        ));
                    }
                }
                let start = self.ast.declarations.len() as u32;
                if self.eat(Kind::LBrace) {
                    let mut fields = Vec::new();
                    while !self.at(Kind::RBrace) {
                        let span = self.current.start;
                        if self.source.get(self.current.span(self.file).range()) != Some("local") {
                            return self.expected("expected a local column");
                        }
                        self.bump();
                        let name = self.name()?;
                        self.require(Kind::Colon, "expected : before the column type")?;
                        let ty = self.type_ref(false)?;
                        self.require(Kind::Equal, "expected = before the column default")?;
                        let default = self.expr()?;
                        self.statement_end("end the local column with ;")?;
                        fields.push(Node {
                            span: self.span_from(span),
                            kind: Decl::QueryLocal { name, ty, default },
                        });
                    }
                    self.bump();
                    self.ast.declarations.extend(fields);
                }
                let end = self.ast.declarations.len() as u32;
                Ok(Decl::Query {
                    name,
                    terms,
                    locals: RangeDecls { start, end },
                })
            }
            Kind::Phase => {
                let name = self.name()?;
                let times = self.next.kind == Kind::Name
                    && &self.source[self.next.span(self.file).range()] == "times";
                let repeat = if times {
                    let count = self.header_expr(false)?;
                    self.bump();
                    self.require(Kind::In, "name the phase that repeats it: 4 times in Physics")?;
                    Some((count, self.name()?))
                } else {
                    None
                };
                let Schedule { cadence, order, .. } = self.schedule(ScheduleContext::Phase)?;
                if repeat.is_some() && cadence.is_some() {
                    return self.error(
                        "E205",
                        "a repeated phase has the cadence of the phase that contains it",
                        "remove every",
                    );
                }
                Ok(Decl::Phase {
                    name,
                    repeat,
                    cadence,
                    order,
                })
            }
            Kind::System => {
                let name = self.name()?;
                let schedule = self.schedule(ScheduleContext::System)?;
                let guard = self.row_guard.take();
                let tags = std::mem::take(&mut self.row_tags);
                let body = self.block()?;
                let mut body = self.tag_body(&tags, body);
                if let Some(guard) = guard {
                    // `for (...) where cond` leaves the row when it is false.
                    let span = self.ast.expression(guard).span;
                    let not = self.node(
                        span,
                        Expr::Unary {
                            op: Unary::Not,
                            arg: guard,
                        },
                    );
                    let leave = self.bind_block(span, vec![Stmt::Return(None)]);
                    let test = Stmt::If {
                        condition: Condition::Value(not),
                        body: leave,
                        alternative: None,
                    };
                    body = self.bind_block(span, vec![test, Stmt::Block(body)]);
                }
                Ok(Decl::System {
                    name,
                    schedule,
                    body,
                })
            }
            Kind::On => self.handler(),
            _ => self.error_at(
                token,
                "E203",
                "expected a declaration",
                "start a declaration such as struct, system or name { ... }",
            ),
        }
    }

    fn operator(&mut self, constant: bool, inline: bool) -> Parsed<Decl> {
        let op = match self.current.kind {
            Kind::Plus => Binary::Add,
            Kind::Minus => Binary::Subtract,
            Kind::Star => Binary::Multiply,
            Kind::Slash => Binary::Divide,
            Kind::Percent => Binary::Remainder,
            _ => return self.expected("expected +, -, *, / or % after operator"),
        };
        let token = self.bump();
        let name = self.intern(token);
        self.function_rest(name, constant, inline, Some(op))
    }

    fn function(&mut self, constant: bool, inline: bool) -> Parsed<Decl> {
        let name = self.name()?;
        self.function_rest(name, constant, inline, None)
    }

    fn function_rest(
        &mut self,
        name: Name,
        constant: bool,
        inline: bool,
        operator: Option<Binary>,
    ) -> Parsed<Decl> {
        let params = self.fields(FieldContext::Parameters)?;
        let result = if self.eat(Kind::Arrow) {
            Some(self.type_ref(false)?)
        } else {
            None
        };
        let body = self.block()?;
        Ok(Decl::Function {
            name,
            constant,
            inline,
            operator,
            params,
            result,
            body,
        })
    }

    pub(super) fn prefab_base(&mut self) -> Parsed<Option<Name>> {
        if self.eat(Kind::Colon) {
            self.name().map(Some)
        } else {
            Ok(None)
        }
    }

    pub(super) fn binding_value(&mut self) -> Parsed<(Name, Option<TypeRef>, ExprId)> {
        let name = self.name()?;
        let ty = if self.eat(Kind::Colon) {
            Some(self.type_ref(false)?)
        } else {
            None
        };
        self.require(Kind::Equal, "expected = before the initializer")?;
        let value = if ty.is_some_and(|ty| ty.buffer)
            && self.at(Kind::LBracket)
            && self.next.kind == Kind::RBracket
        {
            let start = self.bump().start;
            self.bump();
            self.expression_node(start, Expr::Array(Default::default()))
        } else {
            self.expr()?
        };
        Ok((name, ty, value))
    }

    pub(super) fn fields(&mut self, context: FieldContext) -> Parsed<List<Field>> {
        self.require(
            Kind::LParen,
            "expected ( before the field or parameter list",
        )?;
        self.separated(
            ListEnd::Token(Kind::RParen),
            true,
            |ast| &mut ast.fields,
            |p| {
                let constant = matches!(context, FieldContext::Prefab) && p.eat(Kind::Const);
                let name = p.name()?;
                if matches!(context, FieldContext::Parameters | FieldContext::Prefab) {
                    p.not_private(name);
                }
                p.require(Kind::Colon, "expected : between the name and its type")?;
                let ty = p.type_ref(matches!(context, FieldContext::Parameters))?;
                let default = if matches!(
                    context,
                    FieldContext::Fields | FieldContext::Resource | FieldContext::Prefab
                ) && p.eat(Kind::Equal)
                {
                    // `title: string = bind "{Match.score}"` follows what it reads.
                    let bound = matches!(context, FieldContext::Resource)
                        && p.word("bind")
                        && !matches!(p.next.kind, Kind::Comma | Kind::RParen);
                    if bound {
                        p.bump();
                        p.resources.bound.insert(name.span.start);
                    }
                    // A buffer has no other default than `[]`.
                    if ty.buffer && !bound {
                        p.require(Kind::LBracket, "a buffer field starts empty: write = []")?;
                        p.require(Kind::RBracket, "a buffer field starts empty: write = []")?;
                        None
                    } else {
                        Some(p.expr()?)
                    }
                } else {
                    None
                };
                Ok(Field {
                    name,
                    ty,
                    default,
                    constant,
                })
            },
        )
    }

    pub(super) fn type_ref(&mut self, allow_borrow: bool) -> Parsed<TypeRef> {
        let start = self.current.start;
        let mode = if allow_borrow {
            self.binding_borrow().unwrap_or(PassMode::Value)
        } else {
            PassMode::Value
        };
        if self.eat(Kind::LBracket) {
            let inner = self.type_ref(false)?;
            if inner.buffer {
                return self.expected("a fixed array cannot contain buffers");
            }
            self.require(Kind::Semicolon, "expected ; before the array length")?;
            let dim = self.expr()?;
            self.require(Kind::RBracket, "expected ] after the array length")?;
            let mut dims = self.ast.args.get(inner.dims).to_vec();
            dims.push(dim);
            return Ok(TypeRef {
                span: self.span_from(start),
                name: inner.name,
                mode,
                dims: self.ast.args.store(dims),
                buffer: inner.buffer,
            });
        }
        if self.at(Kind::Prefab) {
            let name = self.prefab_type()?;
            return Ok(TypeRef {
                span: name.span,
                name,
                mode,
                dims: Default::default(),
                buffer: false,
            });
        }
        let is_buffer = self.source.get(self.current.span(self.file).range()) == Some("Buffer");
        let name = self.name()?;
        if is_buffer && self.eat(Kind::Less) {
            let inner = self.type_ref(false)?;
            if inner.buffer {
                return self.expected("buffers cannot be nested");
            }
            self.require(Kind::Greater, "expected > after the buffer element type")?;
            return Ok(TypeRef {
                span: self.span_from(start),
                mode,
                buffer: true,
                ..inner
            });
        }
        // `F.Type`: the type of the field that `F` stands for, or `F` itself.
        // `F.Owner`: the struct with this field, or `F` itself.
        let name = if self.at(Kind::Dot) && self.is_argument(name.symbol) {
            self.bump();
            let owner = self.word("Owner");
            self.keyword(if owner { "Owner" } else { "Type" })?;
            let span = self.span_from(start);
            match self.field_path(name.symbol) {
                Some((component, _)) if owner => Name { span, ..component },
                Some((component, fields)) => self.field_type_name(component, fields, span),
                None => name,
            }
        } else {
            name
        };
        Ok(TypeRef {
            span: self.span_from(start),
            name,
            mode,
            dims: Default::default(),
            buffer: false,
        })
    }

    pub(super) fn binding_borrow(&mut self) -> Option<PassMode> {
        self.eat(Kind::Amp).then(|| {
            if self.eat(Kind::Mut) {
                PassMode::Exclusive
            } else {
                PassMode::Shared
            }
        })
    }

    fn query_terms(&mut self, takes: Takes) -> Parsed<List<QueryTerm>> {
        self.require(Kind::LParen, "expected ( before the query terms")?;
        self.separated(
            ListEnd::Token(Kind::RParen),
            true,
            |ast| &mut ast.terms,
            |p| p.query_term(takes),
        )
    }

    pub(super) fn query_term(&mut self, takes: Takes) -> Parsed<QueryTerm> {
        let start = self.current.start;
        let borrow = self.binding_borrow();
        let mut fields = Vec::new();
        let mut binding = if self.at(Kind::Name) && self.next.kind == Kind::Colon {
            let name = self.name()?;
            self.not_private(name);
            self.bump();
            Some(name)
        } else {
            None
        };
        let filter = match self.current.kind {
            Kind::Bang => Filter::Excluded,
            Kind::Question => Filter::Optional,
            Kind::Changed => Filter::Changed,
            _ => Filter::Required,
        };
        if filter != Filter::Required {
            self.bump();
        }
        let selector = if self.eat(Kind::LParen) {
            let relation = self.name()?;
            self.require(
                Kind::Comma,
                "expected , between the relation and its target",
            )?;
            let target = if self.eat(Kind::Equal) {
                if takes == Takes::Values {
                    let value = self.expr()?;
                    match self.ast.expression(value).kind {
                        Expr::Name(name) => QueryTarget::Fixed(name),
                        _ => QueryTarget::Value(value),
                    }
                } else {
                    QueryTarget::Fixed(self.scene_target()?)
                }
            } else if self.eat(Kind::As) {
                QueryTarget::Binding(self.name()?)
            } else if self.word("from") {
                self.bump();
                if self.word("_") {
                    self.bump();
                    QueryTarget::From(None)
                } else {
                    QueryTarget::From(Some(self.name()?))
                }
            } else if self.at(Kind::Name)
                && &self.source[self.current.span(self.file).range()] == "_"
            {
                self.bump();
                QueryTarget::Any
            } else {
                return self.error(
                    "E204",
                    "expected an explicit query target",
                    "write = entity to match a target, as name to bind it, _ for any target, or from name for the source that holds the row",
                );
            };
            self.require(Kind::RParen, "expected ) after the relation target")?;
            Selector::Pair { relation, target }
        } else {
            let name = self.name()?;
            let name = match self.field_path(name.symbol) {
                Some((component, path)) => {
                    fields = path;
                    Name {
                        span: name.span,
                        ..component
                    }
                }
                None => name,
            };
            while self.at(Kind::Dot) {
                // Variants begin with a capital letter, fields do not.
                let variant = fields.is_empty()
                    && self.source[self.next.span(self.file).range()]
                        .starts_with(|c: char| c.is_ascii_uppercase());
                if takes == Takes::Components || variant && filter != Filter::Required {
                    return self.error(
                        "E207",
                        "only a loop, a search or a system takes a part of a component",
                        if variant {
                            "take the machine, then test it: where trip == Trip.Home"
                        } else {
                            "take the whole component, then read its field"
                        },
                    );
                }
                self.bump();
                let part = self.name()?;
                if !variant {
                    fields.push(part);
                    continue;
                }
                let tagged = self.tag(name, part, binding, borrow);
                self.keep_tag(tagged);
                return Ok(QueryTerm {
                    span: self.span_from(start),
                    binding: Some(tagged.hidden),
                    borrow,
                    filter,
                    selector: Selector::Name(name),
                });
            }
            if !fields.is_empty() && matches!(filter, Filter::Optional | Filter::Changed) {
                return self.error(
                    "E207",
                    "a field is a plain term",
                    "write ? and changed before the whole component",
                );
            }
            // Without a name, the term only asks for the component.
            if let Some(name_of_field) = binding
                && !fields.is_empty()
            {
                let tagged = self.field_tag(name, &fields, name_of_field, borrow);
                self.keep_tag(tagged);
                binding = Some(tagged.hidden);
            }
            if self.word("of") {
                self.bump();
                let mut relation = self.name()?;
                let mut path = Vec::new();
                while self.word("of") {
                    self.bump();
                    path.push(std::mem::replace(&mut relation, self.name()?));
                }
                path.reverse();
                Selector::Lookup {
                    component: name,
                    relation,
                    path: self.ast.variants.store(path),
                }
            } else {
                Selector::Name(name)
            }
        };
        Ok(QueryTerm {
            span: self.span_from(start),
            binding,
            borrow,
            filter,
            selector,
        })
    }

    fn handler(&mut self) -> Parsed<Decl> {
        // `on<K> Full<K>(f)`: the parameters are bound when this is read.
        if self.eat(Kind::Less) {
            while !self.eat(Kind::Greater) {
                self.name()?;
                self.eat(Kind::Comma);
            }
        }
        if self.at(Kind::Changed) {
            return self.change_handler();
        }
        let trigger = match self.current.kind {
            Kind::Enter | Kind::Exit => {
                let keyword = self.bump();
                let entering = keyword.kind == Kind::Enter;
                let query = self.name()?;
                if self.eat(Kind::Dot) {
                    let mut state = query;
                    let mut variant = self.name()?;
                    // `on enter Match.round.Playing`
                    if self.eat(Kind::Dot) {
                        state = self.state_field(query, variant);
                        variant = self.name()?;
                    }
                    Trigger::State {
                        entering,
                        state,
                        variant,
                    }
                } else {
                    self.require(Kind::LParen, "name the entity: on enter Slowed(id)")?;
                    let binding = self.name()?;
                    if entering && self.at(Kind::Comma) {
                        return self.expected("read the component in the body: id[Slowed]");
                    }
                    let old = if self.eat(Kind::Comma) {
                        Some(self.name()?)
                    } else {
                        None
                    };
                    self.require(Kind::RParen, "expected ) after the entity")?;
                    let event = self
                        .ast
                        .declarations()
                        .find_map(|(id, node)| match node.kind {
                            Decl::MembershipEvent {
                                query: name,
                                entering: direction,
                                ..
                            } if name.symbol == query.symbol && direction == entering => Some(id),
                            _ => None,
                        });
                    let event = event.unwrap_or_else(|| {
                        let id = DeclId::from_index(self.ast.declarations.len());
                        self.ast.declarations.push(Node {
                            span: query.span,
                            kind: Decl::MembershipEvent {
                                query,
                                entering,
                                old: None,
                            },
                        });
                        id
                    });
                    if old.is_some()
                        && let Decl::MembershipEvent { old, .. } =
                            &mut self.ast.declarations[event.index()].kind
                    {
                        *old = Some(query);
                    }
                    Trigger::Membership {
                        event,
                        query,
                        binding,
                        old,
                    }
                }
            }
            _ => {
                let event = self.name()?;
                let (binding, filters) = if self.at(Kind::LParen) && self.next.kind == Kind::RParen
                {
                    self.bump();
                    self.bump();
                    (self.fresh(event.span), List::default())
                } else if self.eat(Kind::LParen) {
                    let first = self.name()?;
                    let (binding, filters) = if self.at(Kind::Colon) || self.at(Kind::Comma) {
                        let (binding, left) = if self.eat(Kind::Comma) {
                            (first, self.name()?)
                        } else {
                            (self.fresh(event.span), first)
                        };
                        self.require(Kind::Colon, "expected : before the component")?;
                        let a = self.name()?;
                        self.require(Kind::Comma, "expected a second entity filter")?;
                        let right = self.name()?;
                        self.require(Kind::Colon, "expected : before the component")?;
                        let b = self.name()?;
                        let filters = self.ast.groups.store([(left, a), (right, b)].map(
                            |(name, component)| GroupBinding {
                                name,
                                component,
                                borrow: None,
                            },
                        ));
                        (binding, filters)
                    } else {
                        (first, List::default())
                    };
                    self.require(Kind::RParen, "expected ) after the event binding")?;
                    (binding, filters)
                } else {
                    (self.fresh(event.span), List::default())
                };
                Trigger::Event {
                    event,
                    binding,
                    filters,
                }
            }
        };
        let name = if self.eat(Kind::As) {
            Some(self.name()?)
        } else {
            None
        };
        let context = match trigger {
            Trigger::Event { .. } | Trigger::Membership { .. } => ScheduleContext::Event,
            Trigger::State { .. } => ScheduleContext::Hook,
        };
        let schedule = self.schedule(context)?;
        let body = self.block()?;
        Ok(Decl::Handler {
            trigger,
            name,
            schedule,
            body,
        })
    }

    /// `on changed(a, b) as Name`: once at the start, then after a change.
    fn change_handler(&mut self) -> Parsed<Decl> {
        let start = self.bump().start;
        if !self.at(Kind::LParen) {
            return self.expected("write what is watched in parentheses: on changed(Match.score)");
        }
        let sources = self.change_sources()?;
        let changed = self.expression_node(start, Expr::Changed(sources));
        let name = if self.eat(Kind::As) {
            self.name()?
        } else {
            let span = self.span_from(start);
            self.fresh(span)
        };
        let mut schedule = self.schedule(ScheduleContext::System)?;
        if schedule.query.is_some() {
            return self.error(
                "E205",
                "on changed has no rows",
                "a system takes rows: write changed before the component in its for",
            );
        }
        schedule.condition = Some(match schedule.condition {
            None => changed,
            Some(left) => {
                let span = self.ast.expression(left).span;
                self.node(
                    span,
                    Expr::Binary {
                        op: Binary::And,
                        left,
                        right: changed,
                    },
                )
            }
        });
        let body = self.block()?;
        Ok(Decl::System {
            name,
            schedule,
            body,
        })
    }

    fn bind_declaration(&mut self) -> Parsed<Decl> {
        if self.synthetic.is_none() {
            return self.error(
                "E203",
                "a derived value is a field",
                "write resource Hud(title: string = bind \"{Match.score}\"), or bind on a field of a component",
            );
        }
        let name = self.name()?;
        if self.eat(Kind::For) {
            let query = self.query_terms(Takes::Components)?;
            self.require(Kind::LBrace, "expected { before the projection fields")?;
            let mark = self.ast.values.mark();
            let result = self.projection_fields();
            let fields = self.ast.values.finish(mark);
            result?;
            Ok(Decl::Projection {
                name,
                query,
                fields,
            })
        } else {
            self.require(
                Kind::Equal,
                "write = for a scalar derivation or for (...) for a projection",
            )?;
            let value = self.expr()?;
            self.require(Kind::Semicolon, "end the derivation with ;")?;
            Ok(Decl::Derive {
                name,
                ty: None,
                value,
            })
        }
    }

    fn projection_fields(&mut self) -> Parsed<()> {
        while !self.eat(Kind::RBrace) {
            if self.at(Kind::Eof) || declaration_keyword(self.current.kind) {
                return self.expected("expected } to close the projection");
            }
            let start = self.current.start;
            match self.projection_field() {
                Ok(field) => self.ast.values.push(field),
                Err(Failed) => self.recover_statement(start),
            }
        }
        Ok(())
    }

    fn projection_field(&mut self) -> Parsed<ValueField> {
        let name = self.name()?;
        self.require(Kind::Equal, "expected = after the projection field name")?;
        let value = self.expr()?;
        self.require(Kind::Semicolon, "end the projection field with ;")?;
        Ok(ValueField {
            name: Some(name),
            value,
        })
    }

    pub(super) fn schedule(&mut self, context: ScheduleContext) -> Parsed<Schedule> {
        let mut schedule = Schedule::default();
        self.row_tags.clear();
        let from = self.ast.expressions.len();
        if matches!(context, ScheduleContext::System | ScheduleContext::Event) && self.eat(Kind::In)
        {
            schedule.phase = Some(self.name()?);
        }
        if matches!(context, ScheduleContext::System) && self.eat(Kind::For) {
            let mark = self.tags();
            schedule.query = Some(self.query_terms(Takes::Parts)?);
            self.row_tags = self.take_tags(mark);
            if self.word("where") {
                self.bump();
                let condition = self.header_expr(false)?;
                let span = self.ast.expression(condition).span;
                self.row_guard = Some(self.node(span, Expr::Group(condition)));
            }
        }
        if matches!(context, ScheduleContext::System | ScheduleContext::Phase)
            && self.eat(Kind::Every)
        {
            let period = self.header_expr(false)?;
            schedule.cadence = Some(Cadence { period });
        }
        if matches!(context, ScheduleContext::System | ScheduleContext::Event)
            && self.eat(Kind::When)
        {
            schedule.condition = Some(self.header_expr(false)?);
        }
        if !self.row_tags.is_empty() {
            let tags = std::mem::take(&mut self.row_tags);
            self.row_guard = self.tag_filter(&tags, from, self.row_guard);
            self.row_tags = tags;
        }
        let mark = self.ast.orders.mark();
        let result = self.order_constraints();
        schedule.order = self.ast.orders.finish(mark);
        result?;
        if matches!(
            self.current.kind,
            Kind::As | Kind::In | Kind::For | Kind::Every | Kind::When
        ) {
            return self.error(
                "E205",
                "misplaced, duplicate or unsupported scheduling clause",
                "keep the permitted clauses in order: as, in, for, every, when, before or after",
            );
        }
        Ok(schedule)
    }

    fn order_constraints(&mut self) -> Parsed<()> {
        loop {
            let direction = match self.current.kind {
                Kind::Before => Direction::Before,
                Kind::After => Direction::After,
                _ => return Ok(()),
            };
            let start = self.bump().start;
            let target = self.name()?;
            self.ast.orders.push(Order {
                span: self.span_from(start),
                direction,
                target,
            });
        }
    }

    pub(super) fn state_variant(&mut self) -> Parsed<(Name, Name)> {
        let state = self.name()?;
        self.require(Kind::Dot, "write a state and variant as State.Variant")?;
        Ok((state, self.name()?))
    }
}
