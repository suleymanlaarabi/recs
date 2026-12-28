//! The tables that writes of one component can reach.
use super::super::{ecs, low::Module, world};
use crate::ir::{
    AccessMode, AccessRoot, Effect, EffectKind, EntityIdentity, Flow, FlowId, Hir, Key, LocalId,
    Operation, Origin, Place, Site, ValueId,
};
use crate::source::Span;
use crate::syntax::ast::{DeclId, Unary};
use std::collections::HashSet;

/// One write site and the tables it may modify.
pub(in crate::native) struct Write {
    pub work: DeclId,
    pub span: Span,
    pub tables: Vec<bool>,
}

pub(super) struct Writes<'a, 'm> {
    ecs: &'m ecs::Module<'a>,
    module: &'m Module<'a>,
    component: DeclId,
    /// Predecessors of each flow node, built for the first point lookup.
    predecessors: Option<Vec<Vec<FlowId>>>,
    /// The entries of the bodies.
    roots: Option<HashSet<FlowId>>,
    /// The initial value of each local.
    bindings: Vec<Option<ValueId>>,
}

impl<'a, 'm> Writes<'a, 'm> {
    /// List every write. A site without a more precise proof reaches all the
    /// tables that store the component, and leaves other sites unaffected.
    pub fn collect(
        ecs: &'m ecs::Module<'a>,
        module: &'m Module<'a>,
        component: DeclId,
    ) -> Vec<Write> {
        let mut pass = Self {
            ecs,
            module,
            component,
            predecessors: None,
            roots: None,
            bindings: super::bindings(ecs.hir),
        };
        let mut writes = Vec::new();
        for (index, body) in ecs.hir.analysis.bodies.iter().enumerate() {
            if body.boundary.is_none() {
                continue;
            }
            let work = DeclId::from_index(index);
            let mut tween = None;
            for effect in ecs.body_effects(work) {
                if !pass.writes_component(effect) {
                    continue;
                }
                let tables = if let Some(targets) =
                    module.engine.and_then(|e| e.tween_targets.get(&work))
                {
                    let mut tables = vec![false; module.world.tables.len()];
                    for &target in targets {
                        tables[module.world.location(target).table] = true;
                    }
                    tables
                } else if let Some(tables) = tween.get_or_insert_with(|| {
                    let mut tables = vec![false; module.world.tables.len()];
                    super::tween_tables(ecs.hir, module, work, false, &mut tables).then_some(tables)
                }) {
                    let mut tables = tables.clone();
                    pass.intersect(&mut tables, |table| table.contains(component));
                    tables
                } else {
                    pass.reach(effect, &mut HashSet::new())
                };
                writes.push(Write {
                    work,
                    span: effect.span,
                    tables,
                });
            }
        }
        writes
    }

    fn writes_component(&self, effect: &Effect) -> bool {
        matches!(effect.kind, EffectKind::Access(path, AccessMode::Write)
            if matches!(self.ecs.hir.analysis.accesses[path.index()].root,
                AccessRoot::Data { data, .. } if data == self.component))
    }

    fn intersect(&self, tables: &mut [bool], keep: impl Fn(&world::Table) -> bool) {
        for (reached, table) in tables.iter_mut().zip(&self.module.world.tables) {
            *reached &= keep(table);
        }
    }

