//! Query terms, and the names a row binds.
use super::*;

/// A component or a relation, with its static target.
type Matched = (DeclId, Option<DeclId>);

/// What a query already names, while its terms are read in order.
#[derive(Default)]
struct QueryNames {
    projection: bool,
    names: Vec<Name>,
    unique: HashMap<Symbol, Span>,
    /// Where each match is required, then excluded.
    filters: HashMap<Matched, (Option<Span>, Option<Span>)>,
    source: Option<Span>,
    fixed_exclusive: HashMap<DeclId, (DeclId, Span)>,
    multiple_rows: bool,
    /// The pair that the lookups through a relation read. The first term
    /// `(Rel, as t)` or `(Rel, _)` names the same pair, whatever the order.
    shared: HashMap<DeclId, u32>,
    named: HashMap<DeclId, u32>,
    /// Names a loop binds: visible bindings and lookups.
    slots: u32,
}

/// What a term selects.
struct Selected {
    selector: Match,
    ty: Type,
    mutable: bool,
    key: Option<Matched>,
    /// The name of the target of a pair.
    target: Option<Name>,
}

impl Checker<'_, '_> {
    pub(super) fn query(&mut self, list: List<QueryTerm>, projection: bool) -> QueryId {
        self.query_with_names(self.ast.terms(list), projection).0
    }

    pub(super) fn query_with_names(
        &mut self,
        list: &[QueryTerm],
        projection: bool,
    ) -> (QueryId, Vec<Name>) {
        let terms = self.hir.terms.len() as u32;
        let bindings = self.hir.bindings.len() as u32;
        let lookups = self.hir.lookups.len() as u32;
        let mut q = QueryNames {
            projection,
            ..QueryNames::default()
        };
        for term in list {
            let term = &self.plain_term(*term);
            let selected = match term.selector {
                Selector::From(_) => {
                    self.error(
                        "E314",
                        term.span,
                        "from belongs in a for loop, or in any or count",
                    );
                    None
                }
                Selector::Lookup {
                    component,
                    relation,
                    path,
                } => {
                    self.lookup_term(&mut q, term, [component, relation], path);
                    None
                }
                Selector::Name(name) if self.spelling(name) == "entity" => {
                    if let Some(previous) = q.source.replace(term.span) {
                        self.duplicate(term.span, previous);
                    }
                    if term.binding.is_none()
                        || term.filter != Filter::Required
                        || !q.names.is_empty()
                    {
                        self.error(
                            "E314",
                            term.span,
                            "the source must be the first binding and cannot be filtered",
                        );
                    }
                    Some(Selected {
                        selector: Match::Source,
                        ty: Type::Entity,
                        mutable: false,
                        key: None,
                        target: None,
                    })
                }
                Selector::Name(name) => self.component_term(term, name),
                Selector::Pair { relation, target } => {
                    self.pair_term(&mut q, term, relation, target)
                }
            };
            if let Some(selected) = selected {
                self.bind_term(&mut q, term, selected);
            }
        }
        let end = self.hir.terms.len() as u32;
        self.contradictions(&q, terms..end);
        let id = QueryId(self.hir.queries.len() as u32);
        self.hir.queries.push(Query {
            terms: terms..end,
            bindings: bindings..self.hir.bindings.len() as u32,
            lookups: lookups..self.hir.lookups.len() as u32,
            multiple_rows: q.multiple_rows,
            seek: None,
            outgoing: false,
            changed: self.hir.terms[terms as usize..end as usize]
                .iter()
                .any(|term| term.filter == Filter::Changed),
        });
        (id, q.names)
    }

