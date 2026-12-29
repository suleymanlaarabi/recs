//! `e.has(A)` and `e[A].f ?? default` read a component that can be absent.
//! Each becomes the call of a small function that the compiler writes once per
//! component and field.
use super::*;

pub(super) struct Reader {
    function: Name,
    component: Name,
    /// The fields after the component, or none to test the presence.
    path: Option<Vec<Name>>,
}

impl<T: TokenStream> Parser<'_, T> {
    /// `base.has(Component)`, when `call` is one.
    pub(super) fn presence_parts(&self, call: ExprId) -> Option<(ExprId, Name)> {
        let Expr::Call { callee, args } = self.ast.expression(call).kind else {
            return None;
        };
        let Expr::Member { base, field } = self.ast.expression(callee).kind else {
            return None;
        };
        if &self.source[field.span.range()] != "has" {
            return None;
        }
        match *self.ast.args(args) {
            [arg] => match self.ast.expression(arg).kind {
                Expr::Name(component) => Some((base, component)),
                _ => None,
            },
            _ => None,
        }
    }

    fn reader(&mut self, component: Name, path: Option<Vec<Name>>) -> Name {
        let same = |a: &Option<Vec<Name>>| match (a, &path) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.symbol == b.symbol)
            }
            _ => false,
        };
        if let Some(reader) =
            (self.readers.iter()).find(|r| r.component.symbol == component.symbol && same(&r.path))
        {
            return Name {
                span: component.span,
                ..reader.function
            };
        }
        let function = self.fresh(component.span);
        self.readers.push(Reader {
            function,
            component,
            path,
        });
        function
    }

    /// Give `call` its function when it is `base.has(Component)`.
    pub(super) fn presence_call(&mut self, start: u32, call: ExprId) -> ExprId {
        let Some((base, component)) = self.presence_parts(call) else {
            return call;
        };
        let function = self.reader(component, None);
        (self.ast.optional).push((component.span, component, Vec::new()));
        self.reader_call(start, function, vec![base])
    }

    /// `id.has(A)` as a whole condition tests the presence in place.
    pub(super) fn presence_condition(&mut self, value: ExprId) -> Condition {
        let Node { span, kind } = *self.ast.expression(value);
        if let Expr::Call { callee, args } = kind
            && let Expr::Name(function) = self.ast.expression(callee).kind
            && let Some(component) = (self.readers.iter())
                .find(|r| r.function.symbol == function.symbol && r.path.is_none())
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
                    let function = self.reader(component, Some(path));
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
            let [id, alias, default] = [(); 3].map(|()| self.fresh(span));
            let mut params = vec![(id, entity)];
            let mut found = self.node(span, Expr::Name(alias));
            let absent = if let Some(path) = &reader.path {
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
            let access = self.node(
                span,
                Expr::Access {
                    base,
                    key: WorldKey::Component(reader.component),
                },
            );
            let body = self.bind_block(span, vec![Stmt::Return(Some(found))]);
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