    fn reach(&mut self, effect: &Effect, active: &mut HashSet<DeclId>) -> Vec<bool> {
        let (hir, module) = (self.ecs.hir, self.module);
        let mut tables = vec![true; module.world.tables.len()];
        let component = self.component;
        self.intersect(&mut tables, |table| table.contains(component));
        let EffectKind::Access(path, _) = effect.kind else {
            unreachable!("a component write is an access");
        };
        let AccessRoot::Data { source, query, .. } = hir.analysis.accesses[path.index()].root
        else {
            unreachable!("a component write has a data root");
        };
        let query = match source {
            EntityIdentity::Static(entity) => {
                let home = module.world.location(entity).table;
                for (index, reached) in tables.iter_mut().enumerate() {
                    *reached &= index == home;
                }
                None
            }
            EntityIdentity::Row(local) => query.or(match hir.locals[local.index()].origin {
                Origin::Query(query, _) => Some(query),
                _ => None,
            }),
            EntityIdentity::AnyRow => query,
            _ => None,
        };
        if let Some(query) = query {
            let matches = module.world.matches(hir, query);
            for (index, reached) in tables.iter_mut().enumerate() {
                *reached &= matches.binary_search(&index).is_ok();
            }
        }
        if let Some((call, _)) = effect.via {
            if let Some(inner) = self.callee(call, active) {
                for (reached, inner) in tables.iter_mut().zip(inner) {
                    *reached &= inner;
                }
            } else if let Some(target) = self.lent(call) {
                self.narrow(&mut tables, target);
            }
        } else if let Site::Value(target) = effect.site {
            self.narrow(&mut tables, target);
        }
        tables
    }

    fn narrow(&mut self, tables: &mut [bool], target: ValueId) {
        if let Some(held) = self.held(target) {
            for (reached, held) in tables.iter_mut().zip(held) {
                *reached &= held;
            }
        }
        for key in self.required_keys(target) {
            self.intersect(tables, |table| table.contains(key));
        }
    }

    /// The only place that a call can write the component through, when it is
    /// its one mutable argument.
    fn lent(&self, call: ValueId) -> Option<ValueId> {
        let hir = self.ecs.hir;
        let Operation::Call(function, ref args) = hir.values[call.index()].operation else {
            return None;
        };
        let direct = self.ecs.body_effects(function);
        if direct
            .into_iter()
            .any(|effect| self.writes_component(effect))
        {
            return None;
        }
        let args = &hir.operands[args.start as usize..args.end as usize];
        let mut lent = args
            .iter()
            .filter_map(|arg| match hir.values[arg.index()].operation {
                Operation::Unary(Unary::BorrowMut, place) => Some(place),
                _ => None,
            });
        match (lent.next(), lent.next()) {
            (Some(place), None) => Some(place),
            _ => None,
        }
    }

    /// Summaries merge the writes of a callee that share an identity, so join
    /// all of them. A write through a reference parameter has no known row.
    fn callee(&mut self, call: ValueId, active: &mut HashSet<DeclId>) -> Option<Vec<bool>> {
        let hir = self.ecs.hir;
        let Operation::Call(function, _) = hir.values[call.index()].operation else {
            return None;
        };
        if !active.insert(function) {
            return None;
        }
        let mut tables = Some(vec![false; self.module.world.tables.len()]);
        for effect in self.ecs.body_effects(function) {
            if let EffectKind::Access(path, AccessMode::Write) = effect.kind
                && matches!(
                    hir.analysis.accesses[path.index()].root,
                    AccessRoot::Parameter(_)
                )
            {
                tables = None;
                break;
            }
            if self.writes_component(effect) {
                let inner = self.reach(effect, active);
                for (reached, inner) in tables.as_mut().unwrap().iter_mut().zip(inner) {
                    *reached |= inner;
                }
            }
        }
        active.remove(&function);
        tables
    }

    /// The tables of the entities that the handle of a write can name.
    fn held(&self, target: ValueId) -> Option<Vec<bool>> {
        let (hir, module) = (self.ecs.hir, self.module);
        let Operation::Access(entity, _) = hir.values[presence(hir, target)?.1.index()].operation
        else {
            return None;
        };
        let first = world::handle_tables(hir, &module.world, &self.bindings, entity)?;
        // A command moves an entity between tables that differ by the
        // components it names.
        let fixed = |table: &world::Table| -> Vec<DeclId> {
            let keys = table.signature.iter().copied();
            keys.filter(|&key| !module.commands.mutates(key)).collect()
        };
        let mut out = vec![false; module.world.tables.len()];
        for table in first {
            out[table] = true;
            if module.commands.settled(table) {
                continue;
            }
            let home = fixed(&module.world.tables[table]);
            for (reached, other) in out.iter_mut().zip(&module.world.tables) {
                *reached |= fixed(other) == home;
            }
        }
        Some(out)
    }