    /// `component through (relation, path)`: reads the target of a pair.
    fn lookup_term(
        &mut self,
        q: &mut QueryNames,
        term: &QueryTerm,
        [component, relation]: [Name; 2],
        path: List<Name>,
    ) {
        let Some(name) = term.binding else {
            self.error("E314", term.span, "a lookup term needs a binding name");
            return;
        };
        if q.projection {
            self.error("E314", term.span, "a projection cannot read a pair target");
            return;
        }
        if term.filter != Filter::Required {
            self.error("E314", term.span, "a lookup term cannot be filtered");
        }
        let Some(relation) = self.expect_decl(relation, "a relation", |decl| {
            matches!(decl, Decl::Relation { .. })
        }) else {
            return;
        };
        let Some(component) = self.expect_decl(component, "a component", |decl| {
            matches!(decl, Decl::Struct { .. })
        }) else {
            return;
        };
        let first = self.hir.paths.len() as u32;
        for &step in self.ast.variants(path) {
            let Some(id) = self.expect_decl(step, "a relation", |decl| {
                matches!(decl, Decl::Relation { .. })
            }) else {
                continue;
            };
            if !matches!(
                self.ast.declaration(id).kind,
                Decl::Relation {
                    exclusive: true,
                    ..
                }
            ) {
                self.error(
                    "E314",
                    step.span,
                    "only an exclusive relation can be followed from a pair target",
                );
            }
            self.hir.paths.push(id);
        }
        let path = (first, self.hir.paths.len() as u32);
        let Decl::Relation { exclusive, .. } = self.ast.declaration(relation).kind else {
            unreachable!()
        };
        q.multiple_rows |= !exclusive;
        let included: &mut (Option<Span>, Option<Span>) =
            q.filters.entry((relation, None)).or_default();
        included.0 = Some(term.span);
        let index = match q.shared.get(&relation).or_else(|| q.named.get(&relation)) {
            Some(&index) => index,
            None => {
                self.hir.terms.push(Term {
                    filter: Filter::Required,
                    selector: Match::Pair {
                        relation,
                        target: None,
                        incoming: false,
                    },
                    span: term.span,
                });
                self.hir.terms.len() as u32 - 1
            }
        };
        q.shared.insert(relation, index);
        let mutable = self.binding_mutability(term.borrow, true, true, term.span);
        self.hir.lookups.push(crate::ir::Lookup {
            component,
            binding: self.hir.bindings.len() as u32,
            slot: q.slots,
            mutable,
            path,
            span: name.span,
        });
        self.hir.bindings.push(Binding {
            ty: Type::Entity,
            place: Place::Addressable {
                mutable: false,
                alias: false,
            },
            term: index,
            span: term.span,
            kind: BindingKind::Target,
        });
        if let Some(previous) = q.unique.insert(name.symbol, name.span) {
            self.duplicate(name.span, previous);
        }
        q.names.push(name);
        q.slots += 1;
    }

    fn component_term(&mut self, term: &QueryTerm, name: Name) -> Option<Selected> {
        let mesh = self.hir.engine.as_ref().and_then(|engine| {
            crate::ir::Engine::PRIMITIVES
                .iter()
                .position(|&(prefab, _)| prefab == self.spelling(name))
                .and_then(|index| engine.meshes[index])
        });
        if self.ast.mesh_names.contains(&name.symbol) {
            self.diagnostics.push(
                Diagnostic::new(
                    "E311",
                    term.span,
                    format!("mesh `{}` cannot be queried", self.spelling(name)),
                )
                .help("declare a tag, put it on the entities and query the tag"),
            );
            return None;
        }
        let Some(id) = mesh.or_else(|| {
            self.expect_decl(name, "a component, tag, or projection", |decl| {
                matches!(
                    decl,
                    Decl::Struct { .. } | Decl::Tag { .. } | Decl::Projection { .. }
                )
            })
        }) else {
            return None;
        };
        let kind = self.ast.declaration(id).kind;
        Some(Selected {
            selector: Match::Component(id),
            ty: Type::Record(id),
            mutable: matches!(kind, Decl::Struct { .. }),
            key: Some((id, None)),
            target: None,
        })
    }

    fn pair_term(
        &mut self,
        q: &mut QueryNames,
        term: &QueryTerm,
        relation: Name,
        target: QueryTarget,
    ) -> Option<Selected> {
        let mut target_name = None;

        let Some(id) = self.expect_decl(relation, "a relation", |decl| {
            matches!(decl, Decl::Relation { .. })
        }) else {
            return None;
        };
        let Decl::Relation {
            exclusive,
            fields,
            unique,
            ..
        } = self.ast.declaration(id).kind
        else {
            unreachable!()
        };
        let incoming = matches!(target, QueryTarget::From(_));
        let target_id = match target {
            QueryTarget::From(source) => {
                let refused = if !unique {
                    Some("from needs a unique relation: a target then has one source at most")
                } else if term.filter == Filter::Changed {
                    Some("changed cannot follow a pair from its target")
                } else if q.projection {
                    Some("a projection cannot follow a pair from its target")
                } else if term.filter == Filter::Excluded && source.is_some() {
                    Some("excluded terms cannot bind a source")
                } else {
                    None
                };
                if let Some(message) = refused {
                    self.error("E314", term.span, message);
                }
                target_name = source;
                None
            }
            QueryTarget::Fixed(name) => {
                let Some(target) = self.expect_decl(name, "a static entity", |decl| {
                    matches!(decl, Decl::Entity { .. })
                }) else {
                    return None;
                };
                Some(target)
            }
            QueryTarget::Binding(name) => {
                if term.filter == Filter::Excluded {
                    self.error("E314", name.span, "excluded terms cannot bind a target");
                } else {
                    target_name = Some(name);
                }
                None
            }
            QueryTarget::Any => None,
            QueryTarget::Value(value) => {
                let span = self.ast.expression(value).span;
                self.diagnostics.push(
                                Diagnostic::new("E314", span, "this query needs a static target")
                                    .help("a target computed at run time belongs in a for loop, or in first, any or count"),
                            );
                return None;
            }
        };
        if target_id.is_none() && !incoming && term.filter != Filter::Excluded && !exclusive {
            q.multiple_rows = true;
            if q.projection {
                self.error(
                    "E314",
                    term.span,
                    "projection query may produce multiple rows per entity",
                );
            }
        }
        if exclusive
            && matches!(term.filter, Filter::Required | Filter::Changed)
            && let Some(target) = target_id
            && let Some((previous_target, previous)) =
                q.fixed_exclusive.insert(id, (target, term.span))
            && previous_target != target
        {
            self.diagnostics.push(
                Diagnostic::new(
                    "E314",
                    term.span,
                    "query requires two targets of an exclusive relation",
                )
                .note(previous, "other target required here"),
            );
        }
        if term.binding.is_some() && self.ast.fields(fields).is_empty() {
            self.error("E314", term.span, "this relation has no data binding");
        }
        Some(Selected {
            selector: Match::Pair {
                relation: id,
                target: target_id,
                incoming,
            },
            ty: Type::Record(id),
            mutable: true,
            key: (!incoming).then_some((id, target_id)),
            target: target_name,
        })
    }

