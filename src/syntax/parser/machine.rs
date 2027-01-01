//! `machine`: a component in one of several variants, each with its own fields.
//! The parser writes it as a struct, the enum of its variants and the
//! functions of `machine.ecs`, which serve the transitions.
use super::*;
use crate::syntax::engine;

const TEMPLATE: &str = engine::MACHINE;

/// The parts of the template, in order.
#[derive(Clone, Copy)]
enum Section {
    Machine,
    Living,
    Tree,
}

impl Section {
    fn range(self) -> std::ops::Range<usize> {
        let base = engine::UI.len() + engine::SURFACE.len();
        let at = |section: usize| match section {
            0 => 0,
            1 => TEMPLATE.find("// Only for an enum").unwrap(),
            2 => TEMPLATE.find("// Ends the children").unwrap(),
            _ => TEMPLATE.len(),
        };
        base + at(self as usize)..base + at(self as usize + 1)
    }
}

#[derive(Clone, Copy)]
enum When {
    Enter,
    Exit,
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

    /// `enum Name { Variant, Variant(field: Type), ... }`
    pub(super) fn enum_declaration(&mut self) -> Parsed<Decl> {
        let (name, variants) = self.enum_parts()?;
        // Without fields it is a plain value, until an entity has it.
        if variants.iter().all(|(_, payload)| payload.is_none()) {
            let variants = self.ast.variants.store(variants.iter().map(|v| v.0));
            return Ok(Decl::Enum { name, variants });
        }
        Ok(self.variant_component(name, variants))
    }

    fn enum_parts(&mut self) -> Parsed<(Name, Vec<(Name, Option<Name>)>)> {
        self.bump();
        let name = self.name()?;
        self.require(Kind::LBrace, "expected { before the variants")?;
        let mut variants = Vec::new();
        while !self.at(Kind::RBrace) {
            let variant = self.member_name()?;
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
            return self.expected("an enum needs a variant");
        }
        Ok((name, variants))
    }

    /// The component that holds one of the variants, and what they are made of.
    fn variant_component(&mut self, name: Name, variants: Vec<(Name, Option<Name>)>) -> Decl {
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
        Decl::Struct {
            name,
            fields: self.ast.fields.store(fields),
        }
    }

    /// `on enter Slowed(id)` waits for the entities of a query without a name.
    pub(super) fn expand_hooks(&mut self) {
        if self.partial {
            return;
        }
        let queries: std::collections::HashSet<_> = (self.ast.declarations.iter())
            .filter_map(|node| match node.kind {
                Decl::Query { name, .. } => Some(name.symbol),
                _ => None,
            })
            .collect();
        let mut made: Vec<(Symbol, Name)> = Vec::new();
        for index in 0..self.ast.declarations.len() {
            let Decl::MembershipEvent {
                query,
                entering,
                old,
            } = self.ast.declarations[index].kind
            else {
                continue;
            };
            if queries.contains(&query.symbol) {
                continue;
            }
            let known = made.iter().find(|(name, _)| *name == query.symbol);
            let name = match known {
                Some(&(_, name)) => name,
                None => {
                    let name = self.fresh(query.span);
                    let terms = self.ast.terms.store([QueryTerm {
                        span: query.span,
                        binding: None,
                        borrow: None,
                        filter: Filter::Required,
                        selector: Selector::Name(query),
                    }]);
                    let end = self.ast.declarations.len() as u32 + 1;
                    let locals = RangeDecls { start: end, end };
                    self.hide(
                        query.span,
                        Decl::Query {
                            name,
                            terms,
                            locals,
                        },
                    );
                    made.push((query.symbol, name));
                    name
                }
            };
            self.ast.declarations[index].kind = Decl::MembershipEvent {
                query: name,
                entering,
                old,
            };
        }
        for node in &mut self.ast.declarations {
            if let Decl::Handler {
                trigger: Trigger::Membership { query, .. },
                ..
            } = &mut node.kind
                && let Some(&(_, name)) = made.iter().find(|(name, _)| *name == query.symbol)
            {
                *query = name;
            }
        }
    }

