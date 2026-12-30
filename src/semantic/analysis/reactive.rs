//! What each reaction reads, and cycles between derivations.
use super::borrow::{Overlap, identity, overlap};
use super::*;
use crate::semantic::graph::strongly_connected;

/// What a reaction observes.
#[derive(Default)]
struct Sources {
    reads: Vec<AccessId>,
    /// Component presence, on one row or, without one, on any entity.
    members: Vec<(DeclId, Option<EntityIdentity>)>,
    states: Vec<DeclId>,
    /// A scan that any entity can match.
    entities: bool,
}

impl Sources {
    fn read(&mut self, access: AccessId, path: &AccessPath) {
        self.reads.push(access);
        if let AccessRoot::Data { data, source, .. } = path.root {
            self.members.push((data, Some(source)));
        }
    }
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
            if self.hir.declarations[declaration.index()]
                .result
                .is_some_and(|ty| ty == Type::Unit || self.hir.owns_buffer(ty))
                || matches!(calculation, Calculation::Field(field) if self.hir.fields[field.index()].ty == Type::Unit)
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
                    // Whether a component is there says nothing of its buffers.
                    EffectKind::Access(access, AccessMode::Read)
                        if self.is_buffer_access(access) =>
                    {
                        if self.is_global_access(access) {
                            // Any write to the table calculates again.
                            self.out.dependencies.push(Dependency {
                                calculation,
                                effect: id,
                                dynamic: false,
                            });
                            continue;
                        }
                        self.diagnostics.push(self.witness(
                            Diagnostic::new(
                                "E325",
                                effect.span,
                                "a derivation tracks only the buffers of globals and groups",
                            ),
                            id,
                        ));
                        None
                    }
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

        for owner in 0..count {
            if self.hir.declarations[owner].condition.is_some() {
                self.reaction(DeclId::from_index(owner));
            }
        }
    }

    /// Records what a reaction observes and rejects effects that can change it,
    /// including those of the handlers and hooks it can trigger.
    fn reaction(&mut self, consumer: DeclId) {
        let owner = consumer.index();
        let observed: Vec<_> = self.summaries[owner]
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
        if observed.is_empty() {
            return;
        }
        let mut effects = self.summaries[owner].effects.to_vec();
        self.publication_effects(owner, &mut effects);
        for (access, site) in observed {
            self.out.subscriptions.push(Subscription {
                consumer,
                access,
                site,
            });
            let sources = self.sources(access);
            if let Some(&effect) = effects.iter().find(|&&id| self.changes(id, &sources)) {
                self.feedback(site, effect);
            }
        }
    }

    fn changes(&self, effect: EffectId, sources: &Sources) -> bool {
        let effect = self.out.effects[effect.index()];
        let structure = match effect.kind {
            EffectKind::Access(written, AccessMode::Write) => {
                let written = &self.out.accesses[written.index()];
                return sources.reads.iter().any(|read| {
                    overlap(written, &self.out.accesses[read.index()]) != Overlap::Disjoint
                });
            }
            EffectKind::Transition(state, _) => return sources.states.contains(&state),
            EffectKind::Structure(structure) => structure,
            _ => return false,
        };
        let reaches = |entity, source: Option<EntityIdentity>| {
            source.is_none_or(|source| identity(entity, source) != Overlap::Disjoint)
        };
        match structure {
            Structural::Add(key) | Structural::Remove(key) => {
                let AccessRoot::Data { data, source, .. } = self.out.accesses[key.index()].root
                else {
                    return false;
                };
                let mut members = sources.members.iter();
                members.any(|&(member, row)| member == data && reaches(source, row))
            }
            Structural::Despawn(entity) => {
                sources.entities || sources.members.iter().any(|&(_, row)| reaches(entity, row))
            }
            // A new entity is not one of the rows already observed: only a scan finds it.
            Structural::Reserve(prefab) => {
                sources.entities
                    || sources.members.iter().any(|&(member, row)| {
                        row.is_none() && self.hir.spawns_component(prefab, effect.site, member)
                    })
            }
        }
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

    /// Everything an observed path is computed from, through derivations.
    fn sources(&mut self, access: AccessId) -> Sources {
        let mut sources = Sources::default();
        sources.read(access, &self.out.accesses[access.index()]);
        let mut targets = Vec::new();
        let mut pending = Vec::new();
        let mut seen = HashSet::new();
        let path = &self.out.accesses[access.index()];
        self.calculations(path, &mut targets);
        pending.extend(targets.drain(..).map(|target| (target, row(path))));
        while let Some((calculation, source)) = pending.pop() {
            if !seen.insert((calculation, source)) {
                continue;
            }
            let (owner, index) = match calculation {
                Calculation::Field(field) => (
                    self.hir.fields[field.index()].owner,
                    self.hir.declarations.len() + field.index(),
                ),
                Calculation::Global(id) | Calculation::Membership(id) => (id, id.index()),
            };
            let declaration = &self.hir.declarations[owner.index()];
            let own_query = declaration.query;
            let local = slice(&self.hir.local_lists, declaration.row_locals.clone())
                .first()
                .copied();
            for i in 0..self.summaries[index].effects.len() {
                let effect = self.summaries[index].effects[i];
                match self.out.effects[effect.index()].kind {
                    EffectKind::Access(
                        access,
                        mode @ (AccessMode::Read | AccessMode::Presence),
                    ) => {
                        let access = self.bind_row(access, local, source);
                        let path = &self.out.accesses[access.index()];
                        if mode == AccessMode::Read {
                            sources.read(access, path);
                        } else if let AccessRoot::Data { data, source, .. } = path.root {
                            sources.members.push((data, Some(source)));
                        }
                        self.calculations(path, &mut targets);
                        pending.extend(targets.drain(..).map(|target| (target, row(path))));
                    }
                    EffectKind::Scan(query) => {
                        let source = source.filter(|_| own_query == Some(query));
                        let mut entities = source.is_none();
                        for term in self.terms(query) {
                            let data = match term.selector {
                                Match::Component(data) => data,
                                Match::Pair { relation, .. } => relation,
                                Match::Source => continue,
                            };
                            sources.members.push((data, source));
                            if term.filter == Filter::Required {
                                entities = false;
                            }
                            if term.filter != Filter::Optional
                                && matches!(self.kind(data), DeclarationKind::Projection)
                            {
                                pending.push((Calculation::Membership(data), source));
                            }
                        }
                        sources.entities |= entities;
                    }
                    EffectKind::State(state) => sources.states.push(state),
                    _ => {}
                }
            }
        }
        sources
    }

    /// Replaces a projection's own row by the row it is read from.
    fn bind_row(
        &mut self,
        access: AccessId,
        local: Option<LocalId>,
        source: Option<EntityIdentity>,
    ) -> AccessId {
        let path = &self.out.accesses[access.index()];
        let (
            Some(source),
            Some(local),
            AccessRoot::Data {
                data,
                source: EntityIdentity::Row(row),
                target,
                query,
            },
        ) = (source, local, path.root)
        else {
            return access;
        };
        if local != row {
            return access;
        }
        let root = AccessRoot::Data {
            data,
            source,
            target,
            query,
        };
        let fields = path.fields.clone();
        self.intern(AccessPath { root, fields })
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