    /// Adds a term to the query, with the names that it binds.
    fn bind_term(&mut self, q: &mut QueryNames, term: &QueryTerm, selected: Selected) {
        let Selected {
            selector,
            ty,
            mutable,
            key,
            target,
        } = selected;

        if let Some(key) = key {
            let (included, excluded): &mut (Option<Span>, Option<Span>) =
                q.filters.entry(key).or_default();
            if term.filter == Filter::Excluded {
                *excluded = Some(term.span);
            } else if term.filter != Filter::Optional {
                *included = Some(term.span);
            }
        }
        let pair = match selector {
            Match::Pair {
                relation,
                target: None,
                incoming: false,
            } if matches!(term.filter, Filter::Required | Filter::Changed) => Some(relation),
            _ => None,
        };
        let first = pair.filter(|relation| !q.named.contains_key(relation));
        let index = match first.and_then(|relation| q.shared.get(&relation)) {
            Some(&index) => {
                self.hir.terms[index as usize].filter = term.filter;
                index
            }
            None => {
                self.hir.terms.push(Term {
                    filter: term.filter,
                    selector,
                    span: term.span,
                });
                self.hir.terms.len() as u32 - 1
            }
        };
        if let Some(relation) = first {
            q.named.insert(relation, index);
        }
        if term.filter == Filter::Excluded && term.binding.is_some() {
            self.error("E314", term.span, "excluded terms cannot bind data");
        }
        let source = matches!(selector, Match::Source);
        if q.projection && matches!(term.borrow, Some(PassMode::Exclusive)) {
            self.error(
                "E314",
                term.span,
                "a projection can only borrow data for reading",
            );
        }
        let mutable = self.binding_mutability(
            term.borrow,
            mutable,
            !source && term.binding.is_some(),
            term.span,
        );
        let place = if term.filter == Filter::Optional {
            Place::Optional { mutable }
        } else {
            Place::Addressable {
                mutable,
                alias: !source,
            }
        };
        for (name, binding) in term
            .binding
            .map(|name| {
                (
                    name,
                    Binding {
                        ty,
                        place,
                        term: index,
                        span: name.span,
                        kind: if source {
                            BindingKind::Source
                        } else {
                            BindingKind::Data
                        },
                    },
                )
            })
            .into_iter()
            .chain(target.map(|name| {
                (
                    name,
                    Binding {
                        ty: Type::Entity,
                        place: if term.filter == Filter::Optional {
                            Place::Optional { mutable: false }
                        } else {
                            Place::Addressable {
                                mutable: false,
                                alias: false,
                            }
                        },
                        term: index,
                        span: name.span,
                        kind: BindingKind::Target,
                    },
                )
            }))
        {
            if let Some(previous) = q.unique.insert(name.symbol, name.span) {
                self.duplicate(name.span, previous);
            }
            q.names.push(name);
            q.slots += 1;
            self.hir.bindings.push(binding);
        }
    }

    /// Reports what the query both requires and excludes.
    fn contradictions(&mut self, q: &QueryNames, terms: std::ops::Range<u32>) {
        // Visit in source order so diagnostics stay deterministic even at the cap.
        let mut reported = std::collections::HashSet::new();
        for index in terms {
            let term = self.hir.terms[index as usize];
            let (key, wildcard) = match term.selector {
                Match::Source | Match::Pair { incoming: true, .. } => continue,
                Match::Component(id) => ((id, None), false),
                Match::Pair {
                    relation, target, ..
                } => ((relation, target), target.is_some()),
            };
            let (included, excluded) = q.filters[&key];
            let excluded = excluded.or_else(|| {
                wildcard
                    .then(|| q.filters.get(&(key.0, None)).and_then(|pair| pair.1))
                    .flatten()
            });
            if let (Some(included), Some(excluded)) = (included, excluded)
                && reported.insert(key)
            {
                self.diagnostics.push(
                    Diagnostic::new(
                        "E314",
                        excluded,
                        "query both requires and excludes this match",
                    )
                    .note(included, "required here"),
                );
            }
        }
    }

