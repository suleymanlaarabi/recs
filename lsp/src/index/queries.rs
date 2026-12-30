//! Query terms, search conditions and the types they bind.
use super::*;

impl<'a, 's> Walk<'a, 's> {
    /// Query terms. With a scope, bindings and pair targets become locals.
    pub(super) fn terms(&mut self, terms: List<QueryTerm>, scope: Option<model::Span>) {
        for term in self.ast.terms(terms).to_vec() {
            let selector_ty = match term.selector {
                Selector::Name(name) => {
                    if self.name_text(name) == "entity" {
                        self.note(name, |_| Role::Term);
                        self.push(
                            sp(name.span),
                            Target::Builtin(Builtin::Type),
                            Access::Read,
                            Want::Component,
                        );
                        Type::Entity
                    } else {
                        self.global(name, Want::Component, |_| Role::Term);
                        self.ix.type_name(self.name_text(name))
                    }
                }
                Selector::Pair { relation, target } => {
                    self.global(relation, Want::Relation, |_| Role::PairRelation);
                    match target {
                        QueryTarget::Fixed(target) => {
                            if let Some(&path) = self.query_paths.get(&sp(target.span)) {
                                let mut owner =
                                    self.global(path[0], Want::PairTarget, |_| Role::PairTarget);
                                for &part in &path[1..] {
                                    let Target::Def(id) = owner else { break };
                                    owner = self.child_ref(id, part);
                                }
                            } else if self.names_elements(target) {
                                self.value_name(target, &Ctx::value(Type::Entity));
                            } else {
                                self.global(target, Want::PairTarget, |_| Role::PairTarget);
                            }
                        }
                        QueryTarget::Binding(target) => match scope {
                            Some(scope) => {
                                self.declare_local(target, LocalKind::Binding, scope, Type::Entity);
                            }
                            None => self.push(
                                sp(target.span),
                                Target::Unresolved,
                                Access::Decl,
                                Want::PairTarget,
                            ),
                        },
                        QueryTarget::Any => {}
                        QueryTarget::Value(value) => self.expr(value, Ctx::value(Type::Entity)),
                    }
                    self.ix.type_name(self.name_text(relation))
                }
                Selector::From(value) => {
                    self.expr(value, Ctx::value(Type::Entity));
                    continue;
                }
                Selector::Lookup {
                    component,
                    relation,
                    path,
                } => {
                    for &step in self.ast.variants(path) {
                        self.global(step, Want::Relation, |_| Role::PairRelation);
                    }
                    self.global(component, Want::Component, |_| Role::Term);
                    self.global(relation, Want::Relation, |_| Role::PairRelation);
                    self.ix.type_name(self.name_text(component))
                }
            };
            if let Some(binding) = term.binding {
                self.note(binding, |_| Role::NewName);
                match scope {
                    Some(scope) if term.filter != Filter::Excluded => {
                        self.declare_local(binding, LocalKind::Binding, scope, selector_ty);
                    }
                    _ => self.push(
                        sp(binding.span),
                        Target::Unresolved,
                        Access::Decl,
                        Want::Value,
                    ),
                }
            }
        }
    }

    /// Loop bindings of each named query, in loop order.
    pub(super) fn query_bindings(&mut self) {
        for index in 0..self.ast.declarations().len() {
            let Decl::Query { terms, .. } = self.ast.declaration(DeclId::from_index(index)).kind
            else {
                continue;
            };
            let mut bindings = Vec::new();
            for term in self.ast.terms(terms) {
                if term.filter == Filter::Excluded || matches!(term.selector, Selector::From(_)) {
                    continue;
                }
                let selector_ty = match term.selector {
                    Selector::Name(name)
                    | Selector::Lookup {
                        component: name, ..
                    } => self.ix.type_name(self.name_text(name)),
                    Selector::Pair { relation, .. } => self.ix.type_name(self.name_text(relation)),
                    Selector::From(_) => unreachable!("left out above"),
                };
                if let Some(binding) = term.binding {
                    bindings.push((self.name_text(binding).to_owned(), selector_ty));
                }
                if let Selector::Pair {
                    target: QueryTarget::Binding(target),
                    ..
                } = term.selector
                {
                    bindings.push((self.name_text(target).to_owned(), Type::Entity));
                }
            }
            self.ix.defs[index].bindings = bindings;
        }
    }

