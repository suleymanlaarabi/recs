use super::{Address, Binding, Machine, Result, Root, Value, prepared};
use crate::ir::{
    BindingKind, Constant, DeclarationKind, Hir, Match, Origin, QueryId, Site, StaticKey,
};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::HashMap;
use std::ops::Range;

pub(super) type Entities = HashMap<DeclId, HashMap<DeclId, Option<Value>>>;

pub(super) fn initial(hir: &Hir) -> Entities {
    hir.declarations
        .iter()
        .zip(&hir.declaration_info)
        .enumerate()
        .filter_map(|(index, (decl, info))| {
            if !matches!(info.kind, DeclarationKind::Entity) {
                return None;
            }
            let entries = decl
                .initial_entries
                .clone()
                .map(|index| {
                    let entry = hir.initial_entries[index as usize];
                    let StaticKey::Component(key) = entry.key else {
                        unreachable!()
                    };
                    (key, entry.value.map(|id| prepared(hir, id)))
                })
                .collect();
            Some((DeclId::from_index(index), entries))
        })
        .collect()
}

pub(super) fn matching(hir: &Hir, entities: &Entities, query: QueryId) -> Vec<DeclId> {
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
    matching.sort_unstable_by_key(|id| id.index());
    matching
}

impl Machine<'_> {
    pub(super) fn bind_row(
        &mut self,
        site: Site,
        query: QueryId,
        locals: Range<u32>,
        entity: DeclId,
    ) -> Result<()> {
        for index in locals {
            let local = self.hir.local_lists[index as usize];
            let Origin::Query(actual, binding) = self.hir.locals[local.index()].origin else {
                unreachable!()
            };
            assert_eq!(actual, query);
            let binding = self.hir.bindings[binding as usize];
            match binding.kind {
                BindingKind::Source => self.bind(
                    local,
                    Binding::Owned(Value::Scalar(Constant::Entity(entity))),
                ),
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
