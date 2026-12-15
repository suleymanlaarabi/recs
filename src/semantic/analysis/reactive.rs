use super::borrow::{Overlap, overlap};
use super::*;
use crate::semantic::graph::strongly_connected;

#[derive(Clone, Copy)]
pub(super) struct Observed {
    pub access: AccessId,
    pub mode: AccessMode,
    pub effect: EffectId,
    pub origin: EffectId,
    pub dynamic: bool,
    pub deferred: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Signal {
    Membership(DeclId),
    State(DeclId),
    EntityMembership,
}

impl Pass<'_> {
    pub(super) fn reactive(&mut self) {
        let count = self.hir.declarations.len();
        let mut computations = Vec::new();
        for (index, declaration) in self.hir.declarations.iter().enumerate() {
            let id = DeclId::from_index(index);
            match self.kind(id) {
                DeclarationKind::Derive => computations.push((Calculation::Global(id), index)),
                DeclarationKind::Projection => {
                    computations.push((Calculation::Membership(id), index));
                    computations.extend(
                        declaration.fields.clone().map(|field| {
                            (Calculation::Field(FieldId(field)), count + field as usize)
                        }),
                    );
                }
                _ => {}
            }
        }
        let ids: HashMap<_, _> = computations
            .iter()
            .enumerate()
            .map(|(i, &(id, _))| (id, i))
            .collect();
        let mut edges = Vec::new();
        let mut targets = Vec::new();
        for &(calculation, owner) in &computations {
            let declaration = match calculation {
                Calculation::Global(id) | Calculation::Membership(id) => id,
                Calculation::Field(field) => self.hir.fields[field.index()].owner,
            };
            if matches!(
                self.hir.declarations[declaration.index()].result,
                Some(Type::Unit)
            ) || matches!(calculation, Calculation::Field(field) if self.hir.fields[field.index()].ty == Type::Unit)
            {
                self.diagnostics.push(Diagnostic::new(
                    "E325",
                    self.span(Site::Declaration(declaration)),
                    "a derivation result must be owned and comparable",
                ));
            }
            for &id in &self.summaries[owner].effects {
                let effect = self.out.effects[id.index()];
                let dependency = match effect.kind {
                    EffectKind::Access(access, AccessMode::Read | AccessMode::Presence) => {
                        let path = &self.out.accesses[access.index()];
                        self.calculations(path, &mut targets);
                        if matches!(effect.kind, EffectKind::Access(_, AccessMode::Presence)) {
                            targets.retain(|target| matches!(target, Calculation::Membership(_)));
                        }
                        Some(effect.conditional || dynamic_path(path))
                    }
                    EffectKind::Scan(query) => {
                        for term in self.terms(query) {
                            if term.filter != Filter::Optional
                                && let Match::Component(data) = term.selector
                                && matches!(self.kind(data), DeclarationKind::Projection)
                            {
                                targets.push(Calculation::Membership(data));
                            }
                        }
                        Some(effect.conditional)
                    }
                    EffectKind::State(_) | EffectKind::Time { elapsed: false } => Some(false),
                    EffectKind::Check(_) | EffectKind::Acquire(_, AccessMode::Read, _) => None,
                    _ => {
                        self.diagnostics.push(
                            self.witness(
                                Diagnostic::new(
                                    "E325",
                                    effect.span,
                                    "a derivation cannot perform this effect",
                                )
                                .note(
                                    self.span(Site::Declaration(declaration)),
                                    "derivation declared here",
                                ),
                                id,
                            ),
                        );
                        None
                    }
                };
                if let Some(dynamic) = dependency {
                    self.out.dependencies.push(Dependency {
                        calculation,
                        effect: id,
                        dynamic,
                    });
                    for target in targets.drain(..) {
                        edges.push((ids[&calculation], ids[&target], id, dynamic));
                    }
                }
            }
        }
        self.derivation_cycles(&computations, &edges);

        for (owner, declaration) in self.hir.declarations.iter().enumerate() {
            if declaration.condition.is_none() {
                continue;
            }
            let consumer = DeclId::from_index(owner);
            let sources: Vec<_> = self.summaries[owner]
                .direct
                .iter()
                .filter_map(|&id| {
                    let effect = self.out.effects[id.index()];
                    match (effect.kind, effect.site) {
                        (EffectKind::Observe(access), Site::Value(site)) => Some((access, site)),
                        _ => None,
                    }
                })
                .collect();
            if sources.is_empty() {
                continue;
            }
            let mut writes = Vec::new();
            let mut structures = Vec::new();
            let mut transitions = Vec::new();
            let mut observed = Vec::new();
            let mut signals = Vec::new();
            let mut published = Vec::new();
            self.publication_effects(owner, true, &mut published);
            for (&effect, deferred) in self.summaries[owner]
                .effects
                .iter()
                .map(|id| (id, false))
                .chain(published.iter().map(|id| (id, true)))
            {
                match self.out.effects[effect.index()].kind {
                    EffectKind::Access(access, AccessMode::Write) => {
                        writes.push((access, effect, deferred))
                    }
                    EffectKind::Structure(structure) => structures.push(structure),
                    EffectKind::Transition(state, _) => transitions.push(state),
                    _ => {}
                }
            }
            for (access, source) in sources {
                self.out.subscriptions.push(Subscription {
                    consumer,
                    access,
                    site: source,
                });
                observed.clear();
                signals.clear();
                self.expand_observed(access, &mut observed, &mut signals);
                let reads = observed
                    .iter()
                    .map(|&(path, uncertain, _)| (path, uncertain))
                    .chain(std::iter::once((access, false)));
                let mut dynamic = false;
                for &(written, witness, deferred) in &writes {
                    for (read, uncertain) in reads.clone() {
                        match overlap(
                            &self.out.accesses[written.index()],
                            &self.out.accesses[read.index()],
                        ) {
                            Overlap::Same if !uncertain && !deferred => {
                                self.feedback(source, witness)
                            }
                            Overlap::Same | Overlap::Dynamic => dynamic = true,
                            _ => {}
                        }
                    }
                }
                for &structure in &structures {
                    let affects = |data| match structure {
                        Structural::Add(key) | Structural::Remove(key) => {
                            matches!(self.out.accesses[key.index()].root, AccessRoot::Data { data: key, .. } if data == key)
                        }
                        Structural::Reserve(_) | Structural::Despawn(_) => true,
                    };
                    dynamic |= signals.iter().any(|signal| match signal {
                        Signal::Membership(data) => affects(*data),
                        Signal::EntityMembership => {
                            matches!(structure, Structural::Reserve(_) | Structural::Despawn(_))
                        }
                        Signal::State(_) => false,
                    }) || reads.clone().any(|(path, _)| {
                        matches!(self.out.accesses[path.index()].root,
                            AccessRoot::Data { data, .. } if affects(data))
                    });
                }
                dynamic |= transitions
                    .iter()
                    .any(|state| signals.contains(&Signal::State(*state)));
                if dynamic {
                    self.out.dynamic_feedback.push(consumer);
                }
            }
        }
        self.out.dynamic_feedback.dedup();
    }

