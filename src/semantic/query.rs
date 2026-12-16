use super::*;

impl Checker<'_, '_> {
    pub(super) fn query(&mut self, list: List<QueryTerm>, projection: bool) -> QueryId {
        self.query_with_names(list, projection).0
    }

    pub(super) fn query_with_names(
        &mut self,
        list: List<QueryTerm>,
        projection: bool,
    ) -> (QueryId, Vec<Name>) {
        let terms = self.hir.terms.len() as u32;
        let bindings = self.hir.bindings.len() as u32;
        let mut names: Vec<Name> = Vec::new();
        let mut unique = HashMap::<Symbol, Span>::new();
        let mut filters = HashMap::new();
        let mut source = None;
        let mut fixed_exclusive = HashMap::new();
        let mut multiple_rows = false;
        for term in self.ast.terms(list) {
            let mut target_name = None;
            let (selector, ty, mutable, key) = match term.selector {
                Selector::Name(name) if self.spelling(name) == "entity" => {
                    if let Some(previous) = source.replace(term.span) {
                        self.duplicate(term.span, previous);
                    }
                    if term.binding.is_none()
                        || term.filter != Filter::Required
                        || !names.is_empty()
                    {
                        self.error(
                            "E314",
                            term.span,
                            "the source must be the first binding and cannot be filtered",
                        );
                    }
                    (Match::Source, Type::Entity, false, None)
                }
                Selector::Name(name) => {
                    let mesh = self.hir.engine.as_ref().and_then(|engine| {
                        crate::ir::Engine::PRIMITIVES
                            .iter()
                            .position(|&(prefab, _)| prefab == self.spelling(name))
                            .and_then(|index| engine.meshes[index])
                    });
                    let Some(id) = mesh.or_else(|| {
                        self.expect_decl(name, "a component, tag, or projection", |decl| {
                            matches!(
                                decl,
                                Decl::Struct { .. } | Decl::Tag { .. } | Decl::Projection { .. }
                            )
                        })
                    }) else {
                        continue;
                    };
                    let kind = self.ast.declaration(id).kind;
                    if term.binding.is_some() && matches!(kind, Decl::Tag { .. }) {
                        self.error("E314", term.span, "a tag has no data binding");
                    }
                    (
                        Match::Component(id),
                        Type::Record(id),
                        matches!(kind, Decl::Struct { .. }),
                        Some((id, None)),
                    )
                }
                Selector::Pair { relation, target } => {
                    let Some(id) = self.expect_decl(relation, "a relation", |decl| {
                        matches!(decl, Decl::Relation { .. })
                    }) else {
                        continue;
                    };
                    let Decl::Relation {
                        exclusive, fields, ..
                    } = self.ast.declaration(id).kind
                    else {
                        unreachable!()
                    };
                    let target_id = match target {
                        QueryTarget::Fixed(name) => {
                            let Some(target) = self.expect_decl(name, "a static entity", |decl| {
                                matches!(decl, Decl::Entity { .. })
                            }) else {
                                continue;
                            };
                            Some(target)
                        }
                        QueryTarget::Binding(name) => {
                            if term.filter == Filter::Excluded {
                                self.error(
                                    "E314",
                                    name.span,
                                    "excluded terms cannot bind a target",
                                );
                            } else {
                                target_name = Some(name);
                            }
                            None
                        }
                        QueryTarget::Any => None,
                    };
                    if target_id.is_none() && term.filter != Filter::Excluded && !exclusive {
                        multiple_rows = true;
                        if projection {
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
                            fixed_exclusive.insert(id, (target, term.span))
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
                    (
                        Match::Pair {
                            relation: id,
                            target: target_id,
                        },
                        Type::Record(id),
                        true,
                        Some((id, target_id)),
                    )
                }
            };
            if let Some(key) = key {
                let (included, excluded): &mut (Option<Span>, Option<Span>) =
                    filters.entry(key).or_default();
                if term.filter == Filter::Excluded {
                    *excluded = Some(term.span);
                } else if term.filter != Filter::Optional {
                    *included = Some(term.span);
                }
            }
            let index = self.hir.terms.len() as u32;
            self.hir.terms.push(Term {
                filter: term.filter,
                selector,
                span: term.span,
            });
            if term.filter == Filter::Excluded && term.binding.is_some() {
                self.error("E314", term.span, "excluded terms cannot bind data");
            }
            let source = matches!(selector, Match::Source);
            if projection && matches!(term.borrow, Some(PassMode::Exclusive)) {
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
                .chain(target_name.map(|name| {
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
                if let Some(previous) = unique.insert(name.symbol, name.span) {
                    self.duplicate(name.span, previous);
                }
                names.push(name);
                self.hir.bindings.push(binding);
            }
        }
        // Visit in source order so diagnostics stay deterministic even at the cap.
        let mut reported = std::collections::HashSet::new();
        let end = self.hir.terms.len() as u32;
        for index in terms..end {
            let term = self.hir.terms[index as usize];
            let (key, wildcard) = match term.selector {
                Match::Source => continue,
                Match::Component(id) => ((id, None), false),
                Match::Pair { relation, target } => ((relation, target), target.is_some()),
            };
            let (included, excluded) = filters[&key];
            let excluded = excluded.or_else(|| {
                wildcard
                    .then(|| filters.get(&(key.0, None)).and_then(|pair| pair.1))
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
        let id = QueryId(self.hir.queries.len() as u32);
        self.hir.queries.push(Query {
            terms: terms..end,
            bindings: bindings..self.hir.bindings.len() as u32,
            multiple_rows,
            changed: self.hir.terms[terms as usize..end as usize]
                .iter()
                .any(|term| term.filter == Filter::Changed),
        });
        (id, names)
    }

    pub(super) fn bind_query(
        &mut self,
        query: QueryId,
        names: impl IntoIterator<Item = Name>,
    ) -> std::ops::Range<u32> {
        self.bind_query_modes(query, names.into_iter().map(|name| (name, None)))
    }

    pub(super) fn bind_query_modes(
        &mut self,
        query: QueryId,
        names: impl IntoIterator<Item = (Name, Option<PassMode>)>,
    ) -> std::ops::Range<u32> {
        let descriptors = self.hir.queries[query.index()].bindings.clone();
        let mut locals = Vec::with_capacity(descriptors.len());
        for ((name, borrow), binding) in names.into_iter().zip(descriptors) {
            let info = self.hir.bindings[binding as usize];
            let data = matches!(info.kind, BindingKind::Data);
            let place = if borrow.is_none() {
                info.place
            } else {
                let mutable = matches!(info.place, Place::Addressable { mutable: true, .. } | Place::Optional { mutable: true });
                if self.binding_mutability(borrow, mutable, data, name.span) {
                    info.place
                } else {
                    info.place.read_only()
                }
            };
            locals.push(self.bind(name, info.ty, place, Origin::Query(query, binding)));
        }
        self.local_list(locals)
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