    /// The names that a condition binds are visible until `end`.
    pub(super) fn condition(&mut self, condition: Condition, end: u32) {
        let after = |span: recs::source::Span| model::Span::new(span.end, end.max(span.end));
        match condition {
            Condition::Chain(parts) => {
                for part in self.ast.conditions(parts).to_vec() {
                    self.condition(part, end);
                }
            }
            Condition::Value(value) => self.header_expr(value, Type::Bool, true),
            Condition::Group { source, bindings } => {
                self.expr(source, Ctx::value(Type::Entity));
                for item in self.ast.groups(bindings).to_vec() {
                    self.key(WorldKey::Component(item.component));
                    self.note(item.name, |_| Role::NewName);
                    let ty = self.record_def(item.component).map_or(Type::Error, |id| {
                        Type::Record(DeclId::from_index(id as usize))
                    });
                    self.declare_local(item.name, LocalKind::Alias, after(item.name.span), ty);
                }
            }
            Condition::Let { binding, value, .. } => {
                self.expr(value, Ctx::value(Type::Error));
                // `id.has(A)` binds nothing that the program names.
                if self.ast.expression(value).span == binding.span {
                    return;
                }
                self.note(binding, |_| Role::NewName);
                let ty = self.type_of(value);
                self.declare_local(binding, LocalKind::Alias, after(binding.span), ty);
            }
            Condition::View { binding, value, .. } => {
                self.note(binding, |_| Role::NewName);
                let ty = match self.ast.expression(value).kind {
                    Expr::Member { field, .. } => self.payload(field),
                    _ => Type::Error,
                };
                let local = self.declare_local(binding, LocalKind::Alias, after(binding.span), ty);
                self.ix.locals[local as usize].ty = ty;
            }
            Condition::First { names, search } => {
                self.expr(search, Ctx::value(Type::Error));
                let Expr::Search(index) = self.ast.expression(search).kind else {
                    return;
                };
                let known = self.search_names(index);
                for term in self.ast.terms(names).to_vec() {
                    let Selector::Name(name) = term.selector else {
                        continue;
                    };
                    self.note(name, |_| Role::NewName);
                    let ty = (known.iter())
                        .find(|(known, _)| known.symbol == name.symbol)
                        .map_or(Type::Error, |&(_, ty)| ty);
                    self.declare_local(name, LocalKind::Alias, after(name.span), ty);
                }
            }
        }
    }

    /// The names that the rows of a search bind, with their types.
    fn search_names(&self, index: u32) -> Vec<(Name, Type)> {
        let search = self.ast.searches[index as usize];
        let terms = match search.query {
            None => search.terms,
            Some(query) => {
                let Some(terms) = self
                    .ast
                    .declarations()
                    .find_map(|(_, node)| match node.kind {
                        Decl::Query { name, terms, .. } if name.symbol == query.symbol => {
                            Some(terms)
                        }
                        _ => None,
                    })
                else {
                    return Vec::new();
                };
                terms
            }
        };
        let mut names = Vec::new();
        for term in self.ast.terms(terms) {
            let ty = match term.selector {
                Selector::Name(name) if self.name_text(name) == "entity" => Type::Entity,
                Selector::From(_) => continue,
                Selector::Name(name)
                | Selector::Lookup {
                    component: name, ..
                }
                | Selector::Pair { relation: name, .. } => self.ix.type_name(self.name_text(name)),
            };
            names.extend(term.binding.map(|name| (name, ty)));
            if let Selector::Pair {
                target: QueryTarget::Binding(name),
                ..
            } = term.selector
            {
                names.push((name, Type::Entity));
            }
        }
        names
    }

    pub(super) fn search(&mut self, index: u32, span: recs::source::Span) {
        let search = self.ast.searches[index as usize];
        let mark = self.scope.len();
        let scope = sp(span);
        match search.query {
            None => self.terms(search.terms, Some(scope)),
            Some(query) => {
                self.global(query, Want::Query, |_| Role::Query);
                // The names belong to the query: they are not declared again.
                for (name, ty) in self.search_names(index) {
                    let id = self.ix.locals.len() as LocalId;
                    self.ix.locals.push(Local {
                        name: self.name_text(name).to_owned(),
                        span: sp(name.span),
                        kind: LocalKind::Binding,
                        ty,
                        scope,
                        owner: self.def,
                    });
                    self.scope.push(id);
                }
            }
        }
        if let Some(filter) = search.filter {
            self.header_expr(filter, Type::Bool, true);
        }
        if let Some(key) = search.key {
            self.header_expr(key, Type::Error, true);
        }
        self.scope.truncate(mark);
    }

    pub(super) fn query_binding_types(&self, query: DefId) -> Vec<Type> {
        // Bindings are computed after the walk; derive them now from terms.
        let Decl::Query { terms, .. } = self
            .ast
            .declaration(DeclId::from_index(query as usize))
            .kind
        else {
            return Vec::new();
        };
        let mut types = Vec::new();
        for term in self.ast.terms(terms) {
            if term.filter == Filter::Excluded || matches!(term.selector, Selector::From(_)) {
                continue;
            }
            let selector_ty = match term.selector {
                Selector::Name(name)
                | Selector::Lookup {
                    component: name, ..
                } => self.ix.type_name(self.name_text(name)),
                Selector::Pair { relation, .. } => self.ix.type_name(self.name_text(relation)),
                Selector::From(_) => unreachable!("left out above"),
            };
            if term.binding.is_some() {
                types.push(selector_ty);
            }
            if let Selector::Pair {
                target: QueryTarget::Binding(_),
                ..
            } = term.selector
            {
                types.push(Type::Entity);
            }
        }
        types
    }

    pub(super) fn field_types(&self, def: DefId) -> Vec<Type> {
        self.ix
            .def(def)
            .members
            .iter()
            .map(|&m| self.ix.def(m).ty)
            .collect()
    }
}
