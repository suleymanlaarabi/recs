//! Checks the facts of the analysis: calls, loans, accesses and effects.
use super::*;
use crate::syntax::ast::PassMode;

impl Verify<'_, '_> {
    pub(super) fn facts(&self) -> Result {
        let hir = self.hir;
        let facts = &hir.analysis;
        row("analysis", 0, None).check(
            facts.bodies.len() == hir.declarations.len()
                && facts.projection_bodies.len() == hir.fields.len(),
            "missing analysis rows",
        )?;
        for (index, path) in facts.accesses.iter().enumerate() {
            self.access_path(row("accesses", index, None), path)?;
        }
        for (index, effect) in facts.effects.iter().enumerate() {
            let at = row("effects", index, effect.span);
            at.check(
                self.site(at, effect.site)? == effect.span,
                "effect span differs from origin",
            )?;
            self.effect_kind(at, effect.kind)?;
            if let Some((call, origin)) = effect.via {
                self.call(at, call)?;
                at.check(
                    origin.index() < index,
                    "cyclic or invalid effect provenance",
                )?;
                let origin = &facts.effects[origin.index()];
                at.check(
                    effect.site == origin.site
                        && (!origin.conditional || effect.conditional)
                        && same_effect_class(effect.kind, origin.kind),
                    "transitive effect lost provenance",
                )?;
            } else {
                self.direct_effect(at, effect)?;
            }
        }
        for (index, id) in facts.effect_lists.iter().enumerate() {
            row("effect_lists", index, None).get(&facts.effects, id.index())?;
        }
        const OBSERVED: u8 = 1;
        const ROUTED: u8 = 2;
        let mut publication_data = vec![0; hir.declarations.len()];
        for (index, &id) in facts.observed_data.iter().enumerate() {
            self.data(row("observed_data", index, None), id)?;
            publication_data[id.index()] |= OBSERVED;
        }
        for (index, &(event, _)) in facts.event_routes.iter().enumerate() {
            self.event(row("event_routes", index, None), event)?;
            publication_data[event.index()] |= ROUTED;
        }
        let publishes = |kind: EffectKind| {
            kind.may_publish(
                &facts.accesses,
                |data| publication_data[data.index()] & OBSERVED != 0,
                |event| publication_data[event.index()] & ROUTED != 0,
            )
        };
        for (index, (decl, body)) in hir.declarations.iter().zip(&facts.bodies).enumerate() {
            let at = row("bodies", index, hir.declaration_info[index].span);
            let expected = match hir.declaration_info[index].kind {
                DeclarationKind::System => {
                    Some(decl.query.map_or(Boundary::Invocation, Boundary::Rows))
                }
                DeclarationKind::Handler => match decl.trigger {
                    Some(Trigger::Event(event, _)) => Some(Boundary::EventBatch(event)),
                    Some(Trigger::State { .. }) => Some(Boundary::Hook),
                    None => return Err(at.error("handler has no trigger")),
                },
                _ => None,
            };
            self.body_facts(at, body, expected, publishes)?;
        }
        for (index, body) in facts.projection_bodies.iter().enumerate() {
            self.body_facts(
                row("projection_bodies", index, hir.fields[index].span),
                body,
                None,
                publishes,
            )?;
        }
        for (index, loan) in facts.loans.iter().enumerate() {
            self.loan(row("loans", index, None), loan)?;
        }
        for (index, check) in facts.alias_checks.iter().enumerate() {
            let at = row("alias_checks", index, None);
            self.loan(at, &check.first)?;
            self.loan(at, &check.second)?;
            at.check(
                check.when_present
                    && (check.first.mode == AccessMode::Write
                        || check.second.mode == AccessMode::Write),
                "invalid dynamic loan check",
            )?;
            if let Some((call, effect)) = check.through_call {
                self.call(at, call)?;
                let effect = at.get(&facts.effects, effect.index())?;
                at.check(
                    effect.site == check.second.start,
                    "wrong callee access site",
                )?;
            }
        }
        for (index, loan) in facts.live_loans.iter().enumerate() {
            let at = row("live_loans", index, None);
            at.get(&hir.flows, loan.flow.index())?;
            self.loan_alias(at, loan.alias)?;
        }
        for (index, end) in facts.loan_ends.iter().enumerate() {
            let at = row("loan_ends", index, None);
            self.site(at, end.after)?;
            self.loan_alias(at, end.alias)?;
        }
        let mut previous = None;
        for (index, id) in facts.proven_arithmetic.iter().enumerate() {
            let at = row("proven_arithmetic", index, None);
            let flow = at.get(&hir.flows, id.index())?;
            at.check(
                previous.is_none_or(|prior| prior < id.index())
                    && flow.kind.runtime_check(hir) == Some(RuntimeCheck::CheckedArithmetic),
                "invalid or unsorted arithmetic proof",
            )?;
            previous = Some(id.index());
        }
        for (index, dependency) in facts.dependencies.iter().enumerate() {
            let at = row("dependencies", index, None);
            self.calculation(at, dependency.calculation)?;
            at.get(&facts.effects, dependency.effect.index())?;
        }
        for (index, &calculation) in facts.dynamic_cycles.iter().enumerate() {
            self.calculation(row("dynamic_cycles", index, None), calculation)?;
        }
        for (index, sub) in facts.subscriptions.iter().enumerate() {
            let at = row("subscriptions", index, None);
            self.work(at, sub.consumer)?;
            at.get(&facts.accesses, sub.access.index())?;
            self.value(at, sub.site)?;
        }
        for (index, &(state, consumer)) in facts.state_consumers.iter().enumerate() {
            let at = row("state_consumers", index, None);
            self.variant(at, state, 0)?;
            self.work(at, consumer)?;
        }
        for (index, &(consumer, query)) in facts.changed_consumers.iter().enumerate() {
            let at = row("changed_consumers", index, None);
            self.work(at, consumer)?;
            self.changed_query(at, query)?;
        }
        self.schedule_facts()
    }

