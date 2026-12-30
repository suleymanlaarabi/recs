//! `list.sort_by(cost)`, `list.push_min(item, cost)` and `list.pop_min(cost)`
//! copy a body of `order.ecs` where they are called: the element and its key
//! keep their own types, and nothing is called through a pointer.
use super::super::engine;
use super::*;

const NAMES: [&str; 21] = [
    "__push", "__pop", "__sort", "__buf", "__item", "__before", "__at", "__up", "__last", "__down",
    "__count", "__next", "__order", "__merged", "__run", "__from", "__middle", "__end", "__left",
    "__right", "__source",
];

impl<T: TokenStream> Parser<'_, T> {
    /// The statement of `call`, when it is one of the three.
    pub(super) fn ordering(&mut self, call: ExprId) -> Parsed<Option<Stmt>> {
        // An editor reads the call as it is written.
        if self.partial {
            return Ok(None);
        }
        let Expr::Call { callee, args } = self.ast.expression(call).kind else {
            return Ok(None);
        };
        let Expr::Member { base, field } = self.ast.expression(callee).kind else {
            return Ok(None);
        };
        let body = ["push_min", "pop_min", "sort_by"]
            .iter()
            .position(|method| {
                self.synthetic.is_none() && self.source[field.span.range()] == **method
            });
        let Some(body) = body else {
            return Ok(None);
        };
        let args = self.ast.args(args).to_vec();
        let (item, key) = match (body, &args[..]) {
            (0, &[item]) => (Some(item), None),
            (0, &[item, key]) => (Some(item), Some(key)),
            (1 | 2, []) => (None, None),
            (1 | 2, &[key]) => (None, Some(key)),
            _ => return self.order_error(field.span, "wrong number of arguments"),
        };
        let Some(list) = self.name_path(base) else {
            return self.order_error(field.span, "name the buffer first: this one is computed");
        };
        // `-cost` puts the largest first.
        let (key, descending) = match key.map(|key| (key, self.ast.expression(key).kind)) {
            None => (Vec::new(), false),
            Some((
                _,
                Expr::Unary {
                    op: Unary::Negate,
                    arg: key,
                },
            )) => (self.key_path(key, field)?, true),
            Some((key, _)) => (self.key_path(key, field)?, false),
        };
        let span = Span {
            end: field.span.start,
            ..field.span
        };
        let symbols: Vec<_> = (NAMES.iter())
            .map(|&name| (name, self.fresh(span).symbol))
            .collect();
        // Where the names of the template are shown, without another import.
        self.ast.template_anchor.get_or_insert(span);
        let (block, first) = self.order_template(body, &symbols, span);
        let symbol = |name: &str| symbols.iter().find(|(key, _)| *key == name).unwrap().1;
        let [buffer, before] = ["__buf", "__before"].map(symbol);
        for index in first..self.ast.expressions.len() {
            match self.ast.expressions[index].kind {
                Expr::Name(name) if name.symbol == buffer => {
                    let path = self.path_value(None, &list);
                    self.ast.expressions[index].kind = self.ast.expression(path).kind;
                }
                Expr::Call { callee, args } if matches!(self.ast.expression(callee).kind, Expr::Name(name) if name.symbol == before) =>
                {
                    let &[left, right] = self.ast.args(args) else {
                        unreachable!("the template compares two elements")
                    };
                    let [left, right] = [left, right].map(|side| self.path_value(Some(side), &key));
                    let op = if descending {
                        Binary::Greater
                    } else {
                        Binary::Less
                    };
                    self.ast.expressions[index].kind = Expr::Binary { op, left, right };
                }
                _ => {}
            }
        }
        let mut statements = Vec::new();
        if let Some(value) = item {
            let list = self.path_value(None, &list);
            let push = self.known_name("push", field.span);
            let callee = self.node(
                field.span,
                Expr::Member {
                    base: list,
                    field: push,
                },
            );
            let args = self.ast.args.store([value]);
            statements.push(Stmt::Expr(
                self.node(field.span, Expr::Call { callee, args }),
            ));
        }
        statements.push(Stmt::Block(block));
        Ok(Some(Stmt::Block(self.bind_block(span, statements))))
    }

    fn order_error<R>(&mut self, span: Span, message: &'static str) -> Parsed<R> {
        self.diagnostics.push(
            Diagnostic::new("E205", span, message).help(
                "write list.sort_by(field), list.push_min(item, field) or list.pop_min(field)",
            ),
        );
        Err(Failed)
    }

    fn key_path(&mut self, key: ExprId, method: Name) -> Parsed<Vec<Name>> {
        match self.name_path(key) {
            Some(path) => Ok(path),
            None => self.order_error(method.span, "the key is a field of the elements"),
        }
    }

    /// The names of `a.b.c`.
    fn name_path(&self, mut value: ExprId) -> Option<Vec<Name>> {
        let mut path = Vec::new();
        loop {
            match self.ast.expression(value).kind {
                Expr::Member { base, field } => {
                    path.push(field);
                    value = base;
                }
                Expr::Name(name) => {
                    path.push(name);
                    path.reverse();
                    return Some(path);
                }
                _ => return None,
            }
        }
    }

    pub(super) fn path_value(&mut self, base: Option<ExprId>, path: &[Name]) -> ExprId {
        let (mut value, rest) = match base {
            Some(base) => (base, path),
            None => (self.node(path[0].span, Expr::Name(path[0])), &path[1..]),
        };
        for &field in rest {
            value = self.node(field.span, Expr::Member { base: value, field });
        }
        value
    }

    fn order_template(
        &mut self,
        body: usize,
        symbols: &[(&'static str, Symbol)],
        span: Span,
    ) -> (BlockId, usize) {
        let base = engine::UI.len() + engine::SURFACE.len() + engine::MACHINE.len();
        let source = Source::new(engine::file(self.file), "<order>", engine::SOURCE).unwrap();
        let mut p = Parser::new(
            &source,
            Lexer::range(&source, base, base + engine::ORDER.len()),
        );
        std::mem::swap(&mut self.ast, &mut p.ast);
        std::mem::swap(&mut self.symbols, &mut p.symbols);
        p.synthetic = Some(span);
        p.symbols.extend(symbols.iter().copied());
        let declarations = p.ast.declarations.len();
        let first = p.ast.expressions.len();
        p.declarations();
        assert!(p.diagnostics.is_empty(), "invalid ordering template");
        self.ast = p.ast;
        self.symbols = p.symbols;
        self.symbols
            .retain(|text, _| !text.starts_with("__") || !NAMES.contains(text));
        let Decl::Function { body, .. } = self.ast.declarations[declarations + body].kind else {
            unreachable!("the template holds functions")
        };
        // Only the body is used.
        self.ast.declarations.truncate(declarations);
        (body, first)
    }
}
