//! Bind component mutations to the world state available at publication.
use super::{Action, Command, Transition};
use crate::ir::{Boundary, EffectKind, Flow, Operation, Site, Type, ValueId};
use crate::native::{
    ecs,
    low::{BlockId, Exit, Module},
    world::{self, EntitySource},
};
use crate::syntax::ast::DeclId;
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::native) struct Mutations(pub Vec<Option<Mutation>>);

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct Mutation {
    pub component: DeclId,
    pub add: bool,
    pub stored: bool,
    pub owned: bool,
    pub tracked: bool,
    pub has_payload: bool,
    pub discard_payload: bool,
    pub routes: Vec<MutationRoute>,
    pub cached: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct MutationRoute {
    pub source: usize,
    pub effect: MutationEffect,
    pub bound: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) enum MutationEffect {
    Unchanged {
        column: Option<usize>,
    },
    Replace {
        column: usize,
    },
    Migrate {
        target: usize,
        column: usize,
        moves: Vec<RowMove>,
        versions: Vec<VersionMove>,
    },
}

impl MutationEffect {
    pub fn column(&self) -> Option<usize> {
        match *self {
            Self::Unchanged { column } => column,
            Self::Replace { column } | Self::Migrate { column, .. } => Some(column),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) struct RowMove {
    pub component: DeclId,
    pub from: usize,
    pub to: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::native) enum VersionMove {
    Erase(DeclId),
    Transfer(DeclId),
}

impl Mutations {
    pub fn bind(ecs: &ecs::Module<'_>, module: &Module<'_>, bindings: &[Option<ValueId>]) -> Self {
        if !module.commands.migrates() {
            return Self::default();
        }
        let cached = module.commands.creates_tables();
        let sources = if cached {
            Vec::new()
        } else {
            publication_sources(ecs, module, bindings)
        };
        Self(
            module
                .commands
                .commands
                .iter()
                .zip(&module.commands.transitions)
                .enumerate()
                .map(|(id, (command, edges))| {
                    let Action::Mutate { component, add } = command.action else {
                        return None;
                    };
                    let sources = sources.get(id).and_then(Option::as_ref);
                    Some(Mutation::bind(
                        module, command, component, add, edges, sources, cached,
                    ))
                })
                .collect(),
        )
    }
}

impl Mutation {
    fn bind(
        module: &Module<'_>,
        command: &Command,
        component: DeclId,
        add: bool,
        edges: &[Transition],
        sources: Option<&BTreeSet<usize>>,
        cached: bool,
    ) -> Self {
        let stored = module.world_use.migration_columns[component.index()];
        let mut routes = edges
            .iter()
            .filter(|edge| sources.is_none_or(|sources| sources.contains(&edge.source)))
            .map(|edge| {
                let effect = match edge.destination {
                    Some(target) => {
                        let signature = &module.world.tables[edge.source].signature;
                        let moves = edge
                            .retained
                            .iter()
                            .filter_map(|&(from, to)| {
                                let component = signature[from];
                                module.world_use.migration_columns[component.index()].then_some(
                                    RowMove {
                                        component,
                                        from,
                                        to,
                                    },
                                )
                            })
                            .collect();
                        MutationEffect::Migrate {
                            target,
                            column: edge.column.expect("transition column"),
                            moves,
                            versions: Vec::new(),
                        }
                    }
                    None if add && stored => MutationEffect::Replace {
                        column: edge.column.expect("replacement column"),
                    },
                    None => MutationEffect::Unchanged {
                        column: edge.column,
                    },
                };
                MutationRoute {
                    source: edge.source,
                    effect,
                    bound: false,
                }
            })
            .collect::<Vec<_>>();
        let migrations = routes.iter().filter_map(|route| match &route.effect {
            MutationEffect::Migrate { moves, .. } => Some(moves.len()),
            _ => None,
        });
        let bind_migrations = migrations.clone().count() <= 2 && migrations.max().unwrap_or(0) <= 2;
        let bind_other = routes.len() <= 2;
        for route in &mut routes {
            route.bound = match &mut route.effect {
                MutationEffect::Migrate { versions, .. } => {
                    if bind_migrations {
                        versions.extend(
                            module.world.tables[route.source]
                                .signature
                                .iter()
                                .copied()
                                .filter(|key| module.host.versioned.contains(&key.index()))
                                .map(|key| {
                                    if !add && key == component {
                                        VersionMove::Erase(key)
                                    } else {
                                        VersionMove::Transfer(key)
                                    }
                                }),
                        );
                    }
                    bind_migrations
                }
                _ => bind_other,
            };
        }
        Self {
            component,
            add,
            stored,
            owned: stored && module.layouts.get(Type::Record(component)).owned,
            tracked: module.host.versioned.contains(&component.index()),
            has_payload: !command.fields.is_empty(),
            discard_payload: !stored && command.fields.iter().any(|field| field.owned),
            routes,
            cached,
        }
    }
}

fn publication_sources(
    ecs: &ecs::Module<'_>,
    module: &Module<'_>,
    bindings: &[Option<ValueId>],
) -> Vec<Option<BTreeSet<usize>>> {
    let mut by_site = HashMap::new();
    for point in ecs.schedule.points.iter() {
        let work = point.producer.0;
        if !ecs.engine_work_enabled(work) {
            continue;
        }
        let mut commands = ecs.body_effects(work).filter(|effect| {
            matches!(effect.kind, EffectKind::Structure(_))
                && module.commands.sites.contains_key(&effect.site)
        });
        let Some(first) = commands.next() else {
            continue;
        };
        let mut rest = commands.peekable();
        let tables =
            if rest.peek().is_none() && first.via.is_none() && point.kind == Boundary::Invocation {
                row_sources(ecs, module, bindings, work, first.site)
            } else {
                None
            };
        by_site
            .entry(first.site)
            .and_modify(|previous| *previous = None)
            .or_insert(tables);
        for effect in rest {
            by_site.insert(effect.site, None);
        }
    }
    let mut sources = vec![Some(BTreeSet::new()); module.commands.commands.len()];
    for (site, id) in &module.commands.sites {
        match by_site.get(site).copied().flatten() {
            Some(tables) if !tables.is_empty() => {
                if let Some(sources) = &mut sources[id.0] {
                    sources.extend(tables);
                }
            }
            _ => sources[id.0] = None,
        }
    }
    sources
}

// An invocation that queues just one command per distinct scan row cannot
// change the table of a later receiver through an earlier command.
fn row_sources<'a>(
    ecs: &ecs::Module<'_>,
    module: &'a Module<'_>,
    bindings: &[Option<ValueId>],
    work: DeclId,
    site: Site,
) -> Option<&'a [usize]> {
    let Site::Value(value) = site else {
        return None;
    };
    let hir = ecs.hir;
    let (Operation::Add(entity, _) | Operation::Remove(entity, _)) =
        hir.values[value.index()].operation
    else {
        return None;
    };
    let EntitySource::Row(local) = world::entity_source(hir, bindings, entity) else {
        return None;
    };
    let function = module.functions[work.index()].as_ref()?;
    let entry = function.entry;
    let Exit::ScanStart { scan, next } = module.blocks[entry.0].exit else {
        return None;
    };
    let Exit::ScanNext {
        scan: repeat,
        row,
        end,
    } = module.blocks[next.0].exit
    else {
        return None;
    };
    let scan_plan = &module.scans[scan];
    if scan != repeat
        || !scan_plan.pairs.is_empty()
        || !scan_plan
            .bindings
            .iter()
            .any(|&(binding, _)| binding == local)
        || !matches!(hir.flows[module.blocks[row.0].origin.index()].kind, Flow::Evaluate(id, _) if id == value)
    {
        return None;
    }
    // The row resumes this scan through straight-line cleanup. The end
    // reaches a return without restarting the scan or visiting another row.
    let tail = |mut block: BlockId, stop| {
        for _ in function.blocks.clone() {
            if Some(block) == stop {
                return true;
            }
            match module.blocks[block.0].exit {
                Exit::Jump(next) => block = next,
                Exit::Return(_) => return stop.is_none(),
                _ => break,
            }
        }
        false
    };
    (tail(row, Some(next)) && tail(end, None)).then_some(&scan_plan.tables)
}