    fn site(&self, at: Row, site: Site) -> Result<Span> {
        Ok(match site {
            Site::Value(id) => self.value(at, id)?.span,
            Site::Flow(id) => at.get(&self.hir.flows, id.index())?.span,
            Site::Declaration(id) => at.get(&self.hir.declaration_info, id.index())?.span,
        })
    }

    fn call(&self, at: Row, id: ValueId) -> Result {
        at.check(
            matches!(self.value(at, id)?.operation, Operation::Call(..)),
            "expected call site",
        )
    }

    fn direct_effect(&self, at: Row, effect: &Effect) -> Result {
        let hir = self.hir;
        let valid = match effect.site {
            Site::Value(id) => {
                let value = &hir.values[id.index()];
                match effect.kind {
                    EffectKind::Check(check) => value.runtime_check() == Some(check),
                    EffectKind::Scan(query) => {
                        matches!(value.operation, Operation::QueryRows { query: actual, .. } | Operation::QueryIndex { query: actual, .. } if actual == query)
                    }
                    EffectKind::Access(..) | EffectKind::Observe(_) => true,
                    EffectKind::Acquire(_, mode, None) => matches!(
                        (mode, &value.operation),
                        (AccessMode::Read, Operation::Unary(Unary::Borrow, _))
                            | (AccessMode::Write, Operation::Unary(Unary::BorrowMut, _))
                    ),
                    EffectKind::State(id) => {
                        matches!(value.operation, Operation::Variant { state, .. } | Operation::Current(state) if state == id)
                    }
                    EffectKind::Print => matches!(value.operation, Operation::Print { .. }),
                    EffectKind::Time { elapsed } => {
                        matches!(value.operation, Operation::Time { elapsed: flag, .. } if elapsed == flag)
                    }
                    EffectKind::WallClock => matches!(value.operation, Operation::Spent),
                    EffectKind::EngineInput => {
                        matches!(value.operation, Operation::Call(function, _) if hir.engine.as_ref()
                            .is_some_and(|engine| engine.input_kind(function) != 0))
                    }
                    EffectKind::Structure(Structural::Reserve(id)) => {
                        matches!(value.operation, Operation::Spawn(prefab, _) if id == prefab)
                    }
                    EffectKind::Structure(Structural::Add(_)) => {
                        matches!(value.operation, Operation::Add(..))
                    }
                    EffectKind::Structure(Structural::Remove(_)) => {
                        matches!(value.operation, Operation::Remove(..))
                    }
                    _ => false,
                }
            }
            Site::Flow(id) => {
                let flow = &hir.flows[id.index()].kind;
                match effect.kind {
                    EffectKind::Check(check) => flow.runtime_check(hir) == Some(check),
                    EffectKind::Scan(id) | EffectKind::ChangedQuery(id) => {
                        matches!(flow, Flow::QueryStart { query, .. } if id == *query)
                    }
                    EffectKind::Emit(id) => matches!(flow, Flow::Emit(event, ..) if id == *event),
                    EffectKind::Transition(id, variant) => {
                        matches!(flow, Flow::Transition(state, target, _) if (id, variant) == (*state, *target))
                    }
                    EffectKind::Structure(Structural::Despawn(_)) => {
                        matches!(flow, Flow::Despawn(..))
                    }
                    EffectKind::Stop => matches!(flow, Flow::Stop(_)),
                    EffectKind::Acquire(_, _, Some(local)) => match flow {
                        Flow::Present { alias, .. } => *alias == local,
                        Flow::QueryNext { locals, .. } => hir.local_lists
                            [locals.start as usize..locals.end as usize]
                            .contains(&local),
                        _ => false,
                    },
                    _ => false,
                }
            }
            Site::Declaration(id) => {
                matches!(effect.kind, EffectKind::Scan(query) | EffectKind::ChangedQuery(query)
                    if hir.declarations[id.index()].query == Some(query))
            }
        };
        at.check(valid, "effect does not match its instruction")
    }

