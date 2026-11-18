//! Bind effect routes once, using the resource and field paths from verified HIR.
use super::{Publication, PublicationId, Schedule, WorkId};
use crate::ir::{
    AccessId, AccessMode, AccessRoot, Analysis, Calculation, EffectId, EffectKind, Hir, Match,
    Operation, Site, StaticKey, Structural,
};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::native) enum Consumer {
    Work(PublicationId),
    Calculate(Calculation),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::native) struct Route {
    pub effect: EffectId,
    pub consumer: Consumer,
}

#[derive(Clone, Copy)]
struct Observer {
    access: Option<AccessId>,
    consumer: Consumer,
}

#[derive(Default)]
struct Index {
    data: HashMap<DeclId, Vec<Observer>>,
    globals: HashMap<DeclId, Vec<Observer>>,
    states: HashMap<DeclId, Vec<Consumer>>,
    events: HashMap<DeclId, Vec<Consumer>>,
    hooks: HashMap<DeclId, Vec<(Option<u32>, Consumer)>>,
}

pub(super) fn bind(hir: &Hir, schedule: &Schedule<'_>, points: &mut [Publication]) -> Vec<Route> {
    let facts = &hir.analysis;
    let mut index = Index::default();
    let work = |id| schedule.publication(WorkId(id)).map(Consumer::Work);
    for &(event, id) in &facts.event_routes {
        if let Some(work) = work(id) {
            index.events.entry(event).or_default().push(work);
        }
    }
    for &(state, id) in &facts.state_consumers {
        if let Some(work) = work(id) {
            index.states.entry(state).or_default().push(work);
        }
    }
    for hook in &facts.hook_routes {
        if let Some(work) = work(hook.hook) {
            // Exit hooks depend on the state at publication. Entry hooks have a fixed destination.
            index
                .hooks
                .entry(hook.state)
                .or_default()
                .push((hook.entering.then_some(hook.variant), work));
        }
    }
    for sub in &facts.subscriptions {
        if let Some(work) = work(sub.consumer) {
            index.observe(facts, sub.access, work);
        }
    }
    for dep in &facts.dependencies {
        if let EffectKind::Access(access, _) = facts.effects[dep.effect.index()].kind {
            index.observe(facts, access, Consumer::Calculate(dep.calculation));
        }
    }
    for &(id, query) in &facts.changed_consumers {
        let Some(work) = work(id) else { continue };
        for term in hir.queries[query.index()].terms.clone() {
            let term = hir.terms[term as usize];
            if term.filter == Filter::Changed {
                let resource = match term.selector {
                    Match::Component(data) | Match::Pair { relation: data, .. } => data,
                    Match::Source => continue,
                };
                index.data.entry(resource).or_default().push(Observer {
                    access: None,
                    consumer: work,
                });
            }
        }
    }
    if index.data.is_empty()
        && index.globals.is_empty()
        && index.states.is_empty()
        && index.events.is_empty()
        && index.hooks.is_empty()
    {
        return Vec::new();
    }
    let mut routes = Vec::new();
    let mut seen = HashSet::new();
    // Keep whole-world routes deterministic even when several data types share consumers.
    let mut all_data: Vec<_> = index.data.iter().collect();
    all_data.sort_unstable_by_key(|(key, _)| key.index());
    for point in points {
        let start = routes.len();
        let effects = facts.bodies[point.producer.0.index()].effects.clone();
        for raw in effects {
            let id = facts.effect_lists[raw as usize];
            let effect = facts.effects[id.index()];
            seen.clear();
            let mut push = |consumer| {
                if seen.insert(consumer) {
                    routes.push(Route {
                        effect: id,
                        consumer,
                    });
                }
            };
            match effect.kind {
                EffectKind::Emit(event) => {
                    push_all(index.events.get(&event), &mut push);
                }
                EffectKind::Transition(state, variant) => {
                    push_all(index.states.get(&state), &mut push);
                    if let Some(hooks) = index.hooks.get(&state) {
                        for &(destination, consumer) in hooks {
                            if destination.is_none_or(|target| target == variant) {
                                push(consumer);
                            }
                        }
                    }
                }
                EffectKind::Access(access, AccessMode::Write) => {
                    let path = &facts.accesses[access.index()];
                    if let Some(observers) = index.observers(path.root) {
                        for observer in observers {
                            if observer.access.is_none_or(|other| {
                                let other = &facts.accesses[other.index()].fields;
                                path.fields.starts_with(other) || other.starts_with(&path.fields)
                            }) {
                                push(observer.consumer);
                            }
                        }
                    }
                }
                EffectKind::Structure(Structural::Add(access) | Structural::Remove(access)) => {
                    let path = &facts.accesses[access.index()];
                    index.route_data(path.root.resource(), &mut push);
                }
                EffectKind::Structure(Structural::Reserve(prefab)) => {
                    for raw in hir.declarations[prefab.index()].initial_entries.clone() {
                        let (StaticKey::Component(key) | StaticKey::Pair(key, _)) =
                            hir.initial_entries[raw as usize].key;
                        index.route_data(Some(key), &mut push);
                    }
                    if let Site::Value(value) = effect.site
                        && let Operation::Spawn(_, ref overrides) =
                            hir.values[value.index()].operation
                    {
                        for raw in overrides.clone() {
                            let key = match hir.entries[raw as usize].key {
                                crate::ir::Key::Component(key)
                                | crate::ir::Key::Pair { relation: key, .. } => key,
                            };
                            index.route_data(Some(key), &mut push);
                        }
                    }
                }
                EffectKind::Structure(Structural::Despawn(_)) => {
                    for (_, observers) in &all_data {
                        for observer in *observers {
                            push(observer.consumer);
                        }
                    }
                }
                _ => {}
            }
        }
        point.routes = start..routes.len();
    }
    routes
}

fn push_all(clients: Option<&Vec<Consumer>>, push: &mut impl FnMut(Consumer)) {
    if let Some(clients) = clients {
        clients.iter().copied().for_each(push);
    }
}

impl Index {
    fn observe(&mut self, facts: &Analysis, access: AccessId, consumer: Consumer) {
        let observers = match facts.accesses[access.index()].root {
            AccessRoot::Global(id) => self.globals.entry(id).or_default(),
            AccessRoot::Data { data, .. } => self.data.entry(data).or_default(),
            _ => return,
        };
        observers.push(Observer {
            access: Some(access),
            consumer,
        });
    }

    fn observers(&self, root: AccessRoot) -> Option<&[Observer]> {
        let result = match root {
            AccessRoot::Global(id) => self.globals.get(&id),
            AccessRoot::Data { data, .. } => self.data.get(&data),
            _ => None,
        };
        result.map(Vec::as_slice)
    }

    fn route_data(&self, key: Option<DeclId>, push: &mut impl FnMut(Consumer)) {
        if let Some(observers) = key.and_then(|key| self.data.get(&key)) {
            observers
                .iter()
                .for_each(|observer| push(observer.consumer));
        }
    }
}
