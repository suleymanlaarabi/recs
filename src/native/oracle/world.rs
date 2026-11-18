use super::{Address, Binding, Fault, Machine, Result, Root, Value, prepared};
use crate::ir::{BindingKind, DeclarationKind, Hir, Key, Match, Origin, QueryId, Site, StaticKey};
use crate::source::Span;
use crate::syntax::ast::{DeclId, Filter};
use std::collections::HashMap;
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

type Entries = HashMap<DeclId, Option<Value>>;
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
        .map(|index| {
            let entry = hir.initial_entries[index as usize];
            let StaticKey::Component(key) = entry.key else {
                unreachable!()
            };
            (key, entry.value.map(|id| prepared(hir, handles, id)))
        })
        .collect()
}

pub(super) enum Command {
    Spawn(Handle, Entries),
    Add(Handle, DeclId, Option<Value>, Span),
    Remove(Handle, DeclId, Span),
    Despawn(Handle),
}

impl Machine<'_> {
    pub fn spawn(&mut self, prefab: DeclId, overrides: Range<u32>) -> Result<Value> {
        let mut values = template(self.hir, &self.handles, prefab);
        for index in overrides {
            let entry = self.hir.entries[index as usize];
            let Key::Component(key) = entry.key else {
                unreachable!()
            };
            let value = entry.value.map(|value| self.value(value)).transpose()?;
            values.insert(key, value);
        }
        let handle = self.handles.reserve();
        self.commands.push(Command::Spawn(handle, values));
        Ok(Value::Entity(handle))
    }

    pub fn publish_commands(&mut self) -> Result<()> {
        for command in self.commands.drain(..) {
            let deleted = |span| Fault { code: "N106", span };
            match command {
                Command::Spawn(handle, entries) => {
                    let state = &mut self.handles.states[handle.index()];
                    assert_eq!(*state, State::Reserved(handle.generation()));
                    assert!(self.entities.insert(handle, entries).is_none());
                    *state = State::Live(handle.generation());
                }
                Command::Add(handle, key, value, span) => {
                    self.entities
                        .get_mut(&handle)
                        .ok_or_else(|| deleted(span))?
                        .insert(key, value);
                }
                Command::Remove(handle, key, span) => {
                    self.entities
                        .get_mut(&handle)
                        .ok_or_else(|| deleted(span))?
                        .remove(&key);
                }
                Command::Despawn(handle) => {
                    if self.entities.remove(&handle).is_some() {
                        self.handles.retire(handle);
                    }
                }
            }
        }
        Ok(())
    }
}

pub(super) fn matching(hir: &Hir, entities: &Entities, query: QueryId) -> Vec<Handle> {
    let mut matching = Vec::new();
    for (&entity, entries) in entities {
        if hir.queries[query.index()].terms.clone().all(|index| {
            let term = hir.terms[index as usize];
            match term.selector {
                Match::Source => true,
                Match::Component(key) => match term.filter {
                    Filter::Required => entries.contains_key(&key),
                    Filter::Excluded => !entries.contains_key(&key),
                    Filter::Optional => true,
                    Filter::Changed => unreachable!(),
                },
                Match::Pair { .. } => unreachable!(),
            }
        }) {
            matching.push(entity);
        }
    }
    matching.sort_unstable();
    matching
}

impl Machine<'_> {
    pub(super) fn bind_row(
        &mut self,
        site: Site,
        query: QueryId,
        locals: Range<u32>,
        entity: Handle,
    ) -> Result<()> {
        for index in locals {
            let local = self.hir.local_lists[index as usize];
            let Origin::Query(actual, binding) = self.hir.locals[local.index()].origin else {
                unreachable!()
            };
            assert_eq!(actual, query);
            let binding = self.hir.bindings[binding as usize];
            match binding.kind {
                BindingKind::Source => self.bind(local, Binding::Owned(Value::Entity(entity))),
                BindingKind::Data => {
                    let Match::Component(key) = self.hir.terms[binding.term as usize].selector
                    else {
                        unreachable!()
                    };
                    if self.entities[&entity].contains_key(&key) {
                        self.bind_alias(
                            site,
                            local,
                            Address {
                                root: Root::Data(entity, key),
                                fields: Vec::new(),
                            },
                        )?;
                    } else {
                        self.bind(local, Binding::Absent);
                    }
                }
                BindingKind::Target => unreachable!(),
            }
        }
        Ok(())
    }
}