    /// An `enum` without fields becomes a component when an entity has it. Its
    /// name is then the component for an entity, and the value everywhere else.
    fn enum_components(&mut self) {
        let plain: HashMap<Symbol, usize> = (self.ast.declarations.iter().enumerate())
            .filter_map(|(index, node)| match node.kind {
                Decl::Enum { name, .. } => Some((name.symbol, index)),
                _ => None,
            })
            .collect();
        let mut used = std::collections::BTreeSet::new();
        let mut note = |name: Name| {
            if let Some(&index) = plain.get(&name.symbol) {
                used.insert(index);
            }
        };
        for entry in self.ast.entries.iter_mut() {
            if let WorldKey::Component(name) = entry.key {
                note(name);
            }
        }
        for term in self.ast.terms.iter_mut() {
            match term.selector {
                Selector::Name(name)
                | Selector::Lookup {
                    component: name, ..
                } => note(name),
                _ => {}
            }
        }
        for group in self.ast.groups.iter_mut() {
            note(group.component);
        }
        for (machine, _) in &self.machines.uses {
            note(*machine);
        }
        for (_, component, _) in &self.ast.optional {
            note(*component);
        }
        for (_, component, _) in &self.ast.selections {
            note(*component);
        }
        for index in 0..self.ast.expressions.len() {
            if let Expr::Access {
                key: WorldKey::Component(name),
                ..
            } = self.ast.expressions[index].kind
            {
                note(name);
            } else if let Some((_, _, name, _)) = self.structural(ExprId::from_index(index)) {
                note(name);
            }
        }
        for index in used {
            let Decl::Enum { name, variants } = self.ast.declarations[index].kind else {
                unreachable!("only enums are noted")
            };
            let variants = (self.ast.variants(variants).iter())
                .map(|&variant| (variant, None))
                .collect();
            // The value keeps its place, under the name that the component makes.
            let last = self.ast.declarations.len();
            let component = self.variant_component(name, variants);
            self.ast.declarations.swap(index, last);
            let span = self.ast.declarations[last].span;
            self.ast.declarations.truncate(last);
            self.ast.declarations.push(Node {
                span,
                kind: component,
            });
            let state = self.ast.machines.last().expect("just made").state;
            self.ast.enum_values.push((name.symbol, state.symbol));
        }
    }

