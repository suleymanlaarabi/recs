//! Expand pair terms within a source row. Table setup still binds component
//! columns once. The innermost wildcard advances first.
use super::super::Gen;
use super::super::cg::*;
use crate::ir::{LocalId, Site};
use crate::native::{
    low::BlockId,
    world::{Binding, Handles, PairTerm, STATIC_HANDLE_BASE},
};
use crate::syntax::ast::Filter;

impl Gen<'_> {
    pub(in super::super) fn pair_driver_locals(&mut self, id: usize) {
        let term = self.module.scans[id].pairs[0];
        if self.module.relations[&term.relation.index()].direct {
            self.local(&format!("q{id}_slot"), U32);
        }
        self.local(&format!("q{id}_p{}", term.index), U32);
    }

    pub(in super::super) fn pair_driver_next(
        &mut self,
        id: usize,
        row: BlockId,
        end: BlockId,
        repeat: BlockId,
    ) {
        let module = self.module;
        let scan = &module.scans[id];
        let term = scan.pairs[0];
        let relation = term.relation.index();
        let pair = format!("q{id}_p{}", term.index);
        let end_label = format!("b{}", end.0);
        let repeat_label = format!("b{}", repeat.0);
        if module.relations[&relation].direct {
            // Initial rows were collected in source slot order. Preserve that
            // order while skipping absent links in the dense column.
            let count = module.world.entities.len() as u64;
            let slot = self.var(&format!("q{id}_slot"));
            self.inc(slot);
            self.goto(&format!("q{id}_body"));
            self.label(&format!("q{id}_setup"));
            self.store(slot, self.u32(0));
            self.label(&format!("q{id}_body"));
            let at = self.load(slot);
            let done = self.eq(at, self.u32(count));
            self.goto_if(done, &end_label);
            self.profile_query_row(super::super::profile::CANDIDATES);
            let target = self.target_at(relation, at);
            self.set(&pair, target);
            let absent = self.eq(target, self.u32(0));
            self.goto_if(absent, &repeat_label);
            for &(local, binding) in &scan.bindings {
                if module.world_use.locals[local.index()] {
                    if binding == Binding::Source {
                        let at = self.load(slot);
                        let at = self.convert(at, U64);
                        let handle = self.bor(self.u64(STATIC_HANDLE_BASE), at);
                        self.assign(self.lp(local.index()), handle);
                    } else {
                        self.bind_pair_row(id, local, binding);
                    }
                }
            }
            self.row_guard(id, &repeat_label);
            self.profile_query_row(super::super::profile::YIELDED);
            self.goto(&format!("b{}", row.0));
            return;
        }
        let graph = self.graph(relation);
        let place = self.var(&pair);
        if term.filter == Filter::Changed {
            self.label(&format!("q{id}_pair_next"));
            self.changed_pair_driver(id, &pair, term, &end_label);
        } else if scan.outgoing {
            let exclusive = module.relations[&relation].exclusive;
            let source = format!("l{}", scan.seek.expect("the source").index());
            let next = if exclusive {
                self.u32(0)
            } else {
                let p = self.load(place);
                let next = self.pair_link_next(graph, p, self.u32(0));
                let wanted = self.get(&source);
                self.call("recs_pair_next", &[graph, self.u32(0), wanted, next])
            };
            self.store(place, next);
            self.goto(&format!("q{id}_body"));
            self.label(&format!("q{id}_setup"));
            let wanted = self.get(&source);
            let first = self.first_pair(relation, wanted);
            self.store(place, first);
            self.label(&format!("q{id}_body"));
            let p = self.load(place);
            let none = self.eq(p, self.u32(0));
            self.goto_if(none, &end_label);
        } else if term.target.is_some() || scan.seek.is_some() {
            let target = |g: &mut Self| match term.target {
                Some(target) => g.u64(module.world.location(target).handle()),
                None => g.get(&format!("l{}", scan.seek.unwrap().index())),
            };
            let p = self.load(place);
            let next = self.pair_link_next(graph, p, self.u32(1));
            let wanted = target(self);
            let next = self.call("recs_pair_next", &[graph, self.u32(1), wanted, next]);
            self.store(place, next);
            self.goto(&format!("q{id}_body"));
            self.label(&format!("q{id}_setup"));
            let wanted = target(self);
            let first = self.call("recs_pair_first", &[graph, self.u32(1), wanted]);
            self.store(place, first);
            self.label(&format!("q{id}_body"));
            let p = self.load(place);
            let none = self.eq(p, self.u32(0));
            self.goto_if(none, &end_label);
        } else {
            self.inc(place);
            self.goto(&format!("q{id}_body"));
            self.label(&format!("q{id}_setup"));
            self.store(place, self.u32(1));
            self.label(&format!("q{id}_body"));
            let p = self.load(place);
            let count = self.load(self.arrow(graph, "count"));
            let past = self.gt(p, count);
            self.goto_if(past, &end_label);
        }
        self.profile_query_row(super::super::profile::CANDIDATES);
        for &(local, binding) in &scan.bindings {
            if !module.world_use.locals[local.index()] {
                continue;
            }
            if binding == Binding::Source {
                let p = self.load(place);
                let source = self.pair_endpoint(graph, p, 0);
                self.assign(self.lp(local.index()), source);
            } else {
                self.bind_pair_row(id, local, binding);
            }
        }
        self.row_guard(id, &repeat_label);
        self.profile_query_row(super::super::profile::YIELDED);
        self.goto(&format!("b{}", row.0));
    }

    fn changed_pair_driver(&mut self, id: usize, pair: &str, term: PairTerm, end: &str) {
        let module = self.module;
        let relation = term.relation.index();
        let graph = self.graph(relation);
        let column = self.g(&format!("r{relation}_versions"));
        let column_pointer = self.addr(column);
        let target = term
            .target
            .map(|target| module.world.location(target).handle());
        let place = self.var(pair);
        let reader = self.change_reader(module.scans[id].query.index(), relation);
        let sparse = self.var(&format!("q{id}_sparse"));
        let seen = self.var(&format!("q{id}_seen"));
        let done = format!("q{id}_done");
        let s = self.load(sparse);
        self.if_else(
            s,
            |g| {
                // Places are rows plus one.
                let next = g.load(place);
                let run = g.get(&format!("q{id}_run"));
                let inside = g.ne(next, run);
                g.if_else(
                    inside,
                    |g| {
                        g.inc(place);
                    },
                    |g| {
                        let count = g.load(g.arrow(graph, "count"));
                        let first = g.following_change_run(id, 1, next, count);
                        let finished = g.eq(first, count);
                        g.goto_if(finished, &done);
                        let first = g.add(first, g.u32(1));
                        g.store(place, first);
                    },
                );
            },
            |g| {
                if let Some(target) = target {
                    let p = g.load(place);
                    let next = g.pair_link_next(graph, p, g.u32(1));
                    let next = g.call("recs_pair_next", &[graph, g.u32(1), g.u64(target), next]);
                    g.store(place, next);
                } else {
                    g.inc(place);
                }
            },
        );
        self.goto(&format!("q{id}_body"));
        self.label(&done);
        self.goto(end);
        self.label(&format!("q{id}_setup"));
        let was = self.load(seen);
        let quiet = self.and(was, |g| {
            let changed = g.call("recs_has_changes", &[column_pointer, reader]);
            g.not(changed)
        });
        self.goto_if(quiet, &done);
        let was = self.load(seen);
        let window = self.and(was, |g| {
            if target.is_none() {
                return g.bool(true);
            }
            // Follow the links of the target when most pairs changed.
            let count = g.load(g.arrow(graph, "count"));
            let changed = g.call("recs_count_changes", &[column_pointer, reader]);
            let half = g.div(count, g.u32(2));
            g.le(changed, half)
        });
        self.store(sparse, window);
        self.if_else(
            window,
            |g| {
                g.bind_change_term(id, 0, relation, column_pointer);
                let count = g.load(g.arrow(graph, "count"));
                let first = g.next_change_run(id, 1, g.u32(0), count);
                let finished = g.eq(first, count);
                g.goto_if(finished, &done);
                let first = g.add(first, g.u32(1));
                g.store(place, first);
            },
            |g| {
                if let Some(target) = target {
                    let first = g.call("recs_pair_first", &[graph, g.u32(1), g.u64(target)]);
                    g.store(place, first);
                } else {
                    g.store(place, g.u32(1));
                }
            },
        );
        self.label(&format!("q{id}_body"));
        let next = format!("q{id}_pair_next");
        if let Some(target) = target {
            let p = self.load(place);
            let none = self.eq(p, self.u32(0));
            self.goto_if(none, &done);
            let s = self.load(sparse);
            let other = self.and(s, |g| {
                let endpoint = g.pair_endpoint(graph, p, 1);
                g.ne(endpoint, g.u64(target))
            });
            self.goto_if(other, &next);
        } else {
            let p = self.load(place);
            let count = self.load(self.arrow(graph, "count"));
            let past = self.gt(p, count);
            self.goto_if(past, &done);
        }
        let was = self.load(seen);
        let s = self.load(sparse);
        let dense = self.band(was, self.not(s));
        let old = self.and(dense, |g| {
            let p = g.load(place);
            let at = g.sub(p, g.u32(1));
            let changed = g.call("recs_row_changed", &[column_pointer, reader, at]);
            g.not(changed)
        });
        self.goto_if(old, &next);
    }

    pub(in super::super) fn pair_scan_locals(&mut self, id: usize) {
        let module = self.module;
        let scan = &module.scans[id];
        if scan.pairs.is_empty() {
            return;
        }
        let plan = &module.world_use.scans[id];
        if plan.source == Handles::Unused {
            let pointer = self.ptr(U64);
            self.local(&format!("q{id}_entities"), pointer);
        }
        self.local(&format!("q{id}_source"), U64);
        for term in &scan.pairs {
            if term.filter != Filter::Excluded {
                self.local(&format!("q{id}_p{}", term.index), U32);
            }
            if module.relations[&term.relation.index()].column {
                let pointer = self.ptr(U32);
                self.local(&format!("q{id}_k{}", term.index), pointer);
            }
        }
    }

    /// Bind the target column of each column relation for the current table.
    /// A table without sources has no column. A required term then skips the
    /// whole table when the scan advances tables at run time.
    pub(in super::super) fn bind_pair_columns(&mut self, id: usize, table: Option<usize>) {
        let module = self.module;
        let scan = &module.scans[id];
        for term in &scan.pairs {
            let relation = term.relation.index();
            if !module.relations[&relation].column {
                continue;
            }
            let index = term.index;
            let name = format!("q{id}_k{index}");
            let pointer = self.ptr(U32);
            match table {
                Some(table) => {
                    let has = module.relations[&relation]
                        .initial
                        .iter()
                        .any(|&(source, _)| module.world.location(source).table == table);
                    let column = if has {
                        let column = self.g(&format!("r{relation}_t{table}"));
                        self.decay(column)
                    } else {
                        self.null(pointer)
                    };
                    self.set(&name, column);
                }
                None => {
                    let count = module.world.tables.len() as u64;
                    let storage = self.get(&format!("q{id}_storage"));
                    let table = self.load(self.arrow(storage, "id"));
                    let known = self.lt(table, self.u32(count));
                    let column = self.ternary(
                        known,
                        |g| {
                            let columns = g.g(&format!("r{relation}_columns"));
                            g.load(g.elem(columns, table))
                        },
                        |g| g.null(pointer),
                    );
                    self.set(&name, column);
                    if term.filter == Filter::Required {
                        let none = self.eq(column, self.null(pointer));
                        self.goto_if(none, &format!("q{id}_advance"));
                    }
                }
            }
        }
    }

    /// The pair row of a column relation: the target slot plus one, or zero.
    fn column_pair(&mut self, id: usize, term: &PairTerm) -> V {
        let index = term.index;
        let column = self.get(&format!("q{id}_k{index}"));
        let row = self.get(&format!("q{id}_row"));
        if term.filter == Filter::Required {
            self.load(self.index(column, row))
        } else {
            let some = self.ne(column, self.null(column.t));
            self.ternary(some, |g| g.load(g.index(column, row)), |g| g.u32(0))
        }
    }

    pub(in super::super) fn bind_pair_sources(&mut self, id: usize) {
        let module = self.module;
        if module.scans[id].pairs.is_empty() || module.world_use.scans[id].source != Handles::Unused
        {
            return;
        }
        let storage = self.get(&format!("q{id}_storage"));
        let entities = self.load(self.arrow(storage, "entities"));
        self.set(&format!("q{id}_entities"), entities);
    }

    pub(in super::super) fn pair_scan_advance(&mut self, id: usize) {
        let module = self.module;
        let scan = &module.scans[id];
        if scan.pairs.is_empty() {
            return;
        }
        let mut previous = format!("q{id}_source_next");
        let mut wildcards = scan.pairs.iter().filter(|term| wildcard(term));
        if let Some(last) = wildcards.next_back() {
            self.goto(&format!("q{id}_step{}", last.index));
            for term in scan.pairs.iter().filter(|term| wildcard(term)) {
                let index = term.index;
                let relation = term.relation.index();
                self.label(&format!("q{id}_step{index}"));
                let place = self.var(&format!("q{id}_p{index}"));
                if term.filter == Filter::Optional {
                    let p = self.load(place);
                    let none = self.eq(p, self.u32(0));
                    self.goto_if(none, &previous);
                }
                if !module.relations[&relation].exclusive && !term.incoming {
                    let graph = self.graph(relation);
                    let source = self.get(&format!("q{id}_source"));
                    let p = self.load(place);
                    let next = self.pair_link_next(graph, p, self.u32(0));
                    let next = self.call("recs_pair_next", &[graph, self.u32(0), source, next]);
                    self.store(place, next);
                    let some = self.ne(next, self.u32(0));
                    self.goto_if(some, &format!("q{id}_resume{index}"));
                }
                self.goto(&previous);
                previous = format!("q{id}_step{index}");
            }
        }
        self.label(&format!("q{id}_source_next"));
    }

    /// The pair row of a non-wildcard term for the current source.
    fn pair_find(&mut self, id: usize, term: &PairTerm, wildcard: bool) -> V {
        let module = self.module;
        let relation = term.relation.index();
        let plan = &module.relations[&relation];
        if plan.direct {
            return self.fixed_target(relation, id);
        }
        if plan.column {
            return self.column_pair(id, term);
        }
        let graph = self.graph(relation);
        let source = self.get(&format!("q{id}_source"));
        if term.incoming {
            return self.call("recs_pair_first", &[graph, self.u32(1), source]);
        }
        match term.target {
            Some(target) if !wildcard => {
                let target = self.u64(module.world.location(target).handle());
                let exclusive = self.bool(plan.exclusive);
                self.call("recs_pair_find", &[graph, source, target, exclusive])
            }
            _ => self.first_pair(relation, source),
        }
    }

    pub(in super::super) fn pair_scan_body(&mut self, id: usize) {
        let module = self.module;
        let scan = &module.scans[id];
        if scan.pairs.is_empty() {
            return;
        }
        let entities = self.get(&format!("q{id}_entities"));
        let row = self.get(&format!("q{id}_row"));
        let source = self.load(self.index(entities, row));
        self.set(&format!("q{id}_source"), source);
        let source_next = format!("q{id}_source_next");
        for term in scan.pairs.iter().filter(|term| !wildcard(term)) {
            let index = term.index;
            let find = self.pair_find(id, term, false);
            match term.filter {
                Filter::Excluded => {
                    let found = self.ne(find, self.zero(find.t));
                    self.goto_if(found, &source_next);
                }
                Filter::Required | Filter::Optional | Filter::Changed => {
                    self.set(&format!("q{id}_p{index}"), find);
                    if term.filter != Filter::Optional {
                        let none = self.eq(find, self.zero(find.t));
                        self.goto_if(none, &source_next);
                    }
                    if term.filter == Filter::Changed {
                        self.filter_pair_change(id, *term, &source_next);
                    }
                }
            }
        }
        for term in scan.pairs.iter().filter(|term| wildcard(term)) {
            let index = term.index;
            let relation = term.relation.index();
            let find = self.pair_find(id, term, true);
            self.set(&format!("q{id}_p{index}"), find);
            // Another term has no choices for this source. Advancing the
            // prefix cannot change that, so skip the entire source.
            if term.filter != Filter::Optional {
                let none = self.eq(find, self.zero(find.t));
                self.goto_if(none, &source_next);
            }
            if !module.relations[&relation].exclusive && !term.incoming {
                self.label(&format!("q{id}_resume{index}"));
            }
            if term.filter == Filter::Changed {
                self.filter_pair_change(id, *term, &format!("q{id}_step{index}"));
            }
        }
    }

    fn fixed_target(&mut self, relation: usize, scan: usize) -> V {
        let source = self.get(&format!("q{scan}_source"));
        let slot = self.convert(source, U32);
        self.target_at(relation, slot)
    }

    /// The target slot plus one of a direct relation, or zero.
    fn target_at(&mut self, relation: usize, slot: V) -> V {
        if self.fixed_parent == Some(relation) {
            // `eng_fixed_nodes[slot].parent`: a node is twelve words, the
            // parent the eleventh.
            let nodes = self.g("eng_fixed_nodes");
            let slot = self.convert(slot, U64);
            let at = self.mul(slot, self.u64(12));
            let at = self.add(at, self.u64(10));
            self.load(self.elem(nodes, at))
        } else {
            let targets = self.g(&format!("r{relation}_targets"));
            self.load(self.elem(targets, slot))
        }
    }

    fn filter_pair_change(&mut self, id: usize, term: PairTerm, skip: &str) {
        let index = term.index;
        let relation = term.relation.index();
        let seen = self.get(&format!("q{id}_seen"));
        let query = self.module.scans[id].query.index();
        let old = self.and(seen, |g| {
            let reader = g.change_reader(query, relation);
            let column = g.g(&format!("r{relation}_versions"));
            let column = g.addr(column);
            let p = g.get(&format!("q{id}_p{index}"));
            let at = g.sub(p, g.u32(1));
            let changed = g.call("recs_row_changed", &[column, reader, at]);
            g.not(changed)
        });
        self.goto_if(old, skip);
    }

    pub(in super::super) fn bind_pair_row(
        &mut self,
        id: usize,
        local: LocalId,
        binding: Binding,
    ) -> bool {
        let module = self.module;
        let scan = &module.scans[id];
        let index = match binding {
            Binding::PairData { term, .. } | Binding::PairTarget(term) => term,
            _ => return false,
        };
        let term = scan.pairs.iter().find(|term| term.index == index).unwrap();
        let relation = term.relation.index();
        let local_id = local.index();
        let optional = term.filter == Filter::Optional;
        let p = self.get(&format!("q{id}_p{index}"));
        let target = self.lp(local_id);
        let value = |g: &mut Self| -> V {
            let at = g.sub(p, g.u32(1));
            match binding {
                Binding::PairData { .. } => {
                    let values = g.get(&format!("r{relation}_values"));
                    let slot = g.index(values, at);
                    g.addr(slot)
                }
                Binding::PairTarget(_) if !module.relations[&relation].graph() => {
                    let at = g.convert(at, U64);
                    g.bor(g.u64(STATIC_HANDLE_BASE), at)
                }
                Binding::PairTarget(_) => {
                    let graph = g.graph(relation);
                    g.pair_endpoint(graph, p, u64::from(!term.incoming))
                }
                _ => unreachable!(),
            }
        };
        let v = if optional {
            let some = self.ne(p, self.u32(0));
            self.ternary(some, value, |g| g.zero(target.t))
        } else {
            value(self)
        };
        self.assign(target, v);
        if matches!(binding, Binding::PairData { .. }) {
            self.binding_loan_checks(Site::Flow(scan.next), local, optional);
        }
        true
    }
}

fn wildcard(term: &PairTerm) -> bool {
    term.target.is_none() && term.filter != Filter::Excluded
}
