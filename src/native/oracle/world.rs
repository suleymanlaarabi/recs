use super::{Address, Binding, Fault, Machine, Result, Root, Value, prepared};
use crate::ir::{BindingKind, DeclarationKind, Hir, Key, Match, Origin, QueryId, Site, StaticKey};
use crate::source::Span;
use crate::syntax::ast::{DeclId, Filter};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(in crate::native) struct Handle(pub u64);

impl Handle {
    fn new(index: u32, generation: u32) -> Self {
        Self(u64::from(generation) << 32 | u64::from(index))
    }

    fn index(self) -> usize {
        self.0 as u32 as usize
    }

    fn generation(self) -> u32 {
        (self.0 >> 32) as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::native) enum State {
    Reserved(u32),
    Live(u32),
    Free(u32),
    Retired,
}

pub(in crate::native) struct Handles {
    named: Vec<Option<Handle>>,
    pub states: Vec<State>,
    reusable: Vec<usize>,
}

impl Handles {
    pub fn initial(hir: &Hir) -> Self {
        let mut states = Vec::new();
        let named = hir
            .declaration_info
            .iter()
            .map(|info| {
                if matches!(info.kind, DeclarationKind::Entity) {
                    let handle = Handle::new(states.len() as u32, 1);
                    states.push(State::Live(1));
                    Some(handle)
                } else {
                    None
                }
            })
            .collect();
        Self {
            named,
            states,
            reusable: Vec::new(),
        }
    }

    pub fn named(&self, entity: DeclId) -> Handle {
        self.named[entity.index()].unwrap()
    }

    fn reserve(&mut self) -> Handle {
        if let Some(index) = self.reusable.pop() {
            let State::Free(generation) = self.states[index] else {
                unreachable!()
            };
            self.states[index] = State::Reserved(generation);
            Handle::new(index as u32, generation)
        } else {
            let index = self.states.len();
            self.states.push(State::Reserved(1));
            Handle::new(index as u32, 1)
        }
    }