    fn body_facts(
        &self,
        at: Row,
        body: &BodyAnalysis,
        expected: Option<Boundary>,
        publishes: impl Fn(EffectKind) -> bool,
    ) -> Result {
        let facts = &self.hir.analysis;
        at.check(body.boundary == expected, "invalid publication boundary")?;
        let direct = at.slice(&facts.effect_lists, &body.direct)?;
        at.check(
            direct
                .iter()
                .all(|id| facts.effects[id.index()].via.is_none()),
            "direct effect has a call site",
        )?;
        let mut time = false;
        let mut changed = false;
        let mut transition = false;
        let mut publication_empty = true;
        for id in at.slice(&facts.effect_lists, &body.effects)? {
            let kind = facts.effects[id.index()].kind;
            publication_empty = publication_empty && !publishes(kind);
            match kind {
                EffectKind::Time { elapsed: true } => time = true,
                EffectKind::ChangedQuery(_) => changed = true,
                EffectKind::Transition(..) => transition = true,
                _ => {}
            }
        }
        at.check(
            time == body.requires_time
                && changed == body.requires_consumer
                && transition == body.transition_limit
                && publication_empty == body.publication_empty,
            "effect flags differ from the summary",
        )
    }

    fn loan_alias(&self, at: Row, id: LocalId) -> Result {
        let local = at.get(&self.hir.locals, id.index())?;
        at.check(
            matches!(local.origin, Origin::Presence(_) | Origin::Query(..)),
            "loan alias has no binding",
        )
    }

    fn loan(&self, at: Row, loan: &Loan) -> Result {
        self.site(at, loan.start)?;
        at.get(&self.hir.analysis.accesses, loan.access.index())?;
        if let Some(id) = loan.alias {
            self.loan_alias(at, id)?;
        }
        if let Some(id) = loan.parent {
            at.get(&self.hir.locals, id.index())?;
        }
        if let Some(call) = loan.until_return {
            self.call(at, call)?;
            at.check(loan.alias.is_none()
                && matches!(loan.start, Site::Value(id) if id.index() < call.index()
                    && matches!(self.hir.values[id.index()].operation, Operation::Unary(crate::syntax::ast::Unary::Borrow | crate::syntax::ast::Unary::BorrowMut, _))),
                "invalid call argument loan")?;
        }
        Ok(())
    }

    fn access_path(&self, at: Row, path: &AccessPath) -> Result {
        let hir = self.hir;
        let mut ty = match path.root {
            AccessRoot::Global(id) => match self.kind(at, id)? {
                DeclarationKind::Entity => Type::Entity,
                DeclarationKind::Global { .. } | DeclarationKind::Derive => hir.declarations
                    [id.index()]
                .result
                .ok_or_else(|| at.error("missing global type"))?,
                _ => return Err(at.error("invalid global access root")),
            },
            AccessRoot::Local(id) => at.get(&hir.locals, id.index())?.ty,
            AccessRoot::Parameter(id) => {
                let local = at.get(&hir.locals, id.index())?;
                at.check(
                    matches!(
                        local.origin,
                        Origin::Parameter(PassMode::Shared | PassMode::Exclusive)
                    ),
                    "parameter access requires a reference",
                )?;
                local.ty
            }
            AccessRoot::Data {
                data,
                source,
                target,
                query,
            } => {
                let kind = self.data(at, data)?;
                at.check(
                    matches!(kind, DeclarationKind::Relation { .. }) == target.is_some(),
                    "invalid pair path",
                )?;
                self.identity(at, source)?;
                if let Some(target) = target {
                    self.identity(at, target)?;
                }
                if let Some(query) = query {
                    at.get(&hir.queries, query.index())?;
                }
                Type::Record(data)
            }
        };
        if let Type::Buffer(shape) = ty {
            ty = at.get(&hir.arrays, shape.index())?.element;
        }
        for id in path.fields.iter() {
            let field = at.get(&hir.fields, id.index())?;
            at.check(
                ty == Type::Record(field.owner),
                "invalid field in access path",
            )?;
            ty = field.ty;
        }
        Ok(())
    }

