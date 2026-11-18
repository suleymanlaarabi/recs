//! Bind transitions whose source and destination signatures are already known.
use super::{Action, Plan};
use crate::native::world::World;
use std::collections::BTreeMap;

#[derive(Debug, Eq, PartialEq)]
pub(in crate::native) struct Transition {
    pub source: usize,
    pub destination: Option<usize>,
    pub column: Option<usize>,
    pub retained: Vec<(usize, usize)>,
}

impl Plan {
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
