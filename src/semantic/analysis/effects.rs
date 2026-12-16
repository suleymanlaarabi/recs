use super::*;

impl Pass<'_> {
    pub(super) fn propagate(&mut self) {
        let count = self.summaries.len();
        let mut callers = Vec::new();
        for (caller, summary) in self.summaries.iter().enumerate() {
            for &(call, conditional) in &summary.calls {
                let Operation::Call(callee, _) = self.hir.values[call.index()].operation else {
                    unreachable!();
                };
                callers.push((callee.index(), (caller, call, conditional)));
            }
        }
        #[cfg(feature = "frontend-profile")]
        {
            self.work.call_edges = callers.len();
        }
        if callers.is_empty() {
            for summary in &mut self.summaries {
                summary.effects.extend_from_slice(&summary.direct);
            }
            return;
        }
        let graph = Edges::from_pairs(
            count,
            callers
                .iter()
                .enumerate()
                .map(|(index, &(callee, _))| (callee, index)),
        );

        // Visit callees before callers and circulate only new effects inside a
        // recursive component. The phase 2 call groups include unreachable
        // call sites, which can only merge extra nodes into a component.
        let hir = self.hir;
        let groups = hir.call_groups.as_slice();
        let group = |body: usize| groups.get(body).map_or(body, |&id| id as usize);
        let dependencies = Edges::from_pairs(
            count,
            callers.iter().filter_map(|&(callee, (caller, _, _))| {
                let (from, to) = (group(caller), group(callee));
                (from != to).then_some((from, to))
            }),
        );
        let members = Edges::from_pairs(count, (0..count).map(|body| (group(body), body)));
        let order = crate::semantic::graph::postorder(count, |body| dependencies.at(body));
        let mut seen = HashSet::new();
        for (body, summary) in self.summaries.iter_mut().enumerate() {
            for &id in &summary.direct {
                let effect = self.out.effects[id.index()];
                if seen.insert(summary_key(&self.out.accesses, body, effect)) {
                    summary.effects.push(id);
                }
            }
        }

        let mut pending = Vec::new();
        for component in order {
            pending.clear();
            for &body in members.at(component) {
                if !graph.at(body).is_empty() {
                    pending.extend(
                        self.summaries[body]
                            .effects
                            .iter()
                            .map(|&effect| (body, effect)),
                    );
                }
            }
            let mut cursor = 0;
            while let Some(&(callee, id)) = pending.get(cursor) {
                cursor += 1;
                let effect = self.out.effects[id.index()];
                for &edge in graph.at(callee) {
                    let (_, (caller, call, conditional)) = callers[edge];
                    let Some(kind) = self.instantiate_effect(effect.kind, call, callee) else {
                        continue;
                    };
                    let effect = Effect {
                        kind,
                        conditional: conditional || effect.conditional,
                        ..effect
                    };
                    if seen.insert(summary_key(&self.out.accesses, caller, effect)) {
                        let id =
                            self.effect(kind, effect.site, Some((call, id)), effect.conditional);
                        self.summaries[caller].effects.push(id);
                        #[cfg(feature = "frontend-profile")]
                        {
                            self.work.summary_updates += 1;
                        }
                        if group(caller) == component && !graph.at(caller).is_empty() {
                            pending.push((caller, id));
                        }
                    }
                }
            }
        }
    }

    fn instantiate_effect(
        &mut self,
        kind: EffectKind,
        call: ValueId,
        callee: usize,
    ) -> Option<EffectKind> {
        Some(match kind {
            EffectKind::Access(access, mode) => {
                let access = self.instantiate(access, call, callee)?;
                if matches!(self.out.accesses[access.index()].root, AccessRoot::Local(_)) {
                    return None;
                }
                EffectKind::Access(access, mode)
            }
            EffectKind::Acquire(access, mode, alias) => {
                EffectKind::Acquire(self.instantiate(access, call, callee)?, mode, alias)
            }
            EffectKind::Structure(Structural::Add(access)) => {
                EffectKind::Structure(Structural::Add(self.instantiate(access, call, callee)?))
            }
            EffectKind::Structure(Structural::Remove(access)) => {
                EffectKind::Structure(Structural::Remove(self.instantiate(access, call, callee)?))
            }
            EffectKind::Structure(Structural::Despawn(source)) => EffectKind::Structure(
                Structural::Despawn(self.instantiate_identity(source, call, callee)),
            ),
            kind => kind,
        })
    }

    pub(super) fn instantiate(
        &mut self,
        access: AccessId,
        call: ValueId,
        callee: usize,
    ) -> Option<AccessId> {
        let AccessRoot::Parameter(parameter) = self.out.accesses[access.index()].root else {
            let path = &self.out.accesses[access.index()];
            if let AccessRoot::Data {
                data,
                source,
                target,
                query,
            } = path.root
            {
                let root = AccessRoot::Data {
                    data,
                    source: self.instantiate_identity(source, call, callee),
                    target: target.map(|target| self.instantiate_identity(target, call, callee)),
                    query,
                };
                if root != path.root {
                    return Some(self.intern(AccessPath {
                        root,
                        fields: path.fields.clone(),
                    }));
                }
            }
            return Some(access);
        };
        let argument = self.call_argument(call, callee, parameter)?;
        let Operation::Unary(Unary::Borrow | Unary::BorrowMut, argument) =
            self.hir.values[argument.index()].operation
        else {
            unreachable!()
        };
        let base = self.path(argument)?;
        let callee_fields = &self.out.accesses[access.index()].fields;
        if callee_fields.is_empty() {
            return Some(base);
        }
        let base = &self.out.accesses[base.index()];
        let mut fields = Vec::with_capacity(base.fields.len() + callee_fields.len());
        fields.extend_from_slice(&base.fields);
        fields.extend_from_slice(callee_fields);
        Some(self.intern(AccessPath {
            root: base.root,
            fields: fields.into(),
        }))
    }

    fn call_argument(&self, call: ValueId, callee: usize, parameter: LocalId) -> Option<ValueId> {
        let params = &self.hir.declarations[callee].parameters;
        if !params.contains(&parameter.0) {
            return None;
        }
        let Operation::Call(_, ref args) = self.hir.values[call.index()].operation else {
            unreachable!();
        };
        Some(self.hir.operands[(args.start + parameter.0 - params.start) as usize])
    }

    fn instantiate_identity(
        &self,
        identity: EntityIdentity,
        call: ValueId,
        callee: usize,
    ) -> EntityIdentity {
        if let EntityIdentity::Local(local) = identity
            && matches!(
                self.hir.locals[local.index()].origin,
                Origin::Parameter(PassMode::Value)
            )
            && let Some(argument) = self.call_argument(call, callee, local)
        {
            return match self.identity(argument) {
                EntityIdentity::Value(_) => EntityIdentity::Unknown,
                identity => identity,
            };
        }
        lift_identity(identity)
    }

    /// Collect effects of work reached through a publication. A selected hook
    /// or event consumer may still be ineligible at runtime.
    pub(super) fn publication_effects(&self, owner: usize, out: &mut Vec<EffectId>) {
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        let mut enqueue = |effect: EffectKind, queue: &mut Vec<DeclId>| match effect {
            EffectKind::Transition(state, destination) => {
                let routes = &self.out.hook_routes;
                let start = routes.partition_point(|route| route.state.index() < state.index());
                for route in routes[start..]
                    .iter()
                    .take_while(|route| route.state == state)
                {
                    if ((!route.entering && route.variant != destination)
                        || (route.entering && route.variant == destination))
                        && seen.insert(route.hook)
                    {
                        queue.push(route.hook);
                    }
                }
            }
            EffectKind::Emit(event) => {
                let routes = &self.out.event_routes;
                let start = routes.partition_point(|(id, _)| id.index() < event.index());
                for &(_, consumer) in routes[start..].iter().take_while(|(id, _)| *id == event) {
                    if seen.insert(consumer) {
                        queue.push(consumer);
                    }
                }
            }
            _ => {}
        };
        for &effect in &self.summaries[owner].effects {
            enqueue(self.out.effects[effect.index()].kind, &mut pending);
        }
        let mut cursor = 0;
        while let Some(&work) = pending.get(cursor) {
            cursor += 1;
            for &effect in &self.summaries[work.index()].effects {
                out.push(effect);
                enqueue(self.out.effects[effect.index()].kind, &mut pending);
            }
        }
    }

    pub(super) fn finish(&mut self) {
        let count = self.hir.declarations.len();
        let event_types: HashSet<_> = self
            .out
            .event_routes
            .iter()
            .map(|&(event, _)| event)
            .collect();
        let resource = |access: AccessId| self.out.accesses[access.index()].root.resource();
        let mut observed = vec![false; count];
        for dependency in &self.out.dependencies {
            if let EffectKind::Access(access, _) = self.out.effects[dependency.effect.index()].kind
                && let Some(data) = resource(access)
            {
                observed[data.index()] = true;
            }
        }
        for subscription in &self.out.subscriptions {
            if let Some(data) = resource(subscription.access) {
                observed[data.index()] = true;
            }
        }
        for effect in &self.out.effects {
            if let EffectKind::ChangedQuery(query) = effect.kind {
                for term in self
                    .terms(query)
                    .iter()
                    .filter(|term| term.filter == Filter::Changed)
                {
                    if let Some(id) = match term.selector {
                        Match::Component(id) | Match::Pair { relation: id, .. } => Some(id),
                        Match::Source => None,
                    } {
                        observed[id.index()] = true;
                    }
                }
            }
        }
        self.out.observed_data.extend(
            observed
                .iter()
                .enumerate()
                .filter_map(|(id, &tracked)| tracked.then_some(DeclId::from_index(id))),
        );
        for (owner, summary) in self.summaries.iter().enumerate() {
            let direct = self.out.effect_lists.len() as u32;
            self.out.effect_lists.extend(&summary.direct);
            let start = self.out.effect_lists.len() as u32;
            let effects = if summary.effects == summary.direct {
                direct..start
            } else {
                self.out.effect_lists.extend(&summary.effects);
                start..self.out.effect_lists.len() as u32
            };
            let mut body = BodyAnalysis {
                direct: direct..start,
                effects,
                publication_empty: true,
                ..BodyAnalysis::default()
            };
            let decl = (owner < count).then(|| &self.hir.declarations[owner]);
            if let Some(decl) = decl
                && decl.root.is_some()
                && !matches!(
                    self.hir.declaration_info[owner].kind,
                    DeclarationKind::Function
                )
            {
                body.boundary = Some(match decl.trigger {
                    Some(Trigger::Event(event, _)) => Boundary::EventBatch(event),
                    Some(Trigger::State { .. }) => Boundary::Hook,
                    None => decl.query.map_or(Boundary::Invocation, Boundary::Rows),
                });
            }
            let consumer = DeclId::from_index(owner);
            if body.boundary.is_some() {
                let guards =
                    summary.direct[..summary.guard_direct]
                        .iter()
                        .copied()
                        .chain(summary.calls[..summary.guard_calls].iter().flat_map(
                            |&(call, _)| {
                                let Operation::Call(callee, _) =
                                    self.hir.values[call.index()].operation
                                else {
                                    unreachable!()
                                };
                                self.summaries[callee.index()].effects.iter().copied()
                            },
                        ));
                for guard in guards {
                    if let EffectKind::State(state) = self.out.effects[guard.index()].kind {
                        self.out.state_consumers.push((state, consumer));
                    }
                }
            }
            let mut bad_time = None;
            for &id in &summary.effects {
                let effect = self.out.effects[id.index()];
                if body.publication_empty
                    && effect.kind.may_publish(
                        &self.out.accesses,
                        |data| observed[data.index()],
                        |event| event_types.contains(&event),
                    )
                {
                    body.publication_empty = false;
                }
                match effect.kind {
                    EffectKind::Time { elapsed: true } => {
                        body.requires_time = true;
                        bad_time.get_or_insert(id);
                    }
                    EffectKind::ChangedQuery(query) => {
                        body.requires_consumer = true;
                        if body.boundary.is_some() {
                            self.out.changed_consumers.push((consumer, query));
                        }
                    }
                    EffectKind::Transition(..) => body.transition_limit = true,
                    _ => {}
                }
            }
            if let Some(effect) = bad_time
                && body.boundary.is_some()
                && self.out.cadence_owner[owner].is_none()
            {
                let origin = self.out.effects[effect.index()];
                self.diagnostics.push(
                    self.witness(
                        Diagnostic::new(
                            "E321",
                            origin.span,
                            "time.elapsed requires a periodic context",
                        )
                        .note(
                            self.span(Site::Declaration(consumer)),
                            "this consumer has no cadence",
                        ),
                        effect,
                    ),
                );
            }
            if owner < count {
                self.out.bodies.push(body);
            } else {
                self.out.projection_bodies.push(body);
            }
        }
        self.out
            .changed_consumers
            .sort_unstable_by_key(|&(body, query)| (body.index(), query.index()));
        self.out.changed_consumers.dedup();
        self.out
            .state_consumers
            .sort_unstable_by_key(|&(state, body)| (state.index(), body.index()));
        self.out.state_consumers.dedup();
    }
}

fn lift_identity(value: EntityIdentity) -> EntityIdentity {
    match value {
        EntityIdentity::Value(_) | EntityIdentity::Local(_) => EntityIdentity::Unknown,
        EntityIdentity::Row(_) => EntityIdentity::AnyRow,
        other => other,
    }
}
fn summary_key(
    accesses: &[AccessPath],
    body: usize,
    effect: Effect,
) -> (usize, EffectKind, Option<Site>, bool) {
    let keep_site = effect.conditional
        || match effect.kind {
            EffectKind::Access(access, _) => matches!(accesses[access.index()].root,
            AccessRoot::Data { source, target, .. }
                if !matches!(source, EntityIdentity::Static(_))
                    || target.is_some_and(|target| !matches!(target, EntityIdentity::Static(_)))),
            EffectKind::Acquire(..)
            | EffectKind::Structure(_)
            | EffectKind::Scan(_)
            | EffectKind::Observe(_) => true,
            _ => false,
        };
    (
        body,
        effect.kind,
        keep_site.then_some(effect.site),
        effect.conditional,
    )
}
