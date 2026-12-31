//! `machine`: a component in one of several variants, each with its own fields.
//! The parser writes it as a struct, the enum of its variants and the
//! functions of `machine.ecs`, which serve the transitions and the timers.
use super::*;
use crate::syntax::engine;

const TEMPLATE: &str = engine::MACHINE;

/// The parts of the template, in order.
#[derive(Clone, Copy)]
enum Section {
    Machine,
    Living,
    After,
    Component,
    Duration,
    Clock,
    Paused,
    Tree,
}

impl Section {
    fn range(self) -> std::ops::Range<usize> {
        let base = engine::UI.len() + engine::SURFACE.len();
        let at = |section: usize| match section {
            0 => 0,
            1 => TEMPLATE.find("// Only for a machine").unwrap(),
            2 => TEMPLATE.find("// Repeated for each `after`. All").unwrap(),
            3 => TEMPLATE.find("// Repeated for each component").unwrap(),
            4 => TEMPLATE.find("// Repeated for each such clock: ").unwrap(),
            5 => TEMPLATE.find("// Repeated for each `after` and").unwrap(),
            6 => TEMPLATE.find("// The other form").unwrap(),
            7 => TEMPLATE.find("// Ends the children").unwrap(),
            _ => TEMPLATE.len(),
        };
        base + at(self as usize)..base + at(self as usize + 1)
    }
}

#[derive(Clone, Copy)]
enum When {
    Enter,
    Exit,
    After { delay: ExprId, schedule: Schedule },
}

struct Hook {
    machine: Name,
    variant: Name,
    id: Name,
    payload: Option<Name>,
    when: When,
    body: BlockId,
    span: Span,
}

/// `entity.add(Component, value) for delay`.
struct Lease {
    component: Name,
    condition: Option<ExprId>,
    lend: Name,
    /// The condition as it is written: the same one shares its clock.
    text: String,
}

/// A part of a component written where a component is expected: a variant of a
/// machine or a field. `hidden` names the whole component.
#[derive(Clone, Copy)]
pub(super) struct Tagged {
    pub binding: Option<Name>,
    pub borrow: Option<PassMode>,
    pub hidden: Name,
    pub component: Name,
    /// The variant alone, or the fields that lead to the value.
    pub path: List<Name>,
    pub variant: bool,
}

#[derive(Default)]
pub(super) struct Machines {
    /// The functions that request a transition, by machine.
    requests: Vec<(Name, Name)>,
    /// Values such as `Trip.Waiting {till}`, completed once machines are known.
    values: Vec<(ExprId, Name, Name, Option<List<ValueField>>)>,
    hooks: Vec<Hook>,
    leases: Vec<Lease>,
    /// The functions that read the time left of a component.
    left: Vec<(Name, Name)>,
    /// The statements that add a component for a time.
    lent: std::collections::HashSet<StmtId>,
    /// The variants that the program names, to check them.
    uses: Vec<(Name, Name)>,
    tagged: Vec<Tagged>,
    /// The payloads read as `Machine.Variant` where the component has the name
    /// of the machine.
    places: std::collections::HashSet<ExprId>,
    /// Those of each search, by its index.
    searched: HashMap<u32, Vec<Tagged>>,
}