    /// The enum that a type names, also when it is a component too.
    pub(super) fn enum_symbol(&self, name: Name) -> Symbol {
        (self.ast.enum_values.iter())
            .find(|(component, _)| *component == name.symbol)
            .map_or(name.symbol, |&(_, value)| value)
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

    /// `transition Match.round -> Playing;` or `transition e[Trip] -> Home;`
    pub(super) fn transition(&mut self) -> Parsed<Stmt> {
        self.bump();
        let start = self.current.start;
        const HELP: &str =
            "write transition Match.round -> Playing or transition entity[Trip] -> Home";
        if !self.at(Kind::Name) {
            return self.expected(HELP);
        }
        let target = self.header_expr(false)?;
        if !self.eat(Kind::Arrow) {
            return self.expected(HELP);
        }
        let value_start = self.current.start;
        let variant = self.name()?;
        match self.ast.expression(target).kind {
            // Only the templates name a state without its resource.
            Expr::Name(state) => Ok(Stmt::Transition { state, variant }),
            Expr::Member { base, field } => match self.ast.expression(base).kind {
                Expr::Name(group) => Ok(Stmt::Transition {
                    state: self.state_field(group, field),
                    variant,
                }),
                _ => self.expected(HELP),
            },
            _ => {
                let (base, machine) = match self.ast.expression(target).kind {
                    Expr::Access {
                        base,
                        key: WorldKey::Component(machine),
                    } => (base, machine),
                    Expr::Index { base, index } => match self.ast.expression(index).kind {
                        Expr::Name(machine) => (base, machine),
                        _ => return self.expected(HELP),
                    },
                    _ => return self.expected(HELP),
                };
                let fields = if self.at(Kind::LBrace) {
                    Some(self.record()?)
                } else {
                    None
                };
                let span = self.span_from(value_start);
                let value = self.machine_value(span, machine, variant, fields);
                let go = self.request(machine);
                let span = self.span_from(start);
                Ok(Stmt::Expr(self.call(span, go, vec![base, value])))
            }
        }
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
        self.enum_components();
        let machines = std::mem::take(&mut self.machines);
        if self.ast.machines.is_empty() && machines.uses.is_empty() {
            return;
        }
        if !self.check_variants(&machines.uses) && !self.partial {
            return;
        }
        // An empty span: no name of the program stands there.
        let anchor = self.ast.machines.first().map(|machine| machine.name.span);
        self.ast.template_anchor = anchor.map(|span| Span {
            end: span.start,
            ..span
        });
        self.ast.machine_uses.clone_from(&machines.uses);
        for (_, component, _) in &self.ast.selections {
            if self.machine(component.symbol).is_some() {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E209",
                        component.span,
                        "an enum of an entity cannot be saved",
                    )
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
    }

    fn check_variants(&mut self, uses: &[(Name, Name)]) -> bool {
        let mut known = true;
        for &(machine, variant) in uses {
            let fault = match self.machine(machine.symbol) {
                None => Diagnostic::new("E303", machine.span, "this is not an enum")
                    .help("declare it: enum Trip { Home, Waiting(till: entity) }"),
                Some(index)
                    if (self.ast.machines[index].variants.iter())
                        .all(|(name, _)| name.symbol != variant.symbol) =>
                {
                    Diagnostic::new("E308", variant.span, "unknown variant of this enum")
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
                _ => return self.plain_value(machine, value),
            },
        };
        if (self.ast.machines[index].variants.iter()).any(|(name, _)| name.symbol == variant.symbol)
        {
            values.push((value, machine, variant, None));
        } else {
            self.plain_value(machine, value);
        }
    }

    /// Any value of an enum without fields can start its component.
    fn plain_value(&mut self, machine: Name, value: ExprId) {
        if self.enum_symbol(machine) == machine.symbol {
            return;
        }
        let Node { span, kind } = *self.ast.expression(value);
        if matches!(kind, Expr::Zero | Expr::Record { .. }) {
            return;
        }
        let value_of = self.known_name("__state", span);
        let inner = ExprId::from_index(self.ast.expressions.len());
        self.ast.expressions.push(Node { span, kind });
        let fields = self.ast.values.store([ValueField {
            name: Some(value_of),
            value: inner,
        }]);
        self.ast.expressions[value.index()].kind = Expr::Record {
            ty: Some(machine),
            fields,
        };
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
                Expr::Index { index: key, .. }
                    if tags.contains(&key) && !self.plain_variant(key) =>
                {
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

    /// A variant of an enum whose name is also a plain value.
    fn plain_variant(&self, id: ExprId) -> bool {
        self.named_variant(id).is_some_and(|(state, _)| {
            (self.ast.enum_values.iter()).any(|(_, value)| *value == state.symbol)
        })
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

    /// The functions of one machine, and its hooks. Returns the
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
                "__Side",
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
        // A type that names an enum without fields is its value: the template
        // needs the component.
        let mut whole = name.symbol;
        if self.enum_symbol(name) != whole {
            whole = self.fresh(span).symbol;
            self.ast.type_aliases.push((whole, name.symbol));
        }
        symbols.push(("__Machine", whole));
        let of = |symbols: &[(&'static str, Symbol)], key| {
            symbols.iter().find(|(name, _)| *name == key).unwrap().1
        };
        let first = self.machine_template(Section::Machine, &symbols);
        let side = Name {
            symbol: of(&symbols, "__Side"),
            span,
        };
        self.hide(
            span,
            Decl::State {
                name: Name {
                    symbol: of(&symbols, "__Pump"),
                    span,
                },
                ty: self.plain_type(side),
                initial: Name {
                    symbol: of(&symbols, "__Even"),
                    span,
                },
            },
        );
        if ages || hooks.iter().any(|hook| !matches!(hook.when, When::Exit)) {
            self.machine_template(Section::Living, &symbols);
        }
        let mut enter = Vec::new();
        let mut exit = Vec::new();
        for hook in hooks {
            let function = self.hook_function(index, hook);
            match hook.when {
                When::Enter => enter.push((hook, function)),
                When::Exit => exit.push((hook, function)),
            }
        }
        for (key, calls) in [("__enter", enter), ("__exit", exit)] {
            let (params, body) = self.template_function(first, of(&symbols, key));
            let mut statements = Vec::new();
            for (hook, function) in calls {
                statements.push(self.hook_call(&params, index, hook, function));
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
    fn hook_call(&mut self, params: &[Name], index: usize, hook: &Hook, function: Name) -> Stmt {
        let span = hook.span;
        let state = self.ast.machines[index].state;
        let value = self.node(span, Expr::Name(params[1]));
        let condition = self.state_test(value, state, hook.variant);
        let mut args = vec![self.node(span, Expr::Name(params[0]))];
        if hook.payload.is_some() && self.payload_type(index, hook.variant).is_some() {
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
}