    #[cold]
    fn feedback(&mut self, source: ValueId, effect: EffectId) {
        self.diagnostics.push(
            self.witness(
                Diagnostic::new(
                    "E327",
                    self.out.effects[effect.index()].span,
                    "reaction can write one of its own sources",
                )
                .note(self.span(Site::Value(source)), "source observed here"),
                effect,
            ),
        );
    }

    fn calculations(&self, path: &AccessPath, out: &mut Vec<Calculation>) {
        match path.root {
            AccessRoot::Global(id) if matches!(self.kind(id), DeclarationKind::Derive) => {
                out.push(Calculation::Global(id));
            }
            AccessRoot::Data { data, .. }
                if matches!(self.kind(data), DeclarationKind::Projection) =>
            {
                out.push(Calculation::Membership(data));
                if let Some(&field) = path.fields.first() {
                    out.push(Calculation::Field(field));
                } else {
                    out.extend(
                        self.hir.declarations[data.index()]
                            .fields
                            .clone()
                            .map(|field| Calculation::Field(FieldId(field))),
                    );
                }
            }
            _ => {}
        }
    }

    fn derivation_cycles(
        &mut self,
        computations: &[(Calculation, usize)],
        edges: &[(usize, usize, EffectId, bool)],
    ) {
        let count = computations.len();
        if edges.iter().any(|edge| edge.3) {
            let groups = strongly_connected(count, edges.iter().map(|edge| (edge.0, edge.1)));
            let mut dynamic = vec![false; count];
            for &(from, to, _, uncertain) in edges {
                if uncertain && groups[from] == groups[to] {
                    dynamic[groups[from]] = true;
                }
            }
            self.out.dynamic_cycles.extend(
                computations
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &(calculation, _))| dynamic[groups[i]].then_some(calculation)),
            );
        }
        let adj = Edges::from_pairs(
            count,
            edges
                .iter()
                .enumerate()
                .filter(|(_, edge)| !edge.3)
                .map(|(i, edge)| (edge.0, i)),
        );
        let mut status = vec![0; count];
        let mut active = Vec::new();
        for root in 0..count {
            if status[root] != 0 {
                continue;
            }
            status[root] = 1;
            active.push((root, adj.at(root).iter(), None::<usize>));
            while let Some((node, next, _)) = active.last_mut() {
                let Some(&edge) = next.next() else {
                    status[*node] = 2;
                    active.pop();
                    continue;
                };
                let (_, to, effect, _) = edges[edge];
                match status[to] {
                    0 => {
                        status[to] = 1;
                        active.push((to, adj.at(to).iter(), Some(edge)));
                    }
                    1 => {
                        let path = active.iter().rev().take_while(|&&(node, _, _)| node != to);
                        let mut diagnostic = self.witness(
                            Diagnostic::new(
                                "E326",
                                self.out.effects[effect.index()].span,
                                "cyclic derivation dependency",
                            ),
                            effect,
                        );
                        for &(_, _, incoming) in path {
                            let effect = edges[incoming.unwrap()].2;
                            diagnostic = self.witness(
                                diagnostic.note(
                                    self.out.effects[effect.index()].span,
                                    "dependency on the cycle",
                                ),
                                effect,
                            );
                        }
                        self.diagnostics.push(diagnostic);
                    }
                    _ => {}
                }
            }
        }
    }

    pub(super) fn observed(
        &mut self,
        owner: usize,
        publication: &[EffectId],
        out: &mut Vec<Observed>,
        dependencies: &mut Vec<(Signal, EffectId, bool)>,
    ) {
        let mut expanded = Vec::new();
        let mut signals = Vec::new();
        let direct = self.summaries[owner].effects.len();
        for index in 0..direct + publication.len() {
            let deferred = index >= direct;
            let effect = if deferred {
                publication[index - direct]
            } else {
                self.summaries[owner].effects[index]
            };
            let (access, mode) = match self.out.effects[effect.index()].kind {
                EffectKind::Access(access, mode) => (access, mode),
                EffectKind::Observe(access) => (access, AccessMode::Read),
                _ => continue,
            };
            out.push(Observed {
                access,
                mode,
                effect,
                origin: effect,
                dynamic: dynamic_path(&self.out.accesses[access.index()]),
                deferred,
            });
            if mode == AccessMode::Read {
                self.expand_observed(access, &mut expanded, &mut signals);
                out.extend(
                    expanded
                        .drain(..)
                        .map(|(access, dynamic, origin)| Observed {
                            access,
                            mode,
                            effect,
                            origin,
                            dynamic,
                            deferred,
                        }),
                );
                dependencies.extend(signals.drain(..).map(|signal| (signal, effect, deferred)));
            }
        }
    }

    fn expand_observed(
        &mut self,
        access: AccessId,
        reads: &mut Vec<(AccessId, bool, EffectId)>,
        signals: &mut Vec<Signal>,
    ) {
        let path = &self.out.accesses[access.index()];
        let mut targets = Vec::new();
        self.calculations(path, &mut targets);
        if targets.is_empty() {
            return;
        }
        let mut pending = Vec::new();
        let mut seen = HashSet::new();
        pending.extend(
            targets
                .drain(..)
                .map(|calculation| (calculation, row(path), dynamic_path(path))),
        );
        while let Some((calculation, source, dynamic)) = pending.pop() {
            if !seen.insert((calculation, source, dynamic)) {
                continue;
            }
            let (owner, index) = match calculation {
                Calculation::Field(field) => (
                    self.hir.fields[field.index()].owner,
                    self.hir.declarations.len() + field.index(),
                ),
                Calculation::Global(id) | Calculation::Membership(id) => (id, id.index()),
            };
            let decl = &self.hir.declarations[owner.index()];
            let local = slice(&self.hir.local_lists, decl.row_locals.clone())
                .first()
                .copied();
            for i in 0..self.summaries[index].effects.len() {
                let effect = self.summaries[index].effects[i];
                match self.out.effects[effect.index()].kind {
                    EffectKind::Access(access, AccessMode::Read | AccessMode::Presence) => {
                        let path = &self.out.accesses[access.index()];
                        let access = if let (
                            Some(source),
                            Some(local),
                            AccessRoot::Data {
                                data,
                                source: EntityIdentity::Row(row),
                                target,
                                query,
                            },
                        ) = (source, local, path.root)
                            && local == row
                        {
                            self.intern(AccessPath {
                                root: AccessRoot::Data {
                                    data,
                                    source,
                                    target,
                                    query,
                                },
                                fields: path.fields.clone(),
                            })
                        } else {
                            access
                        };
                        let path = &self.out.accesses[access.index()];
                        let uncertain = dynamic
                            || dynamic_path(path)
                            || self.out.effects[effect.index()].conditional;
                        if matches!(
                            self.out.effects[effect.index()].kind,
                            EffectKind::Access(_, AccessMode::Read)
                        ) {
                            reads.push((access, uncertain, effect));
                        } else if let AccessRoot::Data { data, .. } = path.root {
                            signals.push(Signal::Membership(data));
                        }
                        self.calculations(path, &mut targets);
                        pending.extend(
                            targets
                                .drain(..)
                                .map(|calculation| (calculation, row(path), uncertain)),
                        );
                    }
                    EffectKind::Scan(query) => {
                        if self.terms(query).iter().all(|term| {
                            matches!(term.selector, Match::Source)
                                || matches!(term.filter, Filter::Optional | Filter::Excluded)
                        }) {
                            signals.push(Signal::EntityMembership);
                        }
                        for term in self.terms(query) {
                            match term.selector {
                                Match::Component(data) => {
                                    signals.push(Signal::Membership(data));
                                    if term.filter != Filter::Optional
                                        && matches!(self.kind(data), DeclarationKind::Projection)
                                    {
                                        pending.push((
                                            Calculation::Membership(data),
                                            source,
                                            dynamic,
                                        ));
                                    }
                                }
                                Match::Pair { relation, .. } => {
                                    signals.push(Signal::Membership(relation))
                                }
                                Match::Source => {}
                            }
                        }
                    }
                    EffectKind::State(state) => signals.push(Signal::State(state)),
                    _ => {}
                }
            }
        }
    }
}

fn row(path: &AccessPath) -> Option<EntityIdentity> {
    if let AccessRoot::Data { source, .. } = path.root {
        Some(source)
    } else {
        None
    }
}

fn dynamic_path(path: &AccessPath) -> bool {
    let unknown = |value| {
        !matches!(
            value,
            EntityIdentity::Static(_) | EntityIdentity::Row(_) | EntityIdentity::AnyRow
        )
    };
    match path.root {
        AccessRoot::Data { source, target, .. } => unknown(source) || target.is_some_and(unknown),
        AccessRoot::Parameter(_) => true,
        _ => false,
    }
}
