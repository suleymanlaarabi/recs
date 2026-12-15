use super::borrow::{Overlap, overlap};
use super::reactive::Signal;
use super::schedule::Schedule;
use super::*;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Resource {
    Data(DeclId),
    Event(DeclId),
    State(DeclId),
    Entities,
}

impl Resource {
    fn declaration(self) -> Option<DeclId> {
        match self {
            Self::Data(id) | Self::Event(id) | Self::State(id) => Some(id),
            Self::Entities => None,
        }
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Use {
    Value(
        AccessId,
        AccessMode,
        bool,
        Option<FieldId>,
        Option<EffectId>,
    ),
    Presence,
    FixedPair(DeclId),
    Window(QueryId),
    Edit {
        path: AccessId,
        add: bool,
    },
    Despawn(EntityIdentity),
    Publish,
    Consume,
}

impl Use {
    fn field(self) -> Option<usize> {
        match self {
            Self::Value(_, _, _, field, _) => field.map(FieldId::index),
            _ => None,
        }
    }

    fn access(self) -> Option<AccessId> {
        match self {
            Self::Edit { path, .. } | Self::Value(path, ..) => Some(path),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    owner: usize,
    effect: Option<EffectId>,
    usage: Use,
}

#[derive(Default)]
struct Accesses {
    writers: Vec<Candidate>,
    readers: Vec<Candidate>,
}

impl Pass<'_> {
    pub(super) fn check_order(&mut self, schedule: &Schedule) {
        let count = self.hir.declarations.len();
        let mut buckets = HashMap::<(usize, Resource), usize>::new();
        let mut table = Vec::<Accesses>::new();
        let mut wildcard = Vec::new();
        let routes: HashSet<_> = self.out.event_routes.iter().map(|&(id, _)| id).collect();
        let mut accesses = Vec::new();
        let mut presence = Vec::new();
        let mut publication = Vec::new();
        let mut guards = Vec::new();
        let mut inserted = HashSet::new();
        let mut changing = HashSet::new();
        for (owner, summary) in self.summaries[..count].iter().enumerate() {
            if context(schedule, owner).is_some() {
                for &effect in &summary.effects {
                    if let EffectKind::Transition(state, _) = self.out.effects[effect.index()].kind
                    {
                        changing.insert(state);
                    }
                }
            }
        }
        for (id, declaration) in self.hir.declarations.iter().enumerate() {
            guards.push(if matches!(declaration.trigger, Some(Trigger::Event(..))) {
                Vec::new()
            } else {
                self.state_guard(declaration.condition)
            });
            let Some(context) = context(schedule, id) else {
                continue;
            };
            inserted.clear();
            publication.clear();
            self.publication_effects(id, false, &mut publication);
            let mut insert = |resource, usage, effect, write, deferred| {
                if !inserted.insert((resource, usage, deferred)) {
                    return;
                }
                let bucket = *buckets.entry((context, resource)).or_insert_with(|| {
                    table.push(Accesses::default());
                    table.len() - 1
                });
                let candidate = Candidate {
                    owner: id,
                    effect,
                    usage,
                };
                if write {
                    &mut table[bucket].writers
                } else {
                    &mut table[bucket].readers
                }
                .push(candidate);
            };
            self.observed(id, &publication, &mut accesses, &mut presence);
            for access in accesses.drain(..) {
                let data = match self.out.accesses[access.access.index()].root {
                    AccessRoot::Global(data) | AccessRoot::Data { data, .. } => data,
                    _ => continue,
                };
                insert(
                    Resource::Data(data),
                    Use::Value(
                        access.access,
                        access.mode,
                        access.dynamic,
                        self.out.accesses[access.access.index()]
                            .fields
                            .first()
                            .copied(),
                        (access.origin != access.effect).then_some(access.origin),
                    ),
                    Some(access.effect),
                    access.mode == AccessMode::Write,
                    access.deferred,
                );
            }
            if let Some(Trigger::Event(event, _)) = declaration.trigger {
                insert(Resource::Event(event), Use::Consume, None, false, false);
            }
            for (signal, effect, deferred) in presence.drain(..) {
                let (resource, usage) = match signal {
                    Signal::Membership(data) => (Resource::Data(data), Use::Presence),
                    Signal::EntityMembership => (Resource::Entities, Use::Presence),
                    Signal::State(state) => (Resource::State(state), Use::Consume),
                };
                insert(resource, usage, Some(effect), false, deferred);
            }
            let observable = self.summaries[id].effects.iter().any(|effect| {
                matches!(
                    self.out.effects[effect.index()].kind,
                    EffectKind::Access(_, AccessMode::Write)
                        | EffectKind::Emit(_)
                        | EffectKind::Structure(_)
                        | EffectKind::Transition(..)
                        | EffectKind::Stop
                        | EffectKind::Print
                        | EffectKind::Check(_)
                )
            });
            for (&effect, deferred) in self.summaries[id]
                .effects
                .iter()
                .map(|id| (id, false))
                .chain(publication.iter().map(|id| (id, true)))
            {
                match self.out.effects[effect.index()].kind {
                    EffectKind::Scan(query) | EffectKind::ChangedQuery(query) => {
                        let changed = matches!(
                            self.out.effects[effect.index()].kind,
                            EffectKind::ChangedQuery(_)
                        );
                        if !changed
                            && self.terms(query).iter().all(|term| {
                                matches!(term.selector, Match::Source)
                                    || matches!(term.filter, Filter::Optional | Filter::Excluded)
                            })
                        {
                            insert(
                                Resource::Entities,
                                Use::Presence,
                                Some(effect),
                                false,
                                deferred,
                            );
                        }
                        for term in self.terms(query) {
                            if changed && term.filter != Filter::Changed {
                                continue;
                            }
                            let (data, usage) = match term.selector {
                                Match::Component(data) => (data, Use::Presence),
                                Match::Pair { relation, target } => {
                                    (relation, target.map_or(Use::Presence, Use::FixedPair))
                                }
                                Match::Source => continue,
                            };
                            insert(
                                Resource::Data(data),
                                if changed { Use::Window(query) } else { usage },
                                Some(effect),
                                false,
                                deferred,
                            );
                        }
                    }
                    EffectKind::Emit(event) if routes.contains(&event) => {
                        insert(
                            Resource::Event(event),
                            Use::Publish,
                            Some(effect),
                            true,
                            deferred,
                        );
                    }
                    EffectKind::Transition(state, variant)
                        if !guards[id].contains(&(state, variant)) =>
                    {
                        insert(
                            Resource::State(state),
                            Use::Publish,
                            Some(effect),
                            true,
                            deferred,
                        );
                    }
                    EffectKind::State(state) if observable => {
                        insert(
                            Resource::State(state),
                            Use::Consume,
                            Some(effect),
                            false,
                            deferred,
                        );
                    }
                    EffectKind::Structure(
                        edit @ (Structural::Add(path) | Structural::Remove(path)),
                    ) => {
                        let AccessRoot::Data { data, .. } = self.out.accesses[path.index()].root
                        else {
                            unreachable!()
                        };
                        insert(
                            Resource::Data(data),
                            Use::Edit {
                                path,
                                add: matches!(edit, Structural::Add(_)),
                            },
                            Some(effect),
                            true,
                            deferred,
                        );
                    }
                    EffectKind::Structure(Structural::Reserve(prefab)) => {
                        insert(
                            Resource::Entities,
                            Use::Publish,
                            Some(effect),
                            true,
                            deferred,
                        );
                        let keys = self.hir.declarations[prefab.index()]
                            .initial_entries
                            .clone();
                        for entry in slice(&self.hir.initial_entries, keys) {
                            let data = match entry.key {
                                StaticKey::Component(id) | StaticKey::Pair(id, _) => id,
                            };
                            insert(
                                Resource::Data(data),
                                Use::Publish,
                                Some(effect),
                                true,
                                deferred,
                            );
                        }
                        if let Site::Value(value) = self.out.effects[effect.index()].site
                            && let Operation::Spawn(_, ref entries) =
                                self.hir.values[value.index()].operation
                        {
                            for entry in slice(&self.hir.entries, entries.clone()) {
                                insert(
                                    Resource::Data(data_key(entry.key)),
                                    Use::Publish,
                                    Some(effect),
                                    true,
                                    deferred,
                                );
                            }
                        }
                    }
                    EffectKind::Structure(Structural::Despawn(source)) => wildcard.push((
                        context,
                        Candidate {
                            owner: id,
                            effect: Some(effect),
                            usage: Use::Despawn(source),
                        },
                    )),
                    _ => {}
                }
            }
        }
        if wildcard.is_empty()
            && table.iter().all(|bucket| {
                bucket.writers.is_empty() || bucket.writers.len() + bucket.readers.len() < 2
            })
        {
            return;
        }
        let mut wildcard_by_context = HashMap::<usize, Vec<Candidate>>::new();
        for (context, candidate) in wildcard {
            wildcard_by_context
                .entry(context)
                .or_default()
                .push(candidate);
        }
        let mut keys = vec![None; table.len()];
        for (key, i) in buckets {
            keys[i] = Some(key);
        }

        let mut ranks = vec![0; count];
        for (rank, id) in self
            .out
            .members
            .iter()
            .chain(&self.out.exit_hooks)
            .chain(&self.out.enter_hooks)
            .enumerate()
        {
            ranks[id.index()] = rank;
        }
        let slots: Vec<_> = self
            .out
            .work_slots
            .iter()
            .enumerate()
            .map(|(id, slot)| slot.map_or(self.out.slots.len() + id, SlotId::index))
            .collect();
        let graph = Edges::from_pairs(
            count,
            schedule.edges.iter().map(|edge| (edge.from, edge.to)),
        );
        let outer_edges: Vec<_> = schedule
            .edges
            .iter()
            .filter_map(|edge| {
                let (from, to) = (slots[edge.from], slots[edge.to]);
                (from != to).then_some((from, to))
            })
            .collect();
        let outer = Edges::from_pairs(self.out.slots.len() + count, outer_edges.iter().copied());
        let mut inner_walk = Reachability::new(count);
        let mut outer_walk = Reachability::new(self.out.slots.len() + count);
        let mut reported = HashSet::new();
        let mut serialized = HashSet::new();
        for (i, Accesses { writers, readers }) in table.iter_mut().enumerate() {
            let (context, resource) = keys[i].unwrap();
            let compare_writers = !matches!(resource, Resource::Event(_));
            if !compare_writers && readers.is_empty() {
                continue;
            }
            let mut wild = &[][..];
            if (resource == Resource::Entities
                || matches!(resource, Resource::Data(id) if !matches!(self.kind(id), DeclarationKind::Global { .. } | DeclarationKind::Derive)))
                && let Some(candidates) = wildcard_by_context.get(&context)
            {
                wild = candidates;
            }
            // A whole-value use participates in every field. Otherwise only
            // the same first field can overlap, even with unknown identities.
            let ranked = |candidate: &Candidate| (candidate.usage.field(), candidate.owner);
            if writers.len() + readers.len() > 8 {
                writers.sort_unstable_by_key(ranked);
                readers.sort_unstable_by_key(ranked);
            }

            let split_fields = writers.len() + readers.len() > 8;
            let whole_readers = if split_fields {
                readers.partition_point(|candidate| candidate.usage.field().is_none())
            } else {
                readers.len()
            };
            for (index, &left) in wild.iter().chain(writers.iter()).enumerate() {
                let remaining_wild = wild.get(index + 1..).unwrap_or_default();
                let after = (index + 1).saturating_sub(wild.len());
                // Event producers publish separate batches in scheduler order.
                let remaining_writers = if compare_writers {
                    &writers[after..]
                } else {
                    &[]
                };
                let (common, specific, remaining_writers) = match left
                    .usage
                    .field()
                    .filter(|_| split_fields)
                {
                    Some(field) => {
                        let start = readers[whole_readers..]
                            .partition_point(|candidate| candidate.usage.field() < Some(field));
                        let end = readers[whole_readers + start..]
                            .partition_point(|candidate| candidate.usage.field() == Some(field));
                        let matching = remaining_writers
                            .partition_point(|candidate| candidate.usage.field() == Some(field));
                        (
                            &readers[..whole_readers],
                            &readers[whole_readers + start..whole_readers + start + end],
                            &remaining_writers[..matching],
                        )
                    }
                    None => (readers.as_slice(), &[][..], remaining_writers),
                };
                for &right in common
                    .iter()
                    .chain(specific)
                    .chain(remaining_writers)
                    .chain(remaining_wild)
                {
                    #[cfg(feature = "frontend-profile")]
                    {
                        self.work.conflict_candidates += 1;
                    }
                    let (a, b) = (left.owner, right.owner);
                    if a == b || exclusive(self.hir, a, b, &guards, &changing) {
                        continue;
                    }
                    let key = (a.min(b), a.max(b), resource);
                    if reported.contains(&key) {
                        continue;
                    }
                    let conflict = self.conflict_kind(left.usage, right.usage);
                    if conflict == Overlap::Disjoint {
                        continue;
                    }
                    let ordered = if schedule.hook[a].is_none() && slots[a] != slots[b] {
                        let (a, b) = (slots[a].min(slots[b]), slots[a].max(slots[b]));
                        outer_walk.reaches(&outer, a, b, b, |node| node)
                    } else {
                        let (a, b) = if ranks[a] < ranks[b] { (a, b) } else { (b, a) };
                        inner_walk.reaches(&graph, a, b, ranks[b], |node| ranks[node])
                    };
                    if ordered {
                        continue;
                    }
                    if self.order_independent(left.usage, right.usage, resource) {
                        if let Some(resource) = resource.declaration()
                            && serialized.insert((key, left.effect, right.effect))
                        {
                            self.out.order_checks.push(OrderCheck {
                                first: DeclId::from_index(a),
                                second: DeclId::from_index(b),
                                resource,
                                first_effect: left.effect,
                                second_effect: right.effect,
                                first_access: left.usage.access(),
                                second_access: right.usage.access(),
                            });
                        }
                    } else {
                        self.order_error(left, right, resource);
                        if self.diagnostics.is_saturated() {
                            // The limit marker has been emitted and no HIR can be returned.
                            return;
                        }
                        reported.insert(key);
                    }
                }
            }
        }
    }

    pub(super) fn state_guard(&self, condition: Option<ValueId>) -> Vec<(DeclId, u32)> {
        let mut facts = Vec::new();
        let mut pending = Vec::new();
        pending.extend(condition);
        while let Some(id) = pending.pop() {
            match self.hir.values[id.index()].operation {
                Operation::Variant { state, index } => facts.push((state, index)),
                Operation::ShortCircuit {
                    left,
                    right,
                    evaluate_right_on: true,
                } => pending.extend([left, right]),
                _ => {}
            }
        }
        facts
    }

    fn conflict_kind(&self, left: Use, right: Use) -> Overlap {
        match (left, right) {
            (Use::Value(a, a_mode, a_dynamic, ..), Use::Value(b, b_mode, b_dynamic, ..)) => {
                if a_mode == AccessMode::Presence || b_mode == AccessMode::Presence {
                    return Overlap::Disjoint;
                }
                let a_path = &self.out.accesses[a.index()];
                let b_path = &self.out.accesses[b.index()];
                let result = overlap(a_path, b_path);
                if let (
                    AccessRoot::Data {
                        query: Some(a_query),
                        target: a_target,
                        ..
                    },
                    AccessRoot::Data {
                        query: Some(b_query),
                        target: b_target,
                        ..
                    },
                ) = (a_path.root, b_path.root)
                {
                    if self.disjoint_queries(a_query, b_query) {
                        return Overlap::Disjoint;
                    }
                    if result == Overlap::Dynamic
                        && a_target == b_target
                        && !a_dynamic
                        && !b_dynamic
                    {
                        return Overlap::Same;
                    }
                }
                result
            }
            (
                Use::Edit { path: a, add },
                Use::Edit {
                    path: b,
                    add: other,
                },
            ) => self.edit_overlap(a, b, add || other, true),
            (Use::Edit { path: a, add }, Use::Value(b, ..))
            | (Use::Value(b, ..), Use::Edit { path: a, add }) => {
                self.edit_overlap(a, b, add, false)
            }
            (Use::Despawn(source), other @ (Use::Edit { path, .. } | Use::Value(path, ..)))
            | (other @ (Use::Edit { path, .. } | Use::Value(path, ..)), Use::Despawn(source)) => {
                if matches!(other, Use::Edit { add: true, .. })
                    && let AccessRoot::Data { data, .. } = self.out.accesses[path.index()].root
                    && matches!(
                        self.kind(data),
                        DeclarationKind::Relation { acyclic: true, .. }
                    )
                {
                    return Overlap::Dynamic;
                }
                match self.out.accesses[path.index()].root {
                    AccessRoot::Data {
                        source: entity,
                        target,
                        ..
                    } => {
                        let as_target = target.map_or(Overlap::Disjoint, |target| {
                            super::borrow::identity(source, target)
                        });
                        let as_source = super::borrow::identity(source, entity);
                        match (as_target, as_source) {
                            (Overlap::Same, _) | (_, Overlap::Same) => Overlap::Same,
                            (Overlap::Disjoint, Overlap::Disjoint) => Overlap::Disjoint,
                            _ => Overlap::Dynamic,
                        }
                    }
                    _ => Overlap::Disjoint,
                }
            }
            (Use::Window(query), Use::Value(path, ..))
            | (Use::Value(path, ..), Use::Window(query)) => {
                match self.out.accesses[path.index()].root {
                    AccessRoot::Data {
                        query: Some(other), ..
                    } if self.disjoint_queries(query, other) => Overlap::Disjoint,
                    _ => Overlap::Same,
                }
            }
            (Use::Edit { path, add }, Use::FixedPair(target))
            | (Use::FixedPair(target), Use::Edit { path, add }) => {
                let AccessRoot::Data {
                    data,
                    target: Some(actual),
                    ..
                } = self.out.accesses[path.index()].root
                else {
                    unreachable!()
                };
                if add
                    && matches!(
                        self.kind(data),
                        DeclarationKind::Relation {
                            exclusive: true,
                            ..
                        }
                    )
                {
                    Overlap::Dynamic
                } else {
                    super::borrow::identity(actual, EntityIdentity::Static(target))
                }
            }
            (Use::FixedPair(_), Use::Publish | Use::Despawn(_))
            | (Use::Publish | Use::Despawn(_), Use::FixedPair(_)) => Overlap::Dynamic,
            (Use::FixedPair(_), _) | (_, Use::FixedPair(_)) => Overlap::Disjoint,
            (Use::Presence | Use::Window(_), Use::Publish | Use::Edit { .. } | Use::Despawn(_))
            | (Use::Publish | Use::Edit { .. } | Use::Despawn(_), Use::Presence | Use::Window(_)) => {
                Overlap::Dynamic
            }
            (Use::Value(_, AccessMode::Presence, ..), Use::Publish)
            | (Use::Publish, Use::Value(_, AccessMode::Presence, ..)) => Overlap::Dynamic,
            (Use::Presence, _) | (_, Use::Presence) => Overlap::Disjoint,
            (Use::Publish, Use::Value(..)) | (Use::Value(..), Use::Publish) => Overlap::Dynamic,
            (Use::Despawn(a), Use::Despawn(b)) => super::borrow::identity(a, b),
            _ => Overlap::Same,
        }
    }

    fn edit_overlap(
        &self,
        edit: AccessId,
        other: AccessId,
        add: bool,
        graph_edit: bool,
    ) -> Overlap {
        let edit = &self.out.accesses[edit.index()];
        let other = &self.out.accesses[other.index()];
        if add
            && let (AccessRoot::Data { data, source, .. }, AccessRoot::Data { source: other, .. }) =
                (edit.root, other.root)
            && let DeclarationKind::Relation { exclusive, acyclic } = self.kind(data)
        {
            if acyclic && graph_edit {
                return Overlap::Dynamic;
            }
            if exclusive {
                return super::borrow::identity(source, other);
            }
        }
        overlap(edit, other)
    }

    fn order_independent(&self, left: Use, right: Use, resource: Resource) -> bool {
        match (left, right) {
            (Use::Despawn(_), Use::Despawn(_)) => true,
            (Use::Edit { add: false, .. }, Use::Edit { add: false, .. }) => {
                matches!(resource, Resource::Data(id) if matches!(self.kind(id), DeclarationKind::Relation { .. }))
            }
            // Reservation order changes only the assignment of opaque handles.
            (Use::Publish, Use::Publish | Use::Despawn(_)) | (Use::Despawn(_), Use::Publish)
                if resource == Resource::Entities =>
            {
                true
            }
            _ => false,
        }
    }

    fn disjoint_queries(&self, a: QueryId, b: QueryId) -> bool {
        a != b
            && self.terms(a).iter().any(|a| {
                self.terms(b).iter().any(|b| {
                    let left_excluded = a.filter == Filter::Excluded;
                    let right_excluded = b.filter == Filter::Excluded;
                    let required = |filter| matches!(filter, Filter::Required | Filter::Changed);
                    if let (
                        Match::Pair {
                            relation: left,
                            target: Some(x),
                        },
                        Match::Pair {
                            relation: right,
                            target: Some(y),
                        },
                    ) = (a.selector, b.selector)
                        && left == right
                        && x != y
                        && required(a.filter)
                        && required(b.filter)
                        && matches!(
                            self.kind(left),
                            DeclarationKind::Relation {
                                exclusive: true,
                                ..
                            }
                        )
                    {
                        return true;
                    }
                    let incompatible = match (a.selector, b.selector) {
                        (Match::Component(a), Match::Component(b)) => a == b,
                        (
                            Match::Pair {
                                relation: a,
                                target: x,
                            },
                            Match::Pair {
                                relation: b,
                                target: y,
                            },
                        ) => {
                            a == b
                                && (x == y
                                    || (x.is_none() && left_excluded)
                                    || (y.is_none() && right_excluded))
                        }
                        _ => false,
                    };
                    incompatible
                        && matches!(
                            (a.filter, b.filter),
                            (Filter::Excluded, Filter::Required | Filter::Changed)
                                | (Filter::Required | Filter::Changed, Filter::Excluded)
                        )
                })
            })
    }

    #[cold]
    fn order_error(&mut self, left: Candidate, right: Candidate, resource: Resource) {
        let site = |candidate: Candidate| {
            candidate.effect.map_or_else(
                || self.span(Site::Declaration(DeclId::from_index(candidate.owner))),
                |effect| self.out.effects[effect.index()].span,
            )
        };
        let writer = |usage| {
            matches!(
                usage,
                Use::Value(_, AccessMode::Write, ..)
                    | Use::Edit { .. }
                    | Use::Despawn(_)
                    | Use::Publish
            )
        };
        let (left_write, right_write) = (writer(left.usage), writer(right.usage));
        let mut diagnostic = Diagnostic::new(
            "E328",
            site(right),
            "observable conflict requires explicit order",
        )
        .note(
            site(left),
            if left_write {
                "conflicting write or publication is here"
            } else {
                "conflicting observation is here"
            },
        );
        if let Some(id) = resource.declaration() {
            diagnostic = diagnostic.note(
                self.span(Site::Declaration(id)),
                "shared data declared here",
            );
        }
        for (candidate, writes) in [(left, left_write), (right, right_write)] {
            diagnostic = diagnostic.note(
                self.span(Site::Declaration(DeclId::from_index(candidate.owner))),
                if writes {
                    "work that writes or publishes"
                } else {
                    "work that observes the data"
                },
            );
        }
        let common_cadence = self.out.work_slots[left.owner].is_some_and(|slot| {
            self.out.work_slots[right.owner] == Some(slot)
                && matches!(self.out.slots[slot.index()].kind, SlotKind::CadenceGroup)
        });
        diagnostic = diagnostic.help(match (left_write && right_write, common_cadence) {
            (true, false) => "order either work item after the other; the later write may replace the earlier result or see its effects",
            (false, false) => "place the observer after the writer to see its published effects, or before the writer to see the previous state",
            (true, true) => "order either work item after the other for simultaneous deadlines; the later write can see the earlier publication",
            (false, true) => "for simultaneous deadlines, place the observer after the writer to see its publication, or before it to see the preceding state",
        });
        for candidate in [left, right] {
            if let Some(effect) = candidate.effect {
                diagnostic = self.witness(diagnostic, effect);
                if let Use::Value(_, _, _, _, Some(origin)) = candidate.usage {
                    diagnostic = self.witness(
                        diagnostic.note(
                            self.out.effects[origin.index()].span,
                            "dependency reads this data here",
                        ),
                        origin,
                    );
                }
            }
        }
        self.diagnostics.push(diagnostic);
    }
}

fn context(schedule: &Schedule, id: usize) -> Option<usize> {
    schedule.phase[id]
        .map(|phase| phase + 2)
        .or(schedule.hook[id].map(usize::from))
}

fn exclusive(
    hir: &Hir,
    a: usize,
    b: usize,
    guards: &[Vec<(DeclId, u32)>],
    changing: &HashSet<DeclId>,
) -> bool {
    if let (
        Some(Trigger::State {
            state: a,
            variant: x,
            entering: e,
        }),
        Some(Trigger::State {
            state: b,
            variant: y,
            entering: f,
        }),
    ) = (hir.declarations[a].trigger, hir.declarations[b].trigger)
    {
        return a == b && x != y && e == f;
    }
    // A transition in one scheduled job may enable a job guarded by another
    // variant. Both can then run in the same passage.
    guards[a].iter().any(|&(state, variant)| {
        guards[b]
            .iter()
            .any(|&(other, index)| state == other && variant != index && !changing.contains(&state))
    })
}

struct Reachability {
    seen: Vec<u32>,
    stamp: u32,
    pending: Vec<usize>,
    cached: HashMap<(usize, usize), bool>,
}

impl Reachability {
    fn new(count: usize) -> Self {
        Self {
            seen: vec![0; count],
            stamp: 0,
            pending: Vec::new(),
            cached: HashMap::new(),
        }
    }

    fn reaches(
        &mut self,
        graph: &Edges,
        from: usize,
        to: usize,
        max_rank: usize,
        rank: impl Fn(usize) -> usize,
    ) -> bool {
        if graph.at(from).is_empty() {
            return false;
        }
        if let Some(&result) = self.cached.get(&(from, to)) {
            return result;
        }
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.seen.fill(0);
            self.stamp = 1;
        }
        self.pending.clear();
        self.pending.push(from);
        let mut result = false;
        'walk: while let Some(node) = self.pending.pop() {
            for &next in graph.at(node) {
                if next == to {
                    result = true;
                    break 'walk;
                }
                if rank(next) < max_rank && self.seen[next] != self.stamp {
                    self.seen[next] = self.stamp;
                    self.pending.push(next);
                }
            }
        }
        if self.cached.len() < 4096 {
            self.cached.insert((from, to), result);
        }
        result
    }
}
