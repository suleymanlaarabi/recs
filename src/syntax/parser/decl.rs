use super::*;

#[derive(Clone, Copy)]
enum FieldContext {
    Fields,
    Parameters,
    Event,
}

#[derive(Clone, Copy)]
enum ScheduleContext {
    Phase,
    System,
    Event,
    Hook,
}

impl<T: TokenStream> Parser<'_, T> {
    pub(super) fn declaration(&mut self) -> Parsed<Decl> {
        let token = self.bump();
        match token.kind {
            Kind::Name => {
                let name = self.intern(token);
                let base = self.prefab_base()?;
                let entries = self.world_entries()?;
                Ok(Decl::Entity {
                    name,
                    base,
                    entries,
                })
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
                loop {
                    let flag = match self.current.kind {
                        Kind::Exclusive => &mut exclusive,
                        Kind::Acyclic => &mut acyclic,
                        _ => break,
                    };
                    if *flag {
                        return self.error(
                            "E204",
                            "duplicate relation modifier",
                            "write exclusive and acyclic at most once each",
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
                })
            }
            Kind::Event => {
                let name = self.name()?;
                let fields = self.fields(FieldContext::Event)?;
                Ok(Decl::Event { name, fields })
            }
            Kind::Mut | Kind::Const => {
                let (name, ty, value) = self.binding()?;
                Ok(Decl::Global {
                    mutable: token.kind == Kind::Mut,
                    name,
                    ty,
                    value,
                })
            }
            Kind::Prefab => {
                let name = self.name()?;
                let base = self.prefab_base()?;
                let entries = self.world_entries()?;
                Ok(Decl::Prefab {
                    name,
                    base,
                    entries,
                })
            }
            Kind::Fn => {
                let name = self.name()?;
                let params = self.fields(FieldContext::Parameters)?;
                let result = if self.eat(Kind::Arrow) {
                    Some(self.type_ref(false)?)
                } else {
                    None
                };
                let body = self.block()?;
                Ok(Decl::Function {
                    name,
                    params,
                    result,
                    body,
                })
            }
            Kind::Query => {
                let name = self.name()?;
                let terms = self.query_terms()?;
                Ok(Decl::Query { name, terms })
            }
            Kind::State => {
                let name = self.name()?;
                self.require(Kind::LBrace, "expected { before the state variants")?;
                let variants = self.separated(
                    ListEnd::Token(Kind::RBrace),
                    false,
                    |ast| &mut ast.variants,
                    Self::name,
                )?;
                Ok(Decl::State { name, variants })
            }
            Kind::Phase => {
                let name = self.name()?;
                let Schedule { cadence, order, .. } = self.schedule(ScheduleContext::Phase)?;
                Ok(Decl::Phase {
                    name,
                    cadence,
                    order,
                })
            }
            Kind::System => {
                let name = self.name()?;
                let schedule = self.schedule(ScheduleContext::System)?;
                let body = self.block()?;
                Ok(Decl::System {
                    name,
                    schedule,
                    body,
                })
            }
            Kind::On => self.handler(),
            Kind::Derive => self.derive_decl(),
            _ => self.error_at(
                token,
                "E203",
                "expected a declaration",
                "start a declaration such as struct, system or name { ... }",
            ),
        }
    }

    fn prefab_base(&mut self) -> Parsed<Option<Name>> {
        if self.eat(Kind::Colon) {
            self.name().map(Some)
        } else {
            Ok(None)
        }
    }

    pub(super) fn binding(&mut self) -> Parsed<(Name, Option<TypeRef>, ExprId)> {
        let name = self.name()?;
        let ty = if self.eat(Kind::Colon) {
            Some(self.type_ref(false)?)
        } else {
            None
        };
        self.require(Kind::Equal, "expected = before the initializer")?;
        let value = self.expr()?;
        self.require(Kind::Semicolon, "end the declaration with ;")?;
        Ok((name, ty, value))
    }

    fn fields(&mut self, context: FieldContext) -> Parsed<List<Field>> {
        self.require(
            Kind::LParen,
            "expected ( before the field or parameter list",
        )?;
        self.separated(
            ListEnd::Token(Kind::RParen),
            true,
            |ast| &mut ast.fields,
            |p| {
                let name = p.name()?;
                p.require(Kind::Colon, "expected : between the name and its type")?;
                let ty = p.type_ref(matches!(context, FieldContext::Parameters))?;
                let default = if matches!(context, FieldContext::Fields) && p.eat(Kind::Equal) {
                    Some(p.expr()?)
                } else {
                    None
                };
                Ok(Field { name, ty, default })
            },
        )
    }

    fn type_ref(&mut self, allow_borrow: bool) -> Parsed<TypeRef> {
        let start = self.current.start;
        let mode = if allow_borrow && self.eat(Kind::Amp) {
            if self.eat(Kind::Mut) {
                PassMode::Exclusive
            } else {
                PassMode::Shared
            }
        } else {
            PassMode::Value
        };
        let name = self.name()?;
        Ok(TypeRef {
            span: self.span_from(start),
            name,
            mode,
        })
    }

    pub(super) fn world_entries(&mut self) -> Parsed<List<Entry>> {
        self.require(Kind::LBrace, "expected { before world entries")?;
        let mark = self.ast.entries.mark();
        let result = self.world_entries_inner();
        let entries = self.ast.entries.finish(mark);
        result.map(|()| entries)
    }

    fn world_entries_inner(&mut self) -> Parsed<()> {
        while !self.eat(Kind::RBrace) {
            if self.at(Kind::Eof) || declaration_keyword(self.current.kind) {
                return self.expected("expected } to close the world entries");
            }
            let start = self.current.start;
            let entry = self.world_entry(start);
            match entry {
                Ok(entry) => self.ast.entries.push(entry),
                Err(Failed) => {
                    if self.current.start == start {
                        self.bump();
                    }
                    while !matches!(
                        self.current.kind,
                        Kind::Eof | Kind::RBrace | Kind::Name | Kind::LParen
                    ) && !declaration_keyword(self.current.kind)
                    {
                        self.bump();
                    }
                }
            }
        }
        Ok(())
    }

    fn world_entry(&mut self, start: u32) -> Parsed<Entry> {
        let key = self.world_key()?;
        let value = if self.eat(Kind::Colon) {
            let start = self.current.start;
            let fields = self.record()?;
            Some(self.expression_node(start, Expr::Record { ty: None, fields }))
        } else {
            None
        };
        Ok(Entry {
            span: self.span_from(start),
            key,
            value,
        })
    }

    fn query_terms(&mut self) -> Parsed<List<QueryTerm>> {
        self.require(Kind::LParen, "expected ( before the query terms")?;
        self.separated(
            ListEnd::Token(Kind::RParen),
            true,
            |ast| &mut ast.terms,
            Self::query_term,
        )
    }

    pub(super) fn query_term(&mut self) -> Parsed<QueryTerm> {
        let start = self.current.start;
        let binding = if self.at(Kind::Name) && self.next.kind == Kind::Colon {
            let name = self.name()?;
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
            let target = self.name()?;
            self.require(Kind::RParen, "expected ) after the relation target")?;
            Selector::Pair { relation, target }
        } else {
            Selector::Name(self.name()?)
        };
        Ok(QueryTerm {
            span: self.span_from(start),
            binding,
            filter,
            selector,
        })
    }

    fn handler(&mut self) -> Parsed<Decl> {
        let trigger = match self.current.kind {
            Kind::Enter | Kind::Exit => {
                let entering = self.bump().kind == Kind::Enter;
                let (state, variant) = self.state_variant()?;
                Trigger::State {
                    entering,
                    state,
                    variant,
                }
            }
            _ => {
                let event = self.name()?;
                self.require(Kind::LParen, "expected ( before the event binding")?;
                let binding = self.name()?;
                self.require(Kind::RParen, "expected ) after the event binding")?;
                Trigger::Event { event, binding }
            }
        };
        let name = if self.eat(Kind::As) {
            Some(self.name()?)
        } else {
            None
        };
        let context = match trigger {
            Trigger::Event { .. } => ScheduleContext::Event,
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

    fn derive_decl(&mut self) -> Parsed<Decl> {
        let name = self.name()?;
        if self.eat(Kind::For) {
            let query = self.query_terms()?;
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
            Ok(Decl::Derive { name, value })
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

    fn schedule(&mut self, context: ScheduleContext) -> Parsed<Schedule> {
        let mut schedule = Schedule::default();
        if matches!(context, ScheduleContext::System | ScheduleContext::Event) && self.eat(Kind::In)
        {
            schedule.phase = Some(self.name()?);
        }
        if matches!(context, ScheduleContext::System) && self.eat(Kind::For) {
            schedule.query = Some(self.query_terms()?);
        }
        if matches!(context, ScheduleContext::System | ScheduleContext::Phase)
            && self.eat(Kind::Every)
        {
            let period = self.header_expr(false)?;
            let clock = if self.eat(Kind::Using) {
                Some(self.name()?)
            } else {
                None
            };
            schedule.cadence = Some(Cadence { period, clock });
        }
        if matches!(context, ScheduleContext::System | ScheduleContext::Event)
            && self.eat(Kind::When)
        {
            schedule.condition =
                Some(self.header_expr(matches!(context, ScheduleContext::System))?);
        }
        let mark = self.ast.orders.mark();
        let result = self.order_constraints();
        schedule.order = self.ast.orders.finish(mark);
        result?;
        if matches!(
            self.current.kind,
            Kind::As | Kind::In | Kind::For | Kind::Every | Kind::Using | Kind::When
        ) {
            return self.error("E205", "misplaced, duplicate or unsupported scheduling clause", "keep the permitted clauses in order: as, in, for, every ... using ..., when, before or after");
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
