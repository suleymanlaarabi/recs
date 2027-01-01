//! `e.has(A)` and `e[A].f ?? default` read a component that can be absent.
//! Each becomes the call of a small function that the compiler writes once per
//! component and field.
use super::*;

pub(super) struct Reader {
    function: Name,
    component: Name,
    /// A variant of the component, when it is a machine.
    variant: Option<Name>,
    /// The fields after the component, or none to test the presence.
    path: Option<Vec<Name>>,
    /// `component` is a relation, read towards a target.
    pair: bool,
    /// Any pair of the relation: `has((R, _))`.
    any: bool,
}

impl<T: TokenStream> Parser<'_, T> {
    /// `base.has(Component)`, when `call` is one.
    pub(super) fn presence_parts(&self, call: ExprId) -> Option<(ExprId, Name, Option<Name>)> {
        self.method_parts(call, "has")
    }

    /// `base.has((Relation, target))`.
    fn pair_presence(&self, call: ExprId) -> Option<(ExprId, Name, ExprId)> {
        let Expr::Call { callee, args } = self.ast.expression(call).kind else {
            return None;
        };
        let Expr::Member { base, field } = self.ast.expression(callee).kind else {
            return None;
        };
        if self.synthetic.is_some() || &self.source[field.span.range()] != "has" {
            return None;
        }
        match *self.ast.args(args) {
            [arg] => match self.ast.expression(arg).kind {
                Expr::Pair { relation, target } => Some((base, relation, target)),
                _ => None,
            },
            _ => None,
        }
    }

    fn method_parts(&self, call: ExprId, method: &str) -> Option<(ExprId, Name, Option<Name>)> {
        let Expr::Call { callee, args } = self.ast.expression(call).kind else {
            return None;
        };
        let Expr::Member { base, field } = self.ast.expression(callee).kind else {
            return None;
        };
        // The names of a template all stand on its anchor.
        if self.synthetic.is_some() || &self.source[field.span.range()] != method {
            return None;
        }
        match *self.ast.args(args) {
            [arg] => match self.ast.expression(arg).kind {
                Expr::Name(component) => Some((base, component, None)),
                Expr::Member { base: of, field } => match self.ast.expression(of).kind {
                    Expr::Name(machine) => Some((base, machine, Some(field))),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    fn reader(
        &mut self,
        component: Name,
        variant: Option<Name>,
        path: Option<Vec<Name>>,
        pair: bool,
        any: bool,
    ) -> Name {
        let tag = |variant: Option<Name>| variant.map(|name| name.symbol);
        let same = |a: &Option<Vec<Name>>| match (a, &path) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.symbol == b.symbol)
            }
            _ => false,
        };
        if let Some(reader) = (self.readers.iter()).find(|r| {
            r.component.symbol == component.symbol
                && r.pair == pair
                && r.any == any
                && tag(r.variant) == tag(variant)
                && same(&r.path)
        }) {
            return Name {
                span: component.span,
                ..reader.function
            };
        }
        let function = self.fresh(component.span);
        self.readers.push(Reader {
            function,
            component,
            variant,
            path,
            pair,
            any,
        });
        function
    }

    /// Give `call` its function when it is `base.has(Component)`.
    pub(super) fn presence_call(&mut self, start: u32, call: ExprId) -> ExprId {
        if let Some((base, relation, target)) = self.pair_presence(call) {
            let any = matches!(self.ast.expression(target).kind,
                Expr::Name(name) if &self.source[name.span.range()] == "_");
            let function = self.reader(relation, None, None, true, any);
            let args = if any { vec![base] } else { vec![base, target] };
            return self.reader_call(start, function, args);
        }
        let Some((base, component, variant)) = self.presence_parts(call) else {
            return call;
        };
        if let Some(variant) = variant {
            self.tag(component, variant, None, None);
        }
        let function = self.reader(component, variant, None, false, false);
        (self.ast.optional).push((component.span, component, Vec::new()));
        self.reader_call(start, function, vec![base])
    }

    /// `id.has(A)` as a whole condition tests the presence in place.
    pub(super) fn presence_condition(&mut self, value: ExprId) -> Condition {
        let Node { span, kind } = *self.ast.expression(value);
        if let Expr::Call { callee, args } = kind
            && let Expr::Name(function) = self.ast.expression(callee).kind
            && let Some(component) = (self.readers.iter())
                .find(|r| {
                    r.function.symbol == function.symbol
                        && r.path.is_none()
                        && r.variant.is_none()
                        && !r.pair
                })
                .map(|r| r.component)
        {
            let base = self.ast.args(args)[0];
            let key = WorldKey::Component(Name {
                span: function.span,
                ..component
            });
            return Condition::Let {
                binding: self.fresh(span),
                borrow: None,
                value: self.node(span, Expr::Access { base, key }),
            };
        }
        Condition::Value(value)
    }

    fn reader_call(&mut self, start: u32, function: Name, args: Vec<ExprId>) -> ExprId {
        let callee = self.expression_node(start, Expr::Name(function));
        let args = self.ast.args.store(args);
        self.expression_node(start, Expr::Call { callee, args })
    }

    /// `access ?? default`, after `??`.
    pub(super) fn default_value(
        &mut self,
        start: u32,
        access: ExprId,
        default: ExprId,
    ) -> Parsed<ExprId> {
        let mut path = Vec::new();
        let mut at = access;
        loop {
            match self.ast.expression(at).kind {
                Expr::Member { base, field } => {
                    path.insert(0, field);
                    at = base;
                }
                Expr::Access {
                    base,
                    key: WorldKey::Component(component),
                } => {
                    (self.ast.optional).push((component.span, component, path.clone()));
                    let function = self.reader(component, None, Some(path), false, false);
                    return Ok(self.reader_call(start, function, vec![base, default]));
                }
                Expr::Access {
                    base,
                    key: WorldKey::Pair { relation, target },
                } if !path.is_empty() => {
                    (self.ast.optional).push((relation.span, relation, path.clone()));
                    let function = self.reader(relation, None, Some(path), true, false);
                    return Ok(self.reader_call(start, function, vec![base, target, default]));
                }
                Expr::Index { base, index }
                    if let Expr::Member {
                        base: of,
                        field: variant,
                    } = self.ast.expression(index).kind
                        && let Expr::Name(machine) = self.ast.expression(of).kind =>
                {
                    self.tag(machine, variant, None, None);
                    // The payload has no other use for this index.
                    self.ast.expressions[at.index()].kind = Expr::Zero;
                    let function = self.reader(machine, Some(variant), Some(path), false, false);
                    return Ok(self.reader_call(start, function, vec![base, default]));
                }
                _ => {
                    let span = self.ast.expression(access).span;
                    self.diagnostics.push(
                        Diagnostic::new("E306", span, "?? needs a component that can be absent")
                            .help("write entity[Component].field ?? default"),
                    );
                    return Err(Failed);
                }
            }
        }
    }

    /// `round(x)` is `floor(x + 0.5)` and `ceil(x)` is `-floor(-x)`, unless the
    /// program has a function of this name.
    pub(super) fn expand_rounding(&mut self) {
        for (text, up) in [("round", false), ("ceil", true)] {
            let Some(&symbol) = self.symbols.get(text) else {
                continue;
            };
            let taken = self.ast.declarations.iter().any(
                |node| matches!(node.kind, Decl::Function { name, .. } if name.symbol == symbol),
            );
            for index in 0..self.ast.expressions.len() {
                let Node {
                    span,
                    kind: Expr::Call { callee, args },
                } = self.ast.expressions[index]
                else {
                    continue;
                };
                let named = matches!(self.ast.expression(callee).kind, Expr::Name(name) if name.symbol == symbol);
                let &[value] = self.ast.args(args) else {
                    continue;
                };
                if taken || !named {
                    continue;
                }
                let value = self.node(span, Expr::Group(value));
                self.ast.expressions[index].kind = if up {
                    let below = self.node(
                        span,
                        Expr::Unary {
                            op: Unary::Negate,
                            arg: value,
                        },
                    );
                    let arg = self.call_scene(span, "floor", vec![below]);
                    Expr::Unary {
                        op: Unary::Negate,
                        arg,
                    }
                } else {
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
                    let floor = self.call_scene(span, "floor", vec![sum]);
                    self.ast.expression(floor).kind
                };
            }
        }
    }

    /// `for (Relation, _) from id { return true; } return false;`
    fn any_pair(&mut self, function: Name, relation: Name, entity: TypeRef) {
        let span = relation.span;
        let result = TypeRef {
            name: self.known_name("bool", span),
            ..entity
        };
        let id = self.fresh(span);
        let source = self.node(span, Expr::Name(id));
        let term = |selector| QueryTerm {
            span,
            binding: None,
            borrow: None,
            filter: Filter::Required,
            selector,
        };
        let terms = self.ast.terms.store([
            term(Selector::Pair {
                relation,
                target: QueryTarget::Any,
            }),
            term(Selector::From(source)),
        ]);
        let yes = self.node(span, Expr::Bool(true));
        let no = self.node(span, Expr::Bool(false));
        let found = self.bind_block(span, vec![Stmt::Return(Some(yes))]);
        let each = Stmt::For {
            terms,
            query: None,
            source: None,
            filter: None,
            body: found,
        };
        let body = self.bind_block(span, vec![each, Stmt::Return(Some(no))]);
        let params = self.ast.fields.store([Field {
            name: id,
            ty: entity,
            default: None,
            constant: false,
        }]);
        self.ast.declarations.push(Node {
            span,
            kind: Decl::Function {
                name: function,
                constant: false,
                inline: true,
                operator: None,
                params,
                result: Some(result),
                body,
            },
        });
    }

    /// Declare the functions, once every struct is known.
    pub(super) fn expand_optional(&mut self) {
        for reader in std::mem::take(&mut self.readers) {
            let span = reader.component.span;
            let named = |name| TypeRef {
                span,
                name,
                mode: PassMode::Value,
                dims: List::default(),
                buffer: false,
            };
            let mut result = named(reader.component);
            let mut faulty = false;
            if let (Some(variant), Some(_)) = (reader.variant, &reader.path) {
                match self.field_type(result.name, variant) {
                    Some(ty) => result = ty,
                    None => {
                        // The check of the variants reports an unknown one.
                        self.diagnostics.push(Diagnostic::new(
                            "E308",
                            variant.span,
                            "this variant has no field",
                        ));
                        continue;
                    }
                }
            }
            for &field in reader.path.iter().flatten() {
                match self.field_type(result.name, field) {
                    Some(ty) if !ty.buffer => result = ty,
                    other => {
                        let message = if other.is_some() {
                            "?? copies a plain value, not a buffer"
                        } else {
                            "unknown field of this component"
                        };
                        self.diagnostics
                            .push(Diagnostic::new("E308", field.span, message));
                        faulty = true;
                        break;
                    }
                }
            }
            if faulty {
                continue;
            }
            let entity = named(self.known_name("entity", span));
            if reader.any {
                self.any_pair(reader.function, reader.component, entity);
                continue;
            }
            let [id, alias, default] = [(); 3].map(|()| self.fresh(span));
            let mut params = vec![(id, entity)];
            let key = if reader.pair {
                let to = self.fresh(span);
                params.push((to, entity));
                let target = self.node(span, Expr::Name(to));
                WorldKey::Pair {
                    relation: reader.component,
                    target,
                }
            } else {
                WorldKey::Component(reader.component)
            };
            let mut found = self.node(span, Expr::Name(alias));
            let absent = if let Some(path) = &reader.path {
                if let Some(field) = reader.variant {
                    found = self.node(span, Expr::Member { base: found, field });
                }
                for &field in path {
                    found = self.node(span, Expr::Member { base: found, field });
                }
                found = self.call_scene(span, "copy", vec![found]);
                params.push((default, result));
                let value = self.node(span, Expr::Name(default));
                self.call_scene(span, "copy", vec![value])
            } else {
                result = named(self.known_name("bool", span));
                found = self.node(span, Expr::Bool(true));
                self.node(span, Expr::Bool(false))
            };
            let base = self.node(span, Expr::Name(id));
            let access = self.node(span, Expr::Access { base, key });
            let mut body = self.bind_block(span, vec![Stmt::Return(Some(found))]);
            if let Some(variant) = reader.variant {
                let hidden = self.node(span, Expr::Name(alias));
                let test = self.state_test(hidden, reader.component, variant);
                body = self.bind_block(
                    span,
                    vec![Stmt::If {
                        condition: Condition::Value(test),
                        body,
                        alternative: None,
                    }],
                );
            }
            let read = self.bind_let(alias, false, access, body);
            let body = self.bind_block(span, vec![read, Stmt::Return(Some(absent))]);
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
                    name: reader.function,
                    constant: false,
                    inline: true,
                    operator: None,
                    params,
                    result: Some(result),
                    body,
                },
            });
        }
    }
}