    /// The components that an entity has whenever control reaches a write
    /// through `if let` bindings of that entity.
    fn required_keys(&mut self, target: ValueId) -> Vec<DeclId> {
        let hir = self.ecs.hir;
        let Some((alias, access)) = presence(hir, target) else {
            return Vec::new();
        };
        let Some((entity, _)) = lookup(hir, access) else {
            return Vec::new();
        };
        let mut bindings = (0..hir.flows.len()).filter(
            |&at| matches!(hir.flows[at].kind, Flow::Present { alias: bound, .. } if bound == alias),
        );
        let (Some(present), None) = (bindings.next(), bindings.next()) else {
            return Vec::new();
        };
        let present = FlowId(present as u32);
        let mut keys: Vec<_> = hir
            .flows
            .iter()
            .filter_map(|node| match node.kind {
                Flow::Present { value, .. } => lookup(hir, value),
                _ => None,
            })
            .filter(|&(other, _)| other == entity)
            .map(|(_, key)| key)
            .collect();
        keys.sort_unstable_by_key(|key| key.index());
        keys.dedup();
        keys.retain(|&key| self.dominates(entity, key, present));
        keys
    }

    /// Walk back from `present` without crossing an edge that proves `key`.
    /// The key is certain when neither the binding of the entity nor the entry
    /// of the body can be reached.
    fn dominates(&mut self, entity: LocalId, key: DeclId, present: FlowId) -> bool {
        let hir = self.ecs.hir;
        let predecessors = self.predecessors.get_or_insert_with(|| {
            let mut out = vec![Vec::new(); hir.flows.len()];
            for (index, node) in hir.flows.iter().enumerate() {
                for next in node.kind.successors().into_iter().flatten() {
                    out[next.index()].push(FlowId(index as u32));
                }
            }
            out
        });
        let roots = self
            .roots
            .get_or_insert_with(|| hir.declarations.iter().filter_map(|d| d.root).collect());
        let mut seen = HashSet::from([present]);
        let mut pending = vec![present];
        while let Some(at) = pending.pop() {
            if predecessors[at.index()].is_empty() || binds(hir, at, entity) {
                return false;
            }
            if roots.contains(&at) {
                return false;
            }
            for &from in &predecessors[at.index()] {
                if let Flow::Present { value, yes, no, .. } = hir.flows[from.index()].kind
                    && yes == at
                    && no != at
                    && lookup(hir, value) == Some((entity, key))
                {
                    continue;
                }
                if seen.insert(from) {
                    pending.push(from);
                }
            }
        }
        true
    }
}

/// The `if let` alias that a place belongs to, and the lookup it holds.
fn presence(hir: &Hir, mut place: ValueId) -> Option<(LocalId, ValueId)> {
    loop {
        match hir.values[place.index()].operation {
            Operation::Field(base, _) | Operation::Index { base, .. } => place = base,
            Operation::Local(local) => {
                return match hir.locals[local.index()].origin {
                    Origin::Presence(access) => Some((local, access)),
                    _ => None,
                };
            }
            _ => return None,
        }
    }
}

fn binds(hir: &Hir, flow: FlowId, local: LocalId) -> bool {
    match &hir.flows[flow.index()].kind {
        Flow::Bind(bound, ..) | Flow::Present { alias: bound, .. } => *bound == local,
        Flow::QueryNext { locals, .. } => locals.contains(&(local.index() as u32)),
        _ => false,
    }
}

/// A stored component looked up on a handle that cannot be reassigned.
fn lookup(hir: &Hir, value: ValueId) -> Option<(LocalId, DeclId)> {
    let Operation::Access(entity, Key::Component(key)) = hir.values[value.index()].operation else {
        return None;
    };
    let Operation::Local(local) = hir.values[entity.index()].operation else {
        return None;
    };
    let fixed = matches!(
        hir.locals[local.index()].place,
        Place::Addressable { mutable: false, .. }
    );
    (fixed && !world::projection(hir, key)).then_some((local, key))
}
