//! `place T` names a variable of type `T`: a global, a field of a group or a
//! field of either. The value is a small number. Each type that has places
//! gets one function that reads them and one that writes them, so a place is
//! known by name everywhere its effects matter.
use super::*;

/// `place T`: the hidden struct and its two functions.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PlaceType {
    pub name: Name,
    pub get: Name,
    pub set: Name,
    /// `T`.
    element: Name,
}

#[derive(Default)]
pub(super) struct Places {
    types: Vec<PlaceType>,
    /// Each distinct path and the symbol its values use for their type.
    paths: Vec<(Vec<Name>, Name)>,
}

impl<T: TokenStream> Parser<'_, T> {
    /// `place` before another name.
    pub(super) fn place_word(&mut self) -> bool {
        // In a scene, `position: place` ends an entry and another name follows.
        self.synthetic.is_none()
            && self.next.kind == Kind::Name
            && self.word("place")
            && !self.source[self.current.start as usize..self.next.start as usize].contains('\n')
            && self.ahead(2) != Kind::Colon
    }

    /// Add a declaration that the program did not write.
    pub(super) fn hide(&mut self, span: Span, kind: Decl) {
        let id = DeclId::from_index(self.ast.declarations.len());
        self.ast.hidden.insert(id);
        self.ast.declarations.push(Node { span, kind });
    }

    fn hidden(&mut self, span: Span) -> Name {
        let symbol = Symbol::from_index(self.ast.symbols.len());
        self.ast.symbols.push(span);
        Name { symbol, span }
    }

    fn place_type_of(&mut self, element: Name, span: Span) -> Name {
        let known = (self.places.types.iter()).find(|ty| ty.element.symbol == element.symbol);
        if let Some(ty) = known {
            return Name { span, ..ty.name };
        }
        let ty = PlaceType {
            name: self.hidden(span),
            get: self.hidden(span),
            set: self.hidden(span),
            element,
        };
        self.places.types.push(ty);
        ty.name
    }

    /// The type `place T`, after `place`.
    pub(super) fn place_ref(&mut self, start: u32) -> Parsed<Name> {
        self.bump();
        let element = self.name()?;
        let span = self.span_from(start);
        Ok(self.place_type_of(element, span))
    }

    /// The value `place Design.top.gap` or `place none`, after `place`.
    pub(super) fn place_value(&mut self, start: u32) -> Parsed<Expr> {
        self.bump();
        let mut path = vec![self.name()?];
        while self.eat(Kind::Dot) {
            path.push(self.name()?);
        }
        let mut written: Vec<Span> = path.iter().map(|name| name.span).collect();
        let span = self.span_from(start);
        let none = path.len() == 1 && &self.source[path[0].span.range()] == "none";
        let (ty, index) = if none {
            (None, 0)
        } else {
            let same = |known: &[Name]| {
                known
                    .iter()
                    .map(|n| n.symbol)
                    .eq(path.iter().map(|n| n.symbol))
            };
            let index = match self.places.paths.iter().position(|(known, _)| same(known)) {
                Some(index) => index,
                None => {
                    let ty = self.hidden(span);
                    self.places.paths.push((path, ty));
                    self.places.paths.len() - 1
                }
            };
            let ty = self.places.paths[index].1;
            (Some(Name { span, ..ty }), index as u32 + 1)
        };
        let value = self.node(span, Expr::Number(Number::Generated(index)));
        let mut values = vec![ValueField { name: None, value }];
        if self.partial && !none {
            // An editor follows the path.
            let path = self.places.paths[index as usize - 1].0.clone();
            let spans = std::mem::take(&mut written);
            let path: Vec<_> = (path.iter().zip(spans))
                .map(|(name, span)| Name { span, ..*name })
                .collect();
            let value = self.path_value(None, &path);
            values.push(ValueField { name: None, value });
        }
        let fields = self.ast.values.store(values);
        Ok(Expr::Record { ty, fields })
    }

    /// The declared type of a path, and whether a program can write there.
    fn path_type(&self, path: &[Name]) -> Option<TypeRef> {
        let group = path.get(1).and_then(|field| {
            (self.ast.persist.iter())
                .find(|p| p.group.symbol == path[0].symbol && p.field.symbol == field.symbol)
        });
        let (mut ty, rest) = match (group, self.global_type(path[0])) {
            (Some(field), _) => match self.ast.declaration(field.id).kind {
                Decl::Global { ty, .. } => (ty?, &path[2..]),
                _ => return None,
            },
            (None, ty) => (ty?, &path[1..]),
        };
        for &field in rest {
            if ty.buffer || !self.ast.args(ty.dims).is_empty() {
                return None;
            }
            ty = self.field_type(ty.name, field)?;
        }
        Some(ty)
    }

    fn global_type(&self, global: Name) -> Option<TypeRef> {
        self.ast
            .declarations
            .iter()
            .find_map(|node| match node.kind {
                Decl::Global {
                    mutable: true,
                    name,
                    ty,
                    ..
                } if name.symbol == global.symbol => ty,
                _ => None,
            })
    }

    /// Declare what the places of the program need, once all of them are read.
    pub(super) fn expand_places(&mut self) {
        let places = std::mem::take(&mut self.places);
        let mut paths = Vec::new();
        for (index, (path, alias)) in places.paths.into_iter().enumerate() {
            let ty = self.path_type(&path);
            let Some(ty) = ty.filter(|ty| !ty.buffer && self.ast.args(ty.dims).is_empty()) else {
                self.diagnostics.push(
                    Diagnostic::new("E306", alias.span, "a place names a variable with one value")
                        .help("name a mut global with a written type, a field of a group, or a field of one of them"),
                );
                continue;
            };
            paths.push((index as u32 + 1, path, alias, ty.name));
        }
        self.places.types = places.types;
        for (_, _, alias, element) in &paths {
            let ty = self.place_type_of(*element, alias.span);
            self.ast.place_aliases.push((alias.symbol, ty.symbol));
        }
        let Some(first) = self.places.types.first() else {
            return;
        };
        self.ast.template_anchor.get_or_insert(first.name.span);
        for ty in std::mem::take(&mut self.places.types) {
            let mine: Vec<_> = (paths.iter())
                .filter(|(_, _, _, element)| element.symbol == ty.element.symbol)
                .collect();
            self.place_functions(ty, &mine);
        }
    }

    /// `base.a.b`, or `a.b` without a base.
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

    fn place_functions(&mut self, ty: PlaceType, paths: &[&(u32, Vec<Name>, Name, Name)]) {
        let span = ty.name.span;
        let Some(first) = paths.first() else {
            self.diagnostics.push(
                Diagnostic::new("E306", span, "no place of the program has this type")
                    .help("write place Group.field where a value is needed"),
            );
            return;
        };
        let field = |name, ty| Field {
            name,
            ty,
            default: None,
            constant: false,
        };
        let plain = |name| TypeRef {
            span,
            name,
            mode: PassMode::Value,
            dims: Default::default(),
            buffer: false,
        };
        let number = self.known_name("u32", span);
        let index = self.known_name("index", span);
        let fields = self.ast.fields.store([field(index, plain(number))]);
        let kind = Decl::Struct {
            name: ty.name,
            fields,
        };
        self.hide(span, kind);
        let [place, value] = [self.hidden(span), self.hidden(span)];
        for write in [false, true] {
            let mut statements = Vec::new();
            for (number, path, _, _) in paths {
                let base = self.node(span, Expr::Name(place));
                let left = self.node(span, Expr::Member { base, field: index });
                let right = self.node(span, Expr::Number(Number::Generated(*number)));
                let op = Binary::Equal;
                let test = self.node(span, Expr::Binary { op, left, right });
                let target = self.path_value(None, path);
                let body = if write {
                    let value = self.node(span, Expr::Name(value));
                    let op = Assign::Set;
                    vec![Stmt::Assign { target, op, value }, Stmt::Return(None)]
                } else {
                    vec![Stmt::Return(Some(target))]
                };
                let body = self.bind_block(span, body);
                statements.push(Stmt::If {
                    condition: Condition::Value(test),
                    body,
                    alternative: None,
                });
            }
            // `place none` is number 0: it stops on an index out of bounds.
            let base = self.node(span, Expr::Name(place));
            let left = self.node(span, Expr::Member { base, field: index });
            let right = self.node(span, Expr::Number(Number::Generated(1)));
            let op = Binary::Add;
            let past = self.node(span, Expr::Binary { op, left, right });
            let only = self.path_value(None, &first.1);
            let values = self.ast.args.store([only]);
            let base = self.node(span, Expr::Array(values));
            let stop = self.node(span, Expr::Index { base, index: past });
            statements.push(if write {
                let name = self.fresh(span);
                Stmt::Bind {
                    mutable: false,
                    name,
                    ty: None,
                    value: stop,
                }
            } else {
                Stmt::Return(Some(stop))
            });
            let body = self.bind_block(span, statements);
            let mut params = vec![field(place, plain(ty.name))];
            if write {
                params.push(field(value, plain(ty.element)));
            }
            let kind = Decl::Function {
                name: if write { ty.set } else { ty.get },
                constant: false,
                inline: false,
                operator: None,
                params: self.ast.fields.store(params),
                result: (!write).then(|| plain(ty.element)),
                body,
            };
            self.hide(span, kind);
        }
        self.ast.places.push(ty);
    }
}