    fn retire(&mut self, handle: Handle) {
        let index = handle.index();
        assert_eq!(self.states[index], State::Live(handle.generation()));
        if let Some(next) = handle.generation().checked_add(1) {
            self.states[index] = State::Free(next);
            self.reusable.push(index);
        } else {
            self.states[index] = State::Retired;
        }
    }
}

pub(super) type Entries = HashMap<DeclId, Option<Value>>;
pub(super) type Entities = HashMap<Handle, Entries>;

pub(super) fn initial(hir: &Hir, handles: &Handles) -> Entities {
    handles
        .named
        .iter()
        .enumerate()
        .filter_map(|(index, handle)| {
            handle.map(|handle| (handle, template(hir, handles, DeclId::from_index(index))))
        })
        .collect()
}

fn template(hir: &Hir, handles: &Handles, id: DeclId) -> Entries {
    hir.declarations[id.index()]
        .initial_entries
        .clone()
        .filter_map(|index| {
            let entry = hir.initial_entries[index as usize];
            match entry.key {
                StaticKey::Component(key) => {
                    Some((key, entry.value.map(|id| prepared(hir, handles, id))))
                }
                StaticKey::Pair(..) => None,
            }
        })
        .collect()
}

type Targets = HashMap<(DeclId, Handle), Option<Value>>;
pub(super) type Pair = (Handle, DeclId, Handle);
pub(super) type Pairs = HashMap<Pair, Option<Value>>;

fn pair_template(hir: &Hir, handles: &Handles, id: DeclId) -> Targets {
    hir.declarations[id.index()]
        .initial_entries
        .clone()
        .filter_map(|index| {
            let entry = hir.initial_entries[index as usize];
            match entry.key {
                StaticKey::Pair(relation, target) => Some((
                    (relation, handles.named(target)),
                    Some(entry.value.map_or_else(
                        || Value::Record(relation, Vec::new()),
                        |id| prepared(hir, handles, id),
                    )),
                )),
                StaticKey::Component(_) => None,
            }
        })
        .collect()
}

pub(super) fn initial_pairs(hir: &Hir, handles: &Handles) -> Pairs {
    handles
        .named
        .iter()
        .enumerate()
        .filter_map(|(id, handle)| handle.map(|source| (id, source)))
        .flat_map(|(id, source)| {
            pair_template(hir, handles, DeclId::from_index(id))
                .into_iter()
                .map(move |((relation, target), value)| ((source, relation, target), value))
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(super) enum EntryKey {
    Component(DeclId),
    Pair(DeclId, Handle),
}

impl EntryKey {
    pub(super) fn root(self, source: Handle) -> Root {
        match self {
            Self::Component(key) => Root::Data(source, key),
            Self::Pair(key, target) => Root::Pair((source, key, target)),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum MembershipChange<'a> {
    Spawn(&'a Targets),
    Despawn(Handle),
    Component(DeclId, bool),
    Pair(DeclId, Option<Handle>, Option<Handle>),
}

pub(super) enum Command {
    Spawn(Handle, Entries, Targets, Span),
    Add(Handle, EntryKey, Option<Value>, Span),
    Remove(Handle, EntryKey, Span),
    Despawn(Handle, Span),
}

impl Machine<'_> {
    pub(super) fn key(&mut self, key: Key) -> Result<EntryKey> {
        Ok(match key {
            Key::Component(component) => EntryKey::Component(component),
            Key::Pair { relation, target } => {
                EntryKey::Pair(relation, self.value(target)?.entity())
            }
        })
    }

    pub(super) fn existing(&self, entity: Handle, key: EntryKey) -> Option<Root> {
        match key {
            EntryKey::Component(key) => (self.entities.get(&entity)?.contains_key(&key)
                || self.projections.contains(entity, key))
            .then_some(Root::Data(entity, key)),
            EntryKey::Pair(relation, target) => {
                let pair = (entity, relation, target);
                self.pairs.contains_key(&pair).then_some(Root::Pair(pair))
            }
        }
    }

    pub fn spawn(
        &mut self,
        prefab: Option<DeclId>,
        overrides: Range<u32>,
        span: Span,
    ) -> Result<Value> {
        let mut values =
            prefab.map_or_else(Entries::new, |id| template(self.hir, &self.handles, id));
        let mut pairs = prefab.map_or_else(Targets::new, |id| {
            pair_template(self.hir, &self.handles, id)
        });
        for index in overrides {
            let entry = self.hir.entries[index as usize];
            let key = self.key(entry.key)?;
            let value = entry.value.map(|value| self.value(value)).transpose()?;
            match key {
                EntryKey::Component(key) => {
                    values.insert(key, value);
                }
                EntryKey::Pair(relation, target) => {
                    pairs.insert(
                        (relation, target),
                        Some(value.unwrap_or_else(|| Value::Record(relation, Vec::new()))),
                    );
                }
            }
        }
        let handle = self.handles.reserve();
        self.queue_command(Command::Spawn(handle, values, pairs, span));
        Ok(Value::Entity(handle))
    }

    pub(super) fn queue_command(&mut self, command: Command) {
        let rows = self.current_feedback_rows().to_vec();
        self.commands.push((rows, command));
    }

    pub fn publish_commands(&mut self) -> Result<()> {
        let structural = !self.commands.is_empty();
        for (row, command) in std::mem::take(&mut self.commands) {
            let row = row.as_slice();
            let deleted = |span| Fault { code: "N106", span };
            match command {
                Command::Spawn(handle, entries, pairs, span) => {
                    if pairs
                        .keys()
                        .any(|&(_, target)| !self.entities.contains_key(&target))
                    {
                        return Err(deleted(span));
                    }
                    let mut seen = HashSet::new();
                    for &(relation, _) in pairs.keys() {
                        if matches!(
                            self.hir.declaration_info[relation.index()].kind,
                            DeclarationKind::Relation {
                                exclusive: true,
                                ..
                            }
                        ) && !seen.insert(relation)
                        {
                            return Err(Fault { code: "N109", span });
                        }
                    }
                    self.check_composition_feedback(
                        row,
                        handle,
                        &entries,
                        MembershipChange::Spawn(&pairs),
                        span,
                    )?;
                    let state = &mut self.handles.states[handle.index()];
                    assert_eq!(*state, State::Reserved(handle.generation()));
                    for &key in entries.keys() {
                        self.host.touch_structure(Root::Data(handle, key));
                    }
                    for &(relation, target) in pairs.keys() {
                        self.host
                            .touch_structure(Root::Pair((handle, relation, target)));
                    }
                    assert!(self.entities.insert(handle, entries).is_none());
                    *state = State::Live(handle.generation());
                    self.pairs.extend(
                        pairs
                            .into_iter()
                            .map(|((relation, target), value)| ((handle, relation, target), value)),
                    );
                }
                Command::Add(handle, EntryKey::Component(key), value, span) => {
                    let writes_value = value.is_some();
                    let entries = self.entities.get(&handle).ok_or_else(|| deleted(span))?;
                    self.check_composition_feedback(
                        row,
                        handle,
                        entries,
                        MembershipChange::Component(key, true),
                        span,
                    )?;
                    if entries.contains_key(&key) {
                        if writes_value {
                            self.check_replacement_feedback(row, Root::Data(handle, key), span)?;
                        }
                    } else {
                        self.check_structural_feedback(
                            row,
                            handle,
                            Some(Root::Data(handle, key)),
                            span,
                        )?;
                    }
                    let previous = self
                        .entities
                        .get_mut(&handle)
                        .ok_or_else(|| deleted(span))?
                        .insert(key, value);
                    if writes_value || previous.is_none() {
                        self.host.touch_structure(Root::Data(handle, key));
                    }
                }
                Command::Remove(handle, EntryKey::Component(key), span) => {
                    let entries = self.entities.get(&handle).ok_or_else(|| deleted(span))?;
                    self.check_composition_feedback(
                        row,
                        handle,
                        entries,
                        MembershipChange::Component(key, false),
                        span,
                    )?;
                    if entries.contains_key(&key) {
                        self.check_structural_feedback(
                            row,
                            handle,
                            Some(Root::Data(handle, key)),
                            span,
                        )?;
                    }
                    self.entities
                        .get_mut(&handle)
                        .ok_or_else(|| deleted(span))?
                        .remove(&key);
                    self.host.remove(Root::Data(handle, key));
                }
                Command::Add(source, EntryKey::Pair(relation, target), value, span) => {
                    if !self.entities.contains_key(&source) || !self.entities.contains_key(&target)
                    {
                        return Err(deleted(span));
                    }
                    let DeclarationKind::Relation { exclusive, acyclic } =
                        self.hir.declaration_info[relation.index()].kind
                    else {
                        unreachable!()
                    };
                    let pair = (source, relation, target);
                    let has_data = !self.hir.declarations[relation.index()].fields.is_empty();
                    if !has_data && self.pairs.contains_key(&pair) {
                        continue;
                    }
                    if acyclic && self.reaches(relation, target, source) {
                        return Err(Fault { code: "N108", span });
                    }
                    if !self.pairs.contains_key(&pair) {
                        let removed = exclusive
                            .then(|| {
                                self.pairs.keys().find_map(|&(from, key, to)| {
                                    (from == source && key == relation).then_some(to)
                                })
                            })
                            .flatten();
                        self.check_composition_feedback(
                            row,
                            source,
                            &self.entities[&source],
                            MembershipChange::Pair(relation, removed, Some(target)),
                            span,
                        )?;
                    }
                    if self.pairs.contains_key(&pair) {
                        self.check_replacement_feedback(row, Root::Pair(pair), span)?;
                    } else {
                        self.check_structural_feedback(row, source, Some(Root::Pair(pair)), span)?;
                    }
                    if exclusive {
                        for &(from, key, to) in self.pairs.keys() {
                            if from == source && key == relation && to != target {
                                self.check_structural_feedback(
                                    row,
                                    source,
                                    Some(Root::Pair((from, key, to))),
                                    span,
                                )?;
                            }
                        }
                        self.pairs.retain(|&pair, _| {
                            if pair.0 == source && pair.1 == relation {
                                self.host.remove(Root::Pair(pair));
                                false
                            } else {
                                true
                            }
                        });
                    }
                    self.pairs.insert(
                        pair,
                        Some(value.unwrap_or_else(|| Value::Record(relation, Vec::new()))),
                    );
                    self.host.touch_structure(Root::Pair(pair));
                }
                Command::Remove(source, EntryKey::Pair(relation, target), span) => {
                    let pair = (source, relation, target);
                    if self.pairs.contains_key(&pair) {
                        self.check_composition_feedback(
                            row,
                            source,
                            &self.entities[&source],
                            MembershipChange::Pair(relation, Some(target), None),
                            span,
                        )?;
                        self.check_structural_feedback(row, source, Some(Root::Pair(pair)), span)?;
                    }
                    self.pairs.remove(&(source, relation, target));
                    self.host.remove(Root::Pair((source, relation, target)));
                }
                Command::Despawn(handle, span) => {
                    if let Some(entries) = self.entities.get(&handle) {
                        self.check_composition_feedback(
                            row,
                            handle,
                            entries,
                            MembershipChange::Despawn(handle),
                            span,
                        )?;
                        for &(source, _, target) in self.pairs.keys() {
                            if target == handle && source != handle {
                                self.check_composition_feedback(
                                    row,
                                    source,
                                    &self.entities[&source],
                                    MembershipChange::Despawn(handle),
                                    span,
                                )?;
                            }
                        }
                        self.check_structural_feedback(row, handle, None, span)?;
                    }
                    if let Some(entries) = self.entities.remove(&handle) {
                        for key in entries.into_keys() {
                            self.host.remove(Root::Data(handle, key));
                        }
                        self.pairs.retain(|&pair, _| {
                            if pair.0 == handle || pair.2 == handle {
                                self.host.remove(Root::Pair(pair));
                                false
                            } else {
                                true
                            }
                        });
                        self.handles.retire(handle);
                    }
                }
            }
        }
        if structural {
            self.refresh_projection_membership();
        }
        Ok(())
    }

    fn reaches(&self, relation: DeclId, start: Handle, goal: Handle) -> bool {
        let mut seen = HashSet::new();
        let mut pending = vec![start];
        while let Some(current) = pending.pop() {
            if current == goal {
                return true;
            }
            if seen.insert(current) {
                pending.extend(self.pairs.keys().filter_map(|&(source, key, target)| {
                    (key == relation && source == current).then_some(target)
                }));
            }
        }
        false
    }
}

#[derive(Clone, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Row {
    pub(super) source: Handle,
    targets: Vec<(u32, Option<Handle>)>,
}

impl Machine<'_> {
    pub(super) fn matching(&self, query: QueryId) -> Vec<Row> {
        let mut matching = Vec::new();
        'source: for (&source, entries) in &self.entities {
            let mut rows = vec![Row {
                source,
                targets: Vec::new(),
            }];
            for index in self.hir.queries[query.index()].terms.clone() {
                let term = self.hir.terms[index as usize];
                match term.selector {
                    Match::Source => {}
                    Match::Component(key) => {
                        let present =
                            entries.contains_key(&key) || self.projections.contains(source, key);
                        if (matches!(term.filter, Filter::Required | Filter::Changed) && !present)
                            || (term.filter == Filter::Excluded && present)
                            || (term.filter == Filter::Changed
                                && !self.host.changed(query, Root::Data(source, key)))
                        {
                            continue 'source;
                        }
                    }
                    Match::Pair { relation, target } => {
                        let fixed = target.map(|target| self.handles.named(target));
                        let targets: Vec<_> = self
                            .pairs
                            .keys()
                            .filter_map(|&(from, key, to)| {
                                (from == source
                                    && key == relation
                                    && fixed.is_none_or(|target| target == to)
                                    && (term.filter != Filter::Changed
                                        || self.host.changed(query, Root::Pair((from, key, to)))))
                                .then_some(to)
                            })
                            .collect();
                        match (term.filter, targets.is_empty()) {
                            (Filter::Required | Filter::Changed, true)
                            | (Filter::Excluded, false) => {
                                continue 'source;
                            }
                            (Filter::Excluded, true) => {}
                            (Filter::Optional, true) => {
                                for row in &mut rows {
                                    row.targets.push((index, None));
                                }
                            }
                            (_, false) => {
                                rows = rows
                                    .into_iter()
                                    .flat_map(|row| {
                                        targets.iter().map(move |&target| {
                                            let mut row = row.clone();
                                            row.targets.push((index, Some(target)));
                                            row
                                        })
                                    })
                                    .collect();
                            }
                        }
                    }
                }
            }
            matching.extend(rows);
        }
        matching.sort_unstable();
        matching
    }

    pub(super) fn bind_row(
        &mut self,
        site: Site,
        query: QueryId,
        locals: Range<u32>,
        row: Row,
    ) -> Result<()> {
        let entity = row.source;
        for index in locals {
            let local = self.hir.local_lists[index as usize];
            let Origin::Query(actual, binding) = self.hir.locals[local.index()].origin else {
                unreachable!()
            };
            assert_eq!(actual, query);
            let binding = self.hir.bindings[binding as usize];
            let target = || {
                row.targets
                    .iter()
                    .find(|&&(index, _)| index == binding.term)
                    .unwrap()
                    .1
            };
            match binding.kind {
                BindingKind::Source => self.bind(local, Binding::Owned(Value::Entity(entity))),
                BindingKind::Data => {
                    let key = match self.hir.terms[binding.term as usize].selector {
                        Match::Component(key) => Some(EntryKey::Component(key)),
                        Match::Pair { relation, .. } => {
                            target().map(|target| EntryKey::Pair(relation, target))
                        }
                        Match::Source => unreachable!(),
                    };
                    if let Some(root) = key.and_then(|key| self.existing(entity, key)) {
                        self.bind_alias(
                            site,
                            local,
                            Address {
                                root,
                                fields: Vec::new(),
                            },
                        )?;
                    } else {
                        self.bind(local, Binding::Absent(key.map(|key| key.root(entity))));
                    }
                }
                BindingKind::Target => self.bind(
                    local,
                    target().map_or(Binding::Absent(None), |target| {
                        Binding::Owned(Value::Entity(target))
                    }),
                ),
            }
        }
        Ok(())
    }
}