impl<T: TokenStream> Parser<'_, T> {
    /// The function of `id.left(Slowed)`, the time before a component ends.
    pub(super) fn left_reader(&mut self, component: Name) -> Name {
        let known = (self.machines.left.iter())
            .find(|(name, _)| name.symbol == component.symbol)
            .map(|(_, function)| *function);
        let function = known.unwrap_or_else(|| {
            let function = self.fresh(component.span);
            self.machines.left.push((component, function));
            function
        });
        Name {
            span: component.span,
            ..function
        }
    }

    /// Another name with the same spelling, that no program can write.
    fn twin(&mut self, name: Name) -> Name {
        let symbol = Symbol::from_index(self.ast.symbols.len());
        self.ast.symbols.push(self.ast.symbols[name.symbol.index()]);
        Name { symbol, ..name }
    }

    pub(super) fn plain_type(&self, name: Name) -> TypeRef {
        TypeRef {
            span: name.span,
            name,
            mode: PassMode::Value,
            dims: List::default(),
            buffer: false,
        }
    }

    /// `machine Name { Variant, Variant(field: Type), ... }`
    pub(super) fn machine_declaration(&mut self) -> Parsed<Decl> {
        self.bump();
        let name = self.name()?;
        self.require(Kind::LBrace, "expected { before the variants")?;
        let mut variants = Vec::new();
        while !self.at(Kind::RBrace) {
            let variant = self.name()?;
            let payload = if self.at(Kind::LParen) {
                let fields = self.fields(decl::FieldContext::Fields)?;
                for field in self.ast.fields(fields).to_vec() {
                    if field.ty.buffer {
                        self.diagnostics.push(
                            Diagnostic::new("E304", field.ty.span, "a variant keeps no buffer")
                                .help("put the buffer in another component of the entity"),
                        );
                    }
                }
                let payload = self.twin(variant);
                self.ast.declarations.push(Node {
                    span: variant.span,
                    kind: Decl::Struct {
                        name: payload,
                        fields,
                    },
                });
                Some(payload)
            } else {
                None
            };
            variants.push((variant, payload));
            if !self.eat(Kind::Comma) {
                break;
            }
        }
        self.require(Kind::RBrace, "expected , or } after the variant")?;
        if variants.is_empty() {
            return self.expected("a machine needs a variant");
        }
        let span = name.span;
        let state = self.twin(name);
        let list = self.ast.variants.store(variants.iter().map(|v| v.0));
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Enum {
                name: state,
                variants: list,
            },
        });
        let base = self.node(span, Expr::Name(state));
        let first = self.node(
            span,
            Expr::Member {
                base,
                field: variants[0].0,
            },
        );
        let never = self.node(span, Expr::Number(Number::GeneratedDuration(u64::MAX)));
        let zero = self.node(span, Expr::Number(Number::Generated(0)));
        let key = self.known_name("__state", span);
        self.ast.machine_state = Some(key.symbol);
        let hidden = [
            (key, state, first),
            (
                self.known_name("__since", span),
                self.known_name("duration", span),
                never,
            ),
            (
                self.known_name("__serial", span),
                self.known_name("u32", span),
                zero,
            ),
        ];
        let mut fields = Vec::new();
        for (name, ty, default) in hidden {
            fields.push(Field {
                name,
                ty: self.plain_type(ty),
                default: Some(default),
                constant: false,
            });
        }
        for &(variant, payload) in &variants {
            if let Some(payload) = payload {
                fields.push(Field {
                    name: variant,
                    ty: self.plain_type(payload),
                    default: Some(self.node(variant.span, Expr::Zero)),
                    constant: false,
                });
            }
        }
        self.ast.machines.push(Machine {
            name,
            state,
            variants,
        });
        Ok(Decl::Struct {
            name,
            fields: self.ast.fields.store(fields),
        })
    }

    /// `(id, payload)` after the variant of a hook, then its body.
    fn hook_names(&mut self) -> Parsed<(Name, Option<Name>)> {
        self.require(Kind::LParen, "name the entity: (id) or (id, payload)")?;
        let id = self.name()?;
        let payload = if self.eat(Kind::Comma) {
            Some(self.name()?)
        } else {
            None
        };
        self.require(Kind::RParen, "expected ) after the names of the hook")?;
        Ok((id, payload))
    }

    /// `on enter Machine.Variant(id, payload) { ... }`, from the parenthesis.
    pub(super) fn machine_hook(
        &mut self,
        machine: Name,
        variant: Name,
        entering: bool,
    ) -> Parsed<()> {
        let start = machine.span.start;
        let (id, payload) = self.hook_names()?;
        let body = self.block()?;
        self.machines.uses.push((machine, variant));
        self.machines.hooks.push(Hook {
            machine,
            variant,
            id,
            payload,
            when: if entering { When::Enter } else { When::Exit },
            body,
            span: self.span_from(start),
        });
        Ok(())
    }

    /// `after delay in Machine.Variant(id, payload) { ... }`
    pub(super) fn machine_timer(&mut self) -> Parsed<()> {
        let start = self.bump().start;
        let delay = self.header_expr(false)?;
        self.require(Kind::In, "write after 2s in Machine.Variant(id) { ... }")?;
        let (machine, variant) = self.state_variant()?;
        let (id, payload) = self.hook_names()?;
        let schedule = self.schedule(decl::ScheduleContext::Event)?;
        let body = self.block()?;
        self.machines.uses.push((machine, variant));
        self.machines.hooks.push(Hook {
            machine,
            variant,
            id,
            payload,
            when: When::After { delay, schedule },
            body,
            span: self.span_from(start),
        });
        Ok(())
    }

    /// The function that asks for a transition of a machine.
    fn request(&mut self, machine: Name) -> Name {
        if let Some((_, go)) =
            (self.machines.requests.iter()).find(|(name, _)| name.symbol == machine.symbol)
        {
            return *go;
        }
        let go = self.fresh(machine.span);
        self.machines.requests.push((machine, go));
        go
    }

    fn machine_value(
        &mut self,
        span: Span,
        machine: Name,
        variant: Name,
        fields: Option<List<ValueField>>,
    ) -> ExprId {
        // Not shared with an equal node: it is completed later.
        let id = ExprId::from_index(self.ast.expressions.len());
        self.ast.expressions.push(Node {
            span,
            kind: Expr::Zero,
        });
        self.machines.uses.push((machine, variant));
        self.machines.values.push((id, machine, variant, fields));
        id
    }

    /// `Machine.Variant { fields }` as a value.
    pub(super) fn variant_record(&mut self, start: u32, member: ExprId) -> Parsed<Option<ExprId>> {
        let Some((machine, variant)) = self.named_variant(member) else {
            return Ok(None);
        };
        let fields = self.record()?;
        let span = self.span_from(start);
        Ok(Some(self.machine_value(
            span,
            machine,
            variant,
            Some(fields),
        )))
    }

    /// `A.B`, which can be a variant.
    fn named_variant(&self, id: ExprId) -> Option<(Name, Name)> {
        match self.ast.expression(id).kind {
            Expr::Member { base, field } => match self.ast.expression(base).kind {
                Expr::Name(name) => Some((name, field)),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn transition(&mut self) -> Parsed<Stmt> {
        self.bump();
        let start = self.current.start;
        const HELP: &str = "write a state and variant as State.Variant";
        if !self.at(Kind::Name) {
            return self.expected(HELP);
        }
        let target = self.header_expr(false)?;
        if !self.eat(Kind::Arrow) {
            return match self.named_variant(target) {
                Some((state, variant)) => Ok(Stmt::Transition { state, variant }),
                None => self.expected(HELP),
            };
        }
        let value_start = self.current.start;
        let (machine, variant) = self.state_variant()?;
        let fields = if self.at(Kind::LBrace) {
            Some(self.record()?)
        } else {
            None
        };
        let span = self.span_from(value_start);
        let value = self.machine_value(span, machine, variant, fields);
        let go = self.request(machine);
        let span = self.span_from(start);
        Ok(Stmt::Expr(self.call(span, go, vec![target, value])))
    }

    pub(super) fn call(&mut self, span: Span, function: Name, args: Vec<ExprId>) -> ExprId {
        let callee = self.node(span, Expr::Name(function));
        let args = self.ast.args.store(args);
        self.node(span, Expr::Call { callee, args })
    }

    pub(super) fn method(
        &mut self,
        span: Span,
        base: Name,
        field: Name,
        args: List<ExprId>,
    ) -> ExprId {
        let base = self.node(span, Expr::Name(base));
        let callee = self.node(span, Expr::Member { base, field });
        self.node(span, Expr::Call { callee, args })
    }

    /// `entity.add(...)` or `entity.remove(...)`: the entity, the method, the
    /// component and the arguments.
    fn structural(&self, id: ExprId) -> Option<(ExprId, Name, Name, List<ExprId>)> {
        let Expr::Call { callee, args } = self.ast.expression(id).kind else {
            return None;
        };
        let Expr::Member { base, field } = self.ast.expression(callee).kind else {
            return None;
        };
        let Expr::Name(component) = self.ast.expression(*self.ast.args(args).first()?).kind else {
            return None;
        };
        (self.is(field, "add") || self.is(field, "remove"))
            .then_some((base, field, component, args))
    }

    /// `entity.add(Component, value) for delay [when condition]`, at `for`.
    pub(super) fn lease(&mut self, start: u32, added: ExprId) -> Parsed<Stmt> {
        let Some((base, add, component, args)) = self.structural(added) else {
            return self.expected("only entity.add(Component, value) takes a duration");
        };
        if !self.is(add, "add") {
            return self.expected("only entity.add(Component, value) takes a duration");
        }
        self.bump();
        let mut text = String::new();
        let delay = self.header_expr(false)?;
        let condition = if self.eat(Kind::When) {
            let from = self.current.start;
            let condition = self.header_expr(false)?;
            text = self.source[from as usize..self.previous_end as usize].to_owned();
            Some(condition)
        } else {
            None
        };
        let known = (self.machines.leases.iter())
            .find(|lease| lease.component.symbol == component.symbol && lease.text == text)
            .map(|lease| lease.lend);
        let lend = known.unwrap_or_else(|| {
            let lend = self.fresh(component.span);
            self.machines.leases.push(Lease {
                component,
                condition,
                lend,
                text,
            });
            lend
        });
        let span = self.span_from(start);
        let id = self.fresh(span);
        let first = self.ast.statements.len();
        let call = self.method(span, id, add, args);
        let entity = self.node(span, Expr::Name(id));
        let lend = self.call(span, lend, vec![entity, delay]);
        let block = self.bind_block(
            span,
            vec![
                Stmt::Bind {
                    mutable: false,
                    name: id,
                    ty: None,
                    value: base,
                },
                Stmt::Expr(call),
                Stmt::Expr(lend),
            ],
        );
        self.machines.lent.insert(StmtId::from_index(first + 1));
        Ok(Stmt::Block(block))
    }

    /// Note a variant where a component is expected. Returns the machine.
    pub(super) fn tag(
        &mut self,
        machine: Name,
        variant: Name,
        binding: Option<Name>,
        borrow: Option<PassMode>,
    ) -> Tagged {
        let tagged = Tagged {
            binding,
            borrow,
            hidden: self.fresh(variant.span),
            component: machine,
            path: self.ast.variants.store([variant]),
            variant: true,
        };
        self.machines.uses.push((machine, variant));
        tagged
    }

    /// Note a field where a component is expected.
    pub(super) fn field_tag(
        &mut self,
        component: Name,
        fields: &[Name],
        binding: Name,
        borrow: Option<PassMode>,
    ) -> Tagged {
        Tagged {
            binding: Some(binding),
            borrow,
            hidden: self.fresh(binding.span),
            component,
            path: self.ast.variants.store(fields.iter().copied()),
            variant: false,
        }
    }

    pub(super) fn tags(&self) -> usize {
        self.machines.tagged.len()
    }

    pub(super) fn keep_tag(&mut self, tagged: Tagged) {
        self.machines.tagged.push(tagged);
    }

    pub(super) fn take_tags(&mut self, mark: usize) -> Vec<Tagged> {
        self.machines.tagged.split_off(mark)
    }

    /// Add the tests of the variants to a filter. In the expressions made since
    /// `from`, the names of the payloads become places.
    pub(super) fn tag_filter(
        &mut self,
        tags: &[Tagged],
        from: usize,
        filter: Option<ExprId>,
    ) -> Option<ExprId> {
        for tagged in tags {
            if let Some(binding) = tagged.binding {
                let base = self.node(binding.span, Expr::Name(tagged.hidden));
                let place = self.tag_place(base, tagged);
                let kind = self.ast.expression(place).kind;
                self.place_payload(from, binding, kind, tagged.variant);
            }
        }
        let mut tests = Vec::new();
        for tagged in tags {
            tests.extend(self.tag_test(tagged));
        }
        tests.extend(filter);
        tests.into_iter().reduce(|left, right| {
            let span = self.ast.expression(right).span;
            self.node(
                span,
                Expr::Binary {
                    op: Binary::And,
                    left,
                    right,
                },
            )
        })
    }

    /// `body`, where the payloads have their names.
    pub(super) fn tag_body(&mut self, tags: &[Tagged], body: BlockId) -> BlockId {
        let mut views = Vec::new();
        for tagged in tags {
            views.extend(self.tag_view(tagged));
        }
        if views.is_empty() {
            return body;
        }
        let span = self.ast.block(body).span;
        let condition = Condition::Chain(self.ast.conditions.store(views));
        self.bind_block(
            span,
            vec![Stmt::If {
                condition,
                body,
                alternative: None,
            }],
        )
    }

    pub(super) fn search_tags(&mut self, search: u32, tags: Vec<Tagged>) {
        if !tags.is_empty() {
            self.machines.searched.insert(search, tags);
        }
    }

    /// The payloads that a `first` takes: the row gives the machine, and the
    /// name goes to the fields of the variant.
    pub(super) fn found_tags(
        &mut self,
        search: ExprId,
        names: &mut [(Name, Option<PassMode>)],
    ) -> Vec<Condition> {
        let Expr::Search(index) = self.ast.expression(search).kind else {
            return Vec::new();
        };
        let tags = (self.machines.searched.get(&index).cloned()).unwrap_or_default();
        let mut views = Vec::new();
        for mut tagged in tags {
            for (name, borrow) in names.iter_mut() {
                if (tagged.binding).is_some_and(|binding| binding.symbol == name.symbol) {
                    tagged.binding = Some(*name);
                    tagged.borrow = *borrow;
                    *name = Name {
                        span: name.span,
                        ..tagged.hidden
                    };
                    views.extend(self.tag_view(&tagged));
                    break;
                }
            }
        }
        views
    }

    /// `hidden.__state == Machine.Variant`
    pub(super) fn tag_test(&mut self, tagged: &Tagged) -> Option<ExprId> {
        if !tagged.variant {
            return None;
        }
        let variant = self.ast.variants(tagged.path)[0];
        let left = self.node(variant.span, Expr::Name(tagged.hidden));
        Some(self.state_test(left, tagged.component, variant))
    }

    /// The part of the component, from its value.
    fn tag_place(&mut self, base: ExprId, tagged: &Tagged) -> ExprId {
        let path = self.ast.variants(tagged.path).to_vec();
        self.path_value(Some(base), &path)
    }

    pub(super) fn state_test(&mut self, value: ExprId, machine: Name, variant: Name) -> ExprId {
        let span = variant.span;
        let field = self.known_name("__state", span);
        let left = self.node(span, Expr::Member { base: value, field });
        let base = self.node(span, Expr::Name(machine));
        let right = self.node(
            span,
            Expr::Member {
                base,
                field: variant,
            },
        );
        self.node(
            span,
            Expr::Binary {
                op: Binary::Equal,
                left,
                right,
            },
        )
    }

    /// The name that the program gives to the payload.
    pub(super) fn tag_view(&mut self, tagged: &Tagged) -> Option<Condition> {
        let binding = tagged.binding?;
        let base = self.node(binding.span, Expr::Name(tagged.hidden));
        let value = self.tag_place(base, tagged);
        Some(Condition::View {
            binding,
            borrow: tagged.borrow,
            value,
        })
    }

    /// In the expressions made since `from`, a payload name becomes its place.
    pub(super) fn place_payload(&mut self, from: usize, binding: Name, kind: Expr, payload: bool) {
        for index in from..self.ast.expressions.len() {
            let node = &mut self.ast.expressions[index];
            if matches!(node.kind, Expr::Name(name) if name.symbol == binding.symbol) {
                node.kind = kind;
                if payload {
                    self.machines.places.insert(ExprId::from_index(index));
                }
            }
        }
    }

    /// `if let w = e[Machine.Variant]`: the machine, its variant, the payload.
    pub(super) fn tagged_condition(
        &mut self,
        binding: Name,
        borrow: Option<PassMode>,
        value: ExprId,
    ) -> Option<Condition> {
        let Node { span, kind } = *self.ast.expression(value);
        let Expr::Index { base, index } = kind else {
            return self.field_condition(binding, borrow, value);
        };
        let (machine, variant) = self.named_variant(index)?;
        let tagged = self.tag(machine, variant, Some(binding), borrow);
        // The node takes the place of the index, which stays unused.
        self.ast.expressions[value.index()] = Node {
            span,
            kind: Expr::Access {
                base,
                key: WorldKey::Component(machine),
            },
        };
        let mut parts = vec![Condition::Let {
            binding: tagged.hidden,
            borrow,
            value,
        }];
        parts.extend(self.tag_test(&tagged).map(Condition::Value));
        parts.extend(self.tag_view(&tagged));
        Some(Condition::Chain(self.ast.conditions.store(parts)))
    }

    /// `if let &mut p = e[Component].field`: the component, then the field.
    fn field_condition(
        &mut self,
        binding: Name,
        borrow: Option<PassMode>,
        value: ExprId,
    ) -> Option<Condition> {
        let mut fields = Vec::new();
        let mut access = value;
        while let Expr::Member { base, field } = self.ast.expression(access).kind {
            fields.push(field);
            access = base;
        }
        let Expr::Access { key, .. } = self.ast.expression(access).kind else {
            return None;
        };
        if fields.is_empty() {
            return None;
        }
        fields.reverse();
        let component = match key {
            WorldKey::Component(name) => name,
            WorldKey::Pair { relation, .. } => relation,
        };
        let tagged = self.field_tag(component, &fields, binding, borrow);
        let mut parts = vec![Condition::Let {
            binding: tagged.hidden,
            borrow,
            value: access,
        }];
        parts.extend(self.tag_view(&tagged));
        Some(Condition::Chain(self.ast.conditions.store(parts)))
    }

    /// `Waiting(w)` or `Waiting(&mut w)` as a pattern.
    pub(super) fn payload_pattern(
        &self,
        pattern: Pattern,
    ) -> Option<(Name, Name, Option<PassMode>)> {
        let Pattern::Value(value) = pattern else {
            return None;
        };
        let Expr::Call { callee, args } = self.ast.expression(value).kind else {
            return None;
        };
        let variant = match self.ast.expression(callee).kind {
            Expr::Name(name) => name,
            _ => self.named_variant(callee)?.1,
        };
        let &[arg] = self.ast.args(args) else {
            return None;
        };
        let (arg, borrow) = match self.ast.expression(arg).kind {
            Expr::Unary {
                op: Unary::BorrowMut,
                arg,
            } => (arg, Some(PassMode::Exclusive)),
            _ => (arg, None),
        };
        let Expr::Name(binding) = self.ast.expression(arg).kind else {
            return None;
        };
        (self.source[variant.span.range()].starts_with(|c: char| c.is_uppercase()))
            .then_some((variant, binding, borrow))
    }

    pub(super) fn machine_field(&mut self, value: ExprId, field: Option<Name>) -> ExprId {
        let span = self.ast.expression(value).span;
        let field = field.unwrap_or_else(|| self.known_name("__state", span));
        let place = self.node(span, Expr::Member { base: value, field });
        self.machines.places.insert(place);
        place
    }

    fn machine(&self, symbol: Symbol) -> Option<usize> {
        (self.ast.machines.iter()).position(|machine| machine.name.symbol == symbol)
    }

    /// Complete the machines, once every declaration is known.
    pub(super) fn expand_machines(&mut self) {
        let machines = std::mem::take(&mut self.machines);
        if self.ast.machines.is_empty()
            && machines.uses.is_empty()
            && machines.leases.is_empty()
            && machines.left.is_empty()
        {
            return;
        }
        if !self.check_variants(&machines.uses) && !self.partial {
            return;
        }
        // An empty span: no name of the program stands there.
        let anchor = (self.ast.machines.first().map(|machine| machine.name.span))
            .or(machines.leases.first().map(|lease| lease.component.span))
            .or(machines.left.first().map(|(component, _)| component.span));
        self.ast.template_anchor = anchor.map(|span| Span {
            end: span.start,
            ..span
        });
        self.ast.machine_uses.clone_from(&machines.uses);
        for (_, component, _) in &self.ast.selections {
            if self.machine(component.symbol).is_some() {
                self.diagnostics.push(
                    Diagnostic::new("E209", component.span, "a machine cannot be saved")
                        .help("save what it did in a struct and choose the variant after the load"),
                );
            }
        }
        let mut values = machines.values;
        let tags = self.variant_names(&machines.places, &mut values);
        self.variant_tests(&tags);
        let mut requests = machines.requests;
        let released: Vec<Symbol> = (machines.hooks.iter())
            .filter(|hook| matches!(hook.when, When::Exit))
            .map(|hook| hook.machine.symbol)
            .collect();
        let mut puts: Vec<(Symbol, Name)> = Vec::new();
        self.component_calls(&mut values, &mut puts);
        for (id, machine, variant, fields) in values {
            self.complete_value(id, machine, variant, fields);
        }
        let age = self.symbols.get("age").copied();
        let ages = self.ast.expressions.iter().any(
            |node| matches!(node.kind, Expr::Member { field, .. } if Some(field.symbol) == age),
        );
        let mut releases = Vec::new();
        for index in 0..self.ast.machines.len() {
            let Machine { name, .. } = self.ast.machines[index].clone();
            let hooks: Vec<&Hook> = (machines.hooks.iter())
                .filter(|hook| hook.machine.symbol == name.symbol)
                .collect();
            let asked = requests
                .iter()
                .any(|(machine, _)| machine.symbol == name.symbol);
            let put = puts
                .iter()
                .find(|(machine, _)| *machine == name.symbol)
                .map(|p| p.1);
            if hooks.is_empty() && !asked && put.is_none() && !ages {
                continue;
            }
            if !asked {
                let go = self.fresh(name.span);
                requests.push((name, go));
            }
            let go = requests
                .iter()
                .find(|(m, _)| m.symbol == name.symbol)
                .unwrap()
                .1;
            let release = self.machine_functions(index, go, put, &hooks, ages);
            if released.contains(&name.symbol) {
                releases.push((name, release));
            }
        }
        self.release_entities(&releases);
        self.leases(machines.leases, &machines.lent, &machines.left);
    }

    fn check_variants(&mut self, uses: &[(Name, Name)]) -> bool {
        let mut known = true;
        for &(machine, variant) in uses {
            let fault = match self.machine(machine.symbol) {
                None => Diagnostic::new("E303", machine.span, "this is not a machine")
                    .help("declare it: machine Trip { Home, Waiting(till: entity) }"),
                Some(index)
                    if (self.ast.machines[index].variants.iter())
                        .all(|(name, _)| name.symbol != variant.symbol) =>
                {
                    Diagnostic::new("E308", variant.span, "unknown variant of this machine")
                        .note(self.ast.machines[index].name.span, "declared here")
                }
                _ => continue,
            };
            self.diagnostics.push(fault);
            known = false;
        }
        known
    }

    /// `Machine.Variant` names a variant of the hidden enum. Entries keep the
    /// whole value of a machine. Returns the expressions that name a variant.
    fn variant_names(
        &mut self,
        places: &std::collections::HashSet<ExprId>,
        values: &mut Vec<(ExprId, Name, Name, Option<List<ValueField>>)>,
    ) -> std::collections::HashSet<ExprId> {
        let entries: Vec<Entry> = self.ast.entries.iter_mut().map(|entry| *entry).collect();
        for entry in entries {
            if let (WorldKey::Component(key), Some(value)) = (entry.key, entry.value)
                && self.machine(key.symbol).is_some()
            {
                self.whole_value(key, value, values);
            }
        }
        let mut tags = std::collections::HashSet::new();
        for index in 0..self.ast.expressions.len() {
            let id = ExprId::from_index(index);
            let Some((machine, variant)) = self.named_variant(id) else {
                continue;
            };
            if places.contains(&id) {
                continue;
            }
            let Some(found) = self.machine(machine.symbol) else {
                continue;
            };
            let Machine {
                state, variants, ..
            } = &self.ast.machines[found];
            if variants
                .iter()
                .all(|(name, _)| name.symbol != variant.symbol)
            {
                continue;
            }
            let state = Name {
                span: machine.span,
                ..*state
            };
            let base = self.node(machine.span, Expr::Name(state));
            self.ast.expressions[index].kind = Expr::Member {
                base,
                field: variant,
            };
            tags.insert(id);
        }
        tags
    }

    /// `Home`, `Trip.Home` or nothing where a whole machine is expected.
    fn whole_value(
        &mut self,
        machine: Name,
        value: ExprId,
        values: &mut Vec<(ExprId, Name, Name, Option<List<ValueField>>)>,
    ) {
        let index = self.machine(machine.symbol).unwrap();
        let variant = match self.ast.expression(value).kind {
            Expr::Name(name) => name,
            _ => match self.named_variant(value) {
                Some((name, variant)) if name.symbol == machine.symbol => variant,
                _ => return,
            },
        };
        if (self.ast.machines[index].variants.iter()).any(|(name, _)| name.symbol == variant.symbol)
        {
            values.push((value, machine, variant, None));
        }
    }

    fn complete_value(
        &mut self,
        id: ExprId,
        machine: Name,
        variant: Name,
        fields: Option<List<ValueField>>,
    ) {
        let Some(index) = self.machine(machine.symbol) else {
            return;
        };
        let Machine {
            state, variants, ..
        } = self.ast.machines[index].clone();
        let Some(&(_, payload)) = variants.iter().find(|v| v.0.symbol == variant.symbol) else {
            return;
        };
        let span = self.ast.expression(id).span;
        let base = self.node(span, Expr::Name(state));
        let tag = self.node(
            span,
            Expr::Member {
                base,
                field: variant,
            },
        );
        let mut parts = vec![ValueField {
            name: Some(self.known_name("__state", span)),
            value: tag,
        }];
        if let Some(payload) = payload {
            let value = self.node(
                span,
                Expr::Record {
                    ty: Some(payload),
                    fields: fields.unwrap_or_default(),
                },
            );
            parts.push(ValueField {
                name: Some(variant),
                value,
            });
        } else if fields.is_some_and(|fields| !self.ast.values(fields).is_empty()) {
            self.diagnostics
                .push(Diagnostic::new("E313", span, "this variant has no field"));
        }
        let fields = self.ast.values.store(parts);
        self.ast.expressions[id.index()].kind = Expr::Record {
            ty: Some(machine),
            fields,
        };
    }

    /// `trip == Trip.Home` compares the variant alone.
    fn variant_tests(&mut self, tags: &std::collections::HashSet<ExprId>) {
        let state = self.ast.machine_state;
        for index in 0..self.ast.expressions.len() {
            match self.ast.expressions[index].kind {
                Expr::Binary {
                    op: op @ (Binary::Equal | Binary::NotEqual),
                    left,
                    right,
                } => {
                    let named = |parser: &Self, mut id: ExprId| {
                        while let Expr::Group(inner) = parser.ast.expression(id).kind {
                            id = inner;
                        }
                        tags.contains(&id)
                            || matches!(parser.ast.expression(id).kind, Expr::Member { field, .. }
                                if Some(field.symbol) == state)
                    };
                    let (left, right) = match (named(self, left), named(self, right)) {
                        (true, false) => (left, self.machine_field(right, None)),
                        (false, true) => (self.machine_field(left, None), right),
                        _ => continue,
                    };
                    self.ast.expressions[index].kind = Expr::Binary { op, left, right };
                }
                Expr::Index { index: key, .. } if tags.contains(&key) => {
                    let span = self.ast.expression(key).span;
                    self.diagnostics.push(
                        Diagnostic::new("E306", span, "an entity can be in another variant")
                            .help("write if let w = entity[Machine.Variant] { ... }"),
                    );
                }
                _ => {}
            }
        }
    }

    /// `entity.add(Machine, value)` starts the machine, or changes it.
    fn component_calls(
        &mut self,
        values: &mut Vec<(ExprId, Name, Name, Option<List<ValueField>>)>,
        puts: &mut Vec<(Symbol, Name)>,
    ) {
        for index in 0..self.ast.expressions.len() {
            let id = ExprId::from_index(index);
            let Some((base, method, component, args)) = self.structural(id) else {
                continue;
            };
            if self.machine(component.symbol).is_none() || !self.is(method, "add") {
                continue;
            }
            let span = self.ast.expression(id).span;
            let value = match self.ast.args(args).get(1).copied() {
                Some(value) => {
                    // The names of variants are already those of the enum.
                    if let Some((state, variant)) = self.named_variant(value)
                        && let Some(machine) = self.machine(component.symbol)
                        && self.ast.machines[machine].state.symbol == state.symbol
                    {
                        values.push((value, component, variant, None));
                    } else {
                        self.whole_value(component, value, values);
                    }
                    value
                }
                None => self.node(
                    span,
                    Expr::Record {
                        ty: Some(component),
                        fields: List::default(),
                    },
                ),
            };
            let put = match puts.iter().find(|(name, _)| *name == component.symbol) {
                Some(&(_, put)) => put,
                None => {
                    let put = self.fresh(component.span);
                    puts.push((component.symbol, put));
                    put
                }
            };
            let callee = self.node(span, Expr::Name(put));
            let args = self.ast.args.store([base, value]);
            self.ast.expressions[index].kind = Expr::Call { callee, args };
        }
    }

    fn machine_template(&mut self, section: Section, symbols: &[(&'static str, Symbol)]) -> usize {
        let anchor = self.template_anchor();
        let range = section.range();
        let source = Source::new(engine::file(self.file), "<machine>", engine::SOURCE).unwrap();
        let mut p = Parser::new(&source, Lexer::range(&source, range.start, range.end));
        std::mem::swap(&mut self.ast, &mut p.ast);
        std::mem::swap(&mut self.symbols, &mut p.symbols);
        p.synthetic = Some(anchor);
        p.symbols.extend(symbols.iter().copied());
        let first = p.ast.declarations.len();
        p.declarations();
        assert!(p.diagnostics.is_empty(), "invalid machine template");
        self.ast = p.ast;
        self.symbols = p.symbols;
        // The names of a template never leave it.
        self.symbols.retain(|text, _| {
            !text.starts_with("__") || !symbols.iter().any(|(key, _)| key == text)
        });
        first
    }

    fn template_anchor(&self) -> Span {
        self.ast.template_anchor.expect("a machine or a duration")
    }

    fn templated(&mut self, keys: &[&'static str], span: Span) -> Vec<(&'static str, Symbol)> {
        (keys.iter())
            .map(|&key| (key, self.fresh(span).symbol))
            .collect()
    }

    pub(super) fn template_function(&self, first: usize, symbol: Symbol) -> (Vec<Name>, BlockId) {
        (self.ast.declarations[first..].iter())
            .find_map(|node| match node.kind {
                Decl::Function {
                    name, params, body, ..
                } if name.symbol == symbol => Some((
                    self.ast.fields(params).iter().map(|f| f.name).collect(),
                    body,
                )),
                _ => None,
            })
            .expect("a function of the template")
    }

    fn set_global(&mut self, first: usize, symbol: Symbol, new: ExprId) {
        for node in &mut self.ast.declarations[first..] {
            if let Decl::Global { name, value, .. } = &mut node.kind
                && name.symbol == symbol
            {
                *value = new;
            }
        }
    }

    /// The functions of one machine, its hooks and its timers. Returns the
    /// function that releases an entity.
    fn machine_functions(
        &mut self,
        index: usize,
        go: Name,
        put: Option<Name>,
        hooks: &[&Hook],
        ages: bool,
    ) -> Name {
        let Machine { name, .. } = self.ast.machines[index].clone();
        let span = name.span;
        let mut symbols = self.templated(
            &[
                "__Request",
                "__Pump",
                "__Even",
                "__Odd",
                "__requests",
                "__served",
                "__waiting",
                "__ask",
                "__enter",
                "__exit",
                "__begin",
                "__serve",
                "__release",
                "__Living",
                "__put",
            ],
            span,
        );
        if let Some(put) = put {
            symbols.pop();
            symbols.push(("__put", put.symbol));
        }
        symbols.push(("__go", go.symbol));
        symbols.push(("__Machine", name.symbol));
        let of = |symbols: &[(&'static str, Symbol)], key| {
            symbols.iter().find(|(name, _)| *name == key).unwrap().1
        };
        let first = self.machine_template(Section::Machine, &symbols);
        if ages || hooks.iter().any(|hook| !matches!(hook.when, When::Exit)) {
            self.machine_template(Section::Living, &symbols);
        }
        let mut enter = Vec::new();
        let mut exit = Vec::new();
        for hook in hooks {
            let function = self.hook_function(index, hook);
            match hook.when {
                When::Enter => enter.push((hook, function, false)),
                When::Exit => exit.push((hook, function, false)),
                When::After { delay, schedule } => {
                    let arm = self.timer(hook, function, index, delay, schedule);
                    enter.push((hook, arm, true));
                }
            }
        }
        for (key, calls) in [("__enter", enter), ("__exit", exit)] {
            let (params, body) = self.template_function(first, of(&symbols, key));
            let mut statements = Vec::new();
            for (hook, function, timer) in calls {
                statements.push(self.hook_call(&params, index, hook, function, timer));
            }
            let block = self.bind_block(span, statements);
            self.ast.blocks[body.index()].kind = self.ast.block(block).kind;
        }
        Name {
            symbol: of(&symbols, "__release"),
            span,
        }
    }

    fn payload_type(&self, index: usize, variant: Name) -> Option<Name> {
        (self.ast.machines[index].variants.iter())
            .find(|(name, _)| name.symbol == variant.symbol)
            .and_then(|(_, payload)| *payload)
    }

    fn hook_function(&mut self, index: usize, hook: &Hook) -> Name {
        let span = hook.span;
        let name = self.fresh(hook.variant.span);
        let entity = self.known_name("entity", span);
        let mut params = vec![(hook.id, self.plain_type(entity))];
        if let Some(payload) = hook.payload {
            if let Some(ty) = self.payload_type(index, hook.variant) {
                params.push((
                    payload,
                    TypeRef {
                        mode: PassMode::Shared,
                        ..self.plain_type(ty)
                    },
                ));
            } else {
                self.diagnostics.push(Diagnostic::new(
                    "E313",
                    payload.span,
                    "this variant has no field",
                ));
            }
        }
        let params = self
            .ast
            .fields
            .store(params.into_iter().map(|(name, ty)| Field {
                name,
                ty,
                default: None,
                constant: false,
            }));
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Function {
                name,
                constant: false,
                inline: false,
                operator: None,
                params,
                result: None,
                body: hook.body,
            },
        });
        name
    }

    /// `if now.__state == Machine.Variant { hook(id, &now.Variant); }`
    fn hook_call(
        &mut self,
        params: &[Name],
        index: usize,
        hook: &Hook,
        function: Name,
        timer: bool,
    ) -> Stmt {
        let span = hook.span;
        let state = self.ast.machines[index].state;
        let value = self.node(span, Expr::Name(params[1]));
        let condition = self.state_test(value, state, hook.variant);
        let mut args = vec![self.node(span, Expr::Name(params[0]))];
        if timer {
            let field = self.known_name("__serial", span);
            args.push(self.machine_field(value, Some(field)));
        } else if hook.payload.is_some() && self.payload_type(index, hook.variant).is_some() {
            let arg = self.machine_field(value, Some(hook.variant));
            args.push(self.node(
                span,
                Expr::Unary {
                    op: Unary::Borrow,
                    arg,
                },
            ));
        }
        let call = self.call(span, function, args);
        let body = self.bind_block(span, vec![Stmt::Expr(call)]);
        Stmt::If {
            condition: Condition::Value(condition),
            body,
            alternative: None,
        }
    }

    /// The clock of a ring: `symbols` receives its names.
    fn clock(
        &mut self,
        span: Span,
        symbols: &mut Vec<(&'static str, Symbol)>,
        condition: Option<ExprId>,
    ) {
        let own = self.templated(
            &["__clock", "__advance", "__ticks", "__last", "__runs"],
            span,
        );
        symbols.extend(&own);
        let section = if condition.is_some() {
            Section::Paused
        } else {
            Section::Clock
        };
        let first = self.machine_template(section, symbols);
        if let Some(condition) = condition {
            let (_, body) = self.template_function(first, own[4].1);
            let block = self.bind_block(span, vec![Stmt::Return(Some(condition))]);
            self.ast.blocks[body.index()].kind = self.ast.block(block).kind;
        }
    }

    /// The ring of an `after`. Returns the function that arms it.
    fn timer(
        &mut self,
        hook: &Hook,
        function: Name,
        index: usize,
        delay: ExprId,
        schedule: Schedule,
    ) -> Name {
        let span = hook.span;
        let mut symbols = self.templated(
            &[
                "__Due", "__due", "__first", "__arm", "__forget", "__fire", "__ring", "__DELAY",
            ],
            span,
        );
        symbols.push(("__Machine", hook.machine.symbol));
        let (arm, fire, ring, length) = (symbols[3].1, symbols[5].1, symbols[6].1, symbols[7].1);
        self.clock(span, &mut symbols, schedule.condition);
        let first = self.machine_template(Section::After, &symbols);
        self.set_global(first, length, delay);
        let (params, body) = self.template_function(first, fire);
        let call = self.hook_call(&params, index, hook, function, false);
        let block = self.bind_block(span, vec![call]);
        self.ast.blocks[body.index()].kind = self.ast.block(block).kind;
        for node in &mut self.ast.declarations[first..] {
            if let Decl::System {
                name, schedule: at, ..
            } = &mut node.kind
                && name.symbol == ring
            {
                *at = Schedule {
                    condition: None,
                    ..schedule
                };
            }
        }
        Name { symbol: arm, span }
    }

    /// `despawn` and `remove` first run the exit hooks of the entity.
    fn release_entities(&mut self, releases: &[(Name, Name)]) {
        if releases.is_empty() {
            return;
        }
        let tree_call = self.symbols.get("despawn_tree").copied();
        let mut tree = None;
        for index in 0..self.ast.statements.len() {
            let Node { span, kind } = self.ast.statements[index];
            let mut functions = Vec::new();
            let mut whole = false;
            let target = match kind {
                Stmt::Despawn(target) => {
                    functions.extend(releases.iter().map(|(_, release)| *release));
                    target
                }
                Stmt::Expr(call) => {
                    if let Some((base, method, component, _)) = self.structural(call) {
                        let Some((_, release)) = releases.iter().find(|(machine, _)| {
                            machine.symbol == component.symbol && self.is(method, "remove")
                        }) else {
                            continue;
                        };
                        functions.push(*release);
                        base
                    } else if let Expr::Call { callee, args } = self.ast.expression(call).kind
                        && let Expr::Name(name) = self.ast.expression(callee).kind
                        && Some(name.symbol) == tree_call
                        && let &[root] = self.ast.args(args)
                    {
                        whole = true;
                        root
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };
            if whole {
                if tree.is_none() {
                    tree = Some(self.release_trees(releases));
                }
                functions.extend(tree.iter().flatten());
            }
            let id = self.fresh(span);
            let mut statements = vec![Stmt::Bind {
                mutable: false,
                name: id,
                ty: None,
                value: target,
            }];
            for function in functions {
                let entity = self.node(span, Expr::Name(id));
                statements.push(Stmt::Expr(self.call(span, function, vec![entity])));
            }
            let entity = self.node(span, Expr::Name(id));
            statements.push(match kind {
                Stmt::Despawn(_) => Stmt::Despawn(entity),
                Stmt::Expr(call) => {
                    let kind = match self.ast.expression(call).kind {
                        Expr::Call { callee, args } => match self.ast.expression(callee).kind {
                            Expr::Member { field, .. } => {
                                let callee = self.node(
                                    span,
                                    Expr::Member {
                                        base: entity,
                                        field,
                                    },
                                );
                                Expr::Call { callee, args }
                            }
                            _ => {
                                let args = self.ast.args.store([entity]);
                                Expr::Call { callee, args }
                            }
                        },
                        _ => unreachable!("a call"),
                    };
                    Stmt::Expr(self.node(span, kind))
                }
                _ => unreachable!(),
            });
            let block = self.bind_block(span, statements);
            self.ast.statements[index].kind = Stmt::Block(block);
        }
    }

    fn release_trees(&mut self, releases: &[(Name, Name)]) -> Vec<Name> {
        let relation = self.known_name("ChildOf", self.template_anchor());
        (releases.iter())
            .map(|&(machine, release)| {
                let mut symbols = self.templated(&["__release_tree"], machine.span);
                let tree = symbols[0].1;
                symbols.push(("__release", release.symbol));
                symbols.push(("ChildOf", relation.symbol));
                self.machine_template(Section::Tree, &symbols);
                Name {
                    symbol: tree,
                    span: machine.span,
                }
            })
            .collect()
    }

    /// The components added for a time.
    fn leases(
        &mut self,
        leases: Vec<Lease>,
        lent: &std::collections::HashSet<StmtId>,
        left: &[(Name, Name)],
    ) {
        for (component, _) in left {
            if !leases
                .iter()
                .any(|lease| lease.component.symbol == component.symbol)
            {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E303",
                        component.span,
                        "nothing adds this component for a time",
                    )
                    .help("write `id.add(Slowed, {0.5}) for 2s;`"),
                );
            }
        }
        // The functions of a component follow each other: the last one answers.
        let mut last: HashMap<Symbol, usize> = HashMap::default();
        for (index, lease) in leases.iter().enumerate() {
            last.insert(lease.component.symbol, index);
        }
        let mut readers: HashMap<Symbol, Symbol> = HashMap::default();
        let mut ends: Vec<(Symbol, Vec<(&'static str, Symbol)>)> = Vec::new();
        for (ring, lease) in leases.into_iter().enumerate() {
            let span = lease.component.span;
            let known = ends
                .iter()
                .find(|(name, _)| *name == lease.component.symbol);
            let mut symbols = match known {
                Some((_, symbols)) => symbols.clone(),
                None => {
                    let mut symbols = self.templated(&["__End", "__keep", "__left"], span);
                    readers.insert(lease.component.symbol, symbols.pop().unwrap().1);
                    symbols.push(("__left", readers[&lease.component.symbol]));
                    symbols.push(("__Component", lease.component.symbol));
                    self.machine_template(Section::Component, &symbols);
                    symbols.retain(|(key, _)| *key != "__left");
                    ends.push((lease.component.symbol, symbols.clone()));
                    symbols
                }
            };
            let own = self.templated(
                &[
                    "__RING", "__Lease", "__end", "__leases", "__settle", "__expire",
                ],
                span,
            );
            let number = own[0].1;
            symbols.extend(own);
            symbols.push(("__lend", lease.lend.symbol));
            let name = lease.component.symbol;
            let reader = match left.iter().find(|(component, _)| component.symbol == name) {
                Some((_, function)) if last[&name] == ring => function.symbol,
                _ => self.fresh(span).symbol,
            };
            symbols.push(("__other", readers.insert(name, reader).unwrap()));
            symbols.push(("__left", reader));
            self.clock(span, &mut symbols, lease.condition);
            let first = self.machine_template(Section::Duration, &symbols);
            let value = self.node(span, Expr::Number(Number::Generated(ring as u32)));
            self.set_global(first, number, value);
        }
        if ends.is_empty() {
            return;
        }
        // `add` without a duration and `remove` forget the end.
        for index in 0..self.ast.statements.len() {
            let Node { span, kind } = self.ast.statements[index];
            let Stmt::Expr(call) = kind else { continue };
            if span.file != self.file || lent.contains(&StmtId::from_index(index)) {
                continue;
            }
            let Some((base, method, component, args)) = self.structural(call) else {
                continue;
            };
            let Some((_, symbols)) = ends.iter().find(|(name, _)| *name == component.symbol) else {
                continue;
            };
            let keep = Name {
                symbol: symbols[1].1,
                span,
            };
            let id = self.fresh(span);
            let entity = self.node(span, Expr::Name(id));
            let again = self.method(span, id, method, args);
            let keep = self.call(span, keep, vec![entity]);
            let block = self.bind_block(
                span,
                vec![
                    Stmt::Bind {
                        mutable: false,
                        name: id,
                        ty: None,
                        value: base,
                    },
                    Stmt::Expr(again),
                    Stmt::Expr(keep),
                ],
            );
            self.ast.statements[index].kind = Stmt::Block(block);
        }
    }
}