    pub(super) fn bind_query(
        &mut self,
        query: QueryId,
        names: impl IntoIterator<Item = Name>,
    ) -> (std::ops::Range<u32>, Vec<(ValueId, LocalId)>) {
        self.bind_query_modes(query, names.into_iter().map(|name| (name, None)))
    }

    /// Bind the names of a row. A hidden target local backs each lookup, and
    /// the lookup alias is returned with its access for a presence check.
    pub(super) fn bind_query_modes(
        &mut self,
        query: QueryId,
        names: impl IntoIterator<Item = (Name, Option<PassMode>)>,
    ) -> (std::ops::Range<u32>, Vec<(ValueId, LocalId)>) {
        let descriptors = self.hir.queries[query.index()].bindings.clone();
        let lookups: Vec<crate::ir::Lookup> = self.hir.queries[query.index()]
            .lookups
            .clone()
            .map(|index| self.hir.lookups[index as usize])
            .collect();
        let mut names = names.into_iter();
        let mut locals = Vec::with_capacity(descriptors.len());
        let mut pending = Vec::new();
        for binding in descriptors {
            if let Some(lookup) = lookups.iter().find(|lookup| lookup.binding == binding) {
                let Some((name, borrow)) = names.next() else {
                    break;
                };
                let target = LocalId(self.hir.locals.len() as u32);
                self.hir.locals.push(Local {
                    previous: None,
                    ty: Type::Entity,
                    place: Place::Addressable {
                        mutable: false,
                        alias: false,
                    },
                    span: lookup.span,
                    origin: Origin::Query(query, binding),
                });
                self.install_hidden(name.symbol, target);
                locals.push(target);
                pending.push((*lookup, target, name, borrow));
                continue;
            }
            let Some((name, borrow)) = names.next() else {
                break;
            };
            let info = self.hir.bindings[binding as usize];
            let data = matches!(info.kind, BindingKind::Data);
            let place = if borrow.is_none() {
                info.place
            } else {
                let mutable = matches!(
                    info.place,
                    Place::Addressable { mutable: true, .. } | Place::Optional { mutable: true }
                );
                if self.binding_mutability(borrow, mutable, data, name.span) {
                    info.place
                } else {
                    info.place.read_only()
                }
            };
            locals.push(self.bind(name, info.ty, place, Origin::Query(query, binding)));
        }
        // Aliases follow the row locals, in the order the checks bind them.
        let mut checks = Vec::with_capacity(pending.len());
        for (lookup, target, name, borrow) in pending {
            let span = lookup.span;
            let mut base = self.value(
                span,
                Type::Entity,
                Place::Addressable {
                    mutable: false,
                    alias: false,
                },
                Operation::Local(target),
            );
            for step in lookup.path.0..lookup.path.1 {
                let relation = self.hir.paths[step as usize];
                base = self.value(
                    span,
                    Type::Entity,
                    Place::Owned,
                    Operation::Follow(base, relation),
                );
            }
            let ty = Type::Record(lookup.component);
            let access = self.value(
                span,
                ty,
                Place::Optional { mutable: true },
                Operation::Access(base, Key::Component(lookup.component)),
            );
            let mutable = self.binding_mutability(borrow, lookup.mutable, true, name.span);
            let alias = self.bind(
                name,
                ty,
                Place::Addressable {
                    mutable,
                    alias: true,
                },
                Origin::Presence(access),
            );
            checks.push((access, alias));
        }
        (self.local_list(locals), checks)
    }

    pub(super) fn binding_mutability(
        &mut self,
        borrow: Option<PassMode>,
        mutable: bool,
        data: bool,
        span: Span,
    ) -> bool {
        if borrow.is_some() && !data {
            self.error("E306", span, "an explicit borrow needs a data binding");
        }
        match borrow {
            Some(PassMode::Shared) => false,
            Some(PassMode::Exclusive) => {
                if data && !mutable {
                    self.error("E306", span, "an exclusive borrow needs writable data");
                }
                mutable
            }
            _ => mutable,
        }
    }

    pub(super) fn local_list(
        &mut self,
        locals: impl IntoIterator<Item = LocalId>,
    ) -> std::ops::Range<u32> {
        let start = self.hir.local_lists.len() as u32;
        self.hir.local_lists.extend(locals);
        start..self.hir.local_lists.len() as u32
    }
}