    fn identity(&self, at: Row, identity: EntityIdentity) -> Result {
        match identity {
            EntityIdentity::Static(id) => self.entity(at, id),
            EntityIdentity::Value(id) => self.value_type(at, id, Type::Entity),
            EntityIdentity::Local(id) => {
                let local = at.get(&self.hir.locals, id.index())?;
                at.check(
                    local.ty == Type::Entity,
                    "entity identity has wrong local type",
                )
            }
            EntityIdentity::Row(id) => {
                let local = at.get(&self.hir.locals, id.index())?;
                at.check(
                    matches!(local.origin, Origin::Query(..)),
                    "row identity has no query",
                )
            }
            EntityIdentity::AnyRow | EntityIdentity::Unknown => Ok(()),
        }
    }

    fn data(&self, at: Row, id: DeclId) -> Result<DeclarationKind> {
        let kind = self.kind(at, id)?;
        at.check(
            matches!(
                kind,
                DeclarationKind::Global { .. }
                    | DeclarationKind::Derive
                    | DeclarationKind::Component
                    | DeclarationKind::Tag
                    | DeclarationKind::Relation { .. }
                    | DeclarationKind::Projection
            ),
            "invalid data declaration",
        )?;
        Ok(kind)
    }

    fn changed_query(&self, at: Row, query: QueryId) -> Result {
        let query = at.get(&self.hir.queries, query.index())?;
        at.check(query.changed, "changed consumer requires a changed query")
    }

    fn effect_kind(&self, at: Row, kind: EffectKind) -> Result {
        let hir = self.hir;
        match kind {
            EffectKind::Access(id, _) | EffectKind::Observe(id) => {
                at.get(&hir.analysis.accesses, id.index())?;
            }
            EffectKind::Acquire(id, mode, local) => {
                let path = at.get(&hir.analysis.accesses, id.index())?;
                at.check(
                    mode != AccessMode::Presence
                        && matches!(path.root, AccessRoot::Data { .. } | AccessRoot::Global(_)),
                    "invalid acquired world loan",
                )?;
                if let Some(local) = local {
                    self.loan_alias(at, local)?;
                }
            }
            EffectKind::Structure(Structural::Add(id) | Structural::Remove(id)) => {
                let path = at.get(&hir.analysis.accesses, id.index())?;
                at.check(
                    path.fields.is_empty() && matches!(path.root, AccessRoot::Data { .. }),
                    "structural effect must name a component or pair",
                )?;
            }
            EffectKind::Scan(id) => {
                at.get(&hir.queries, id.index())?;
            }
            EffectKind::ChangedQuery(id) => self.changed_query(at, id)?,
            EffectKind::Structure(Structural::Reserve(Some(id))) => self.prefab(at, id)?,
            EffectKind::Structure(Structural::Despawn(source)) => self.identity(at, source)?,
            EffectKind::Emit(id) => self.event(at, id)?,
            EffectKind::Transition(id, variant) => self.variant(at, id, variant)?,
            EffectKind::State(id) => self.variant(at, id, 0)?,
            EffectKind::Time { .. }
            | EffectKind::WallClock
            | EffectKind::Stop
            | EffectKind::Print
            | EffectKind::Check(_)
            | EffectKind::EngineInput
            | EffectKind::Structure(Structural::Reserve(None)) => {}
        }
        Ok(())
    }

    fn calculation(&self, at: Row, calculation: Calculation) -> Result {
        let valid = match calculation {
            Calculation::Global(id) => matches!(self.kind(at, id)?, DeclarationKind::Derive),
            Calculation::Membership(id) => {
                matches!(self.kind(at, id)?, DeclarationKind::Projection)
            }
            Calculation::Field(id) => at
                .get(&self.hir.fields, id.index())?
                .projection_value
                .is_some(),
        };
        at.check(valid, "invalid calculation reference")
    }
}

fn same_effect_class(effect: EffectKind, origin: EffectKind) -> bool {
    use EffectKind::{Access, Structure};
    match (effect, origin) {
        (Access(_, a), Access(_, b)) => a == b,
        (EffectKind::Acquire(_, a, x), EffectKind::Acquire(_, b, y)) => (a, x) == (b, y),
        (Structure(Structural::Add(_)), Structure(Structural::Add(_)))
        | (Structure(Structural::Remove(_)), Structure(Structural::Remove(_)))
        | (Structure(Structural::Despawn(_)), Structure(Structural::Despawn(_))) => true,
        _ => effect == origin,
    }
}
