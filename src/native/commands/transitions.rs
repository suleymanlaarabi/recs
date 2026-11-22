//! Bind transitions whose source and destination signatures are already known.
use super::{Action, Plan};
use crate::ir::{DeclarationKind, Hir};
use crate::native::world::World;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Eq, PartialEq)]
pub(in crate::native) struct Transition {
    pub source: usize,
    pub destination: Option<usize>,
    pub column: Option<usize>,
    pub retained: Vec<(usize, usize)>,
}

impl Plan {
    pub(super) fn seed_tag_transitions(
        &self,
        hir: &Hir,
        world: &mut World,
        archetypes: &mut BTreeMap<Vec<usize>, usize>,
    ) {
        // Bound the image before the cross product of independent tag toggles
        // can dominate the generated program. Wider layouts use cached edges.
        const MAX_TABLES: usize = 32;
        let toggles: BTreeSet<_> = self
            .commands
            .iter()
            .filter_map(|command| {
                let Action::Mutate { component, add } = command.action else {
                    return None;
                };
                matches!(
                    hir.declaration_info[component.index()].kind,
                    DeclarationKind::Tag
                )
                .then_some((component.index(), add))
            })
            .collect();
        if toggles.is_empty() {
            return;
        }
        let mut source = 0;
        while source < world.tables.len() && world.tables.len() < MAX_TABLES {
            let signature: Vec<_> = world.tables[source]
                .signature
                .iter()
                .map(|id| id.index())
                .collect();
            for &(unit, add) in &toggles {
                let position = signature.binary_search(&unit);
                if position.is_ok() == add {
                    continue;
                }
                let mut target = signature.clone();
                if add {
                    target.insert(position.unwrap_err(), unit);
                } else {
                    target.remove(position.unwrap());
                }
                world.intern_table(hir, archetypes, &target);
                if world.tables.len() == MAX_TABLES {
                    return;
                }
            }
            source += 1;
        }
    }

    pub(super) fn bind_transitions(
        &mut self,
        world: &World,
        archetypes: &BTreeMap<Vec<usize>, usize>,
    ) {
        self.transitions = self
            .commands
            .iter()
            .map(|command| {
                let Action::Mutate { component, add } = command.action else {
                    return Vec::new();
                };
                let mut signature = Vec::new();
                world
                    .tables
                    .iter()
                    .enumerate()
                    .filter_map(|(source, table)| {
                        let index = table.signature_index(component);
                        if index.is_ok() == add {
                            return Some(Transition {
                                source,
                                destination: None,
                                column: index.ok(),
                                retained: Vec::new(),
                            });
                        }
                        signature.clear();
                        signature.extend(table.signature.iter().map(|key| key.index()));
                        if add {
                            signature.insert(index.unwrap_err(), component.index());
                        } else {
                            signature.remove(index.unwrap());
                        }
                        let &destination = archetypes.get(&signature)?;
                        let target = &world.tables[destination];
                        let retained = table
                            .columns
                            .iter()
                            .filter_map(|column| {
                                Some((
                                    table.signature_index(column.component).unwrap(),
                                    target.signature_index(column.component).ok()?,
                                ))
                            })
                            .collect();
                        Some(Transition {
                            source,
                            destination: Some(destination),
                            column: index
                                .ok()
                                .or_else(|| target.signature_index(component).ok()),
                            retained,
                        })
                    })
                    .collect()
            })
            .collect();
    }
}
