//! Reaction feedback: a reaction must not change its own sources.
use super::Gen;
use super::cg::*;
use super::program::QUERY_MEMBERSHIP;
use crate::native::low::Address;
use crate::source::Span;
use crate::syntax::ast::{DeclId, Filter};

const MATCH_BEFORE: u64 = 1;
const MATCH_AFTER: u64 = 2;
const MATCH_DIFFERENT: u64 = 4;

impl Gen<'_> {
    pub(super) fn feedback_storage(&mut self) {
        let module = self.module;
        if module.host.feedback.is_empty() {
            return;
        }
        let log = self.named("recs_read_log");
        let plog = self.ptr(log);
        self.global("recs_reacting", U32, None);
        if self.has_row_feedback() {
            self.global("recs_feedback_row", plog, None);
        }
        self.func("recs_feedback_write", BOOL, &[plog, PVOID, SIZE, BOOL], 0);
        if module.world.dynamic {
            self.func(
                "recs_feedback_replaced_value",
                BOOL,
                &[plog, U64, U32, U64, PVOID, SIZE],
                0,
            );
            self.global("recs_write_bindings", log, None);
        }
        if self.has_composition_feedback() {
            let entry = self.struct_ty(
                "recs_membership_pair_entry",
                &[("relation", U32), ("target", U64)],
            );
            let pentry = self.ptr(entry);
            let change = self.struct_ty(
                "recs_membership_change",
                &[
                    ("source", U64),
                    ("deleted", U64),
                    ("removed", U64),
                    ("added", U64),
                    ("table", U32),
                    ("component", U32),
                    ("relation", U32),
                    ("spawn", BOOL),
                    ("add_component", BOOL),
                    ("pairs", pentry),
                    ("pair_count", SIZE),
                ],
            );
            let pchange = self.ptr(change);
            self.func("recs_feedback_composition", BOOL, &[plog, pchange], 0);
        }
        self.func("recs_feedback_membership", BOOL, &[plog, U64, U32, U64], 0);
    }

    pub(super) fn has_row_feedback(&self) -> bool {
        self.module
            .host
            .feedback
            .iter()
            .any(|work| self.module.host.row_reactions.contains_key(work))
    }

    pub(super) fn has_row_access_feedback(&self) -> bool {
        self.module.world.dynamic
            && !self.module.host.feedback.is_empty()
            && self
                .module
                .world_use
                .query_rows
                .values()
                .any(|plan| !plan.fixed)
    }

    pub(super) fn has_composition_feedback(&self) -> bool {
        !self.feedback_scans.is_empty() || self.has_row_access_feedback()
    }

    /// The read log of the reaction row, or null.
    fn feedback_row(&mut self) -> V {
        if self.has_row_feedback() {
            self.get("recs_feedback_row")
        } else {
            let log = self.named("recs_read_log");
            let plog = self.ptr(log);
            self.null(plog)
        }
    }

    /// The feedback log of the command being applied, or null.
    fn command_feedback(&mut self) -> V {
        if self.has_row_feedback() {
            let cmd = self.var("cmd");
            self.load(self.member(cmd, "feedback"))
        } else {
            let log = self.named("recs_read_log");
            let plog = self.ptr(log);
            self.null(plog)
        }
    }

    /// `switch (recs_reacting)` over feedback work: `case work + 1: return test`.
    fn reacting_switch(&mut self, cases: Vec<(usize, Box<dyn Fn(&mut Self) -> V + '_>)>) {
        let reacting = self.get("recs_reacting");
        let s = self.switch(reacting);
        for (work, test) in cases {
            self.case(&s, work as i128 + 1);
            let v = test(self);
            self.ret(Some(v));
        }
        self.default(&s);
        let no = self.bool(false);
        self.ret(Some(no));
        self.end_switch(s);
    }

    pub(super) fn feedback_helpers(&mut self) {
        let module = self.module;
        let plan = &module.host;
        if plan.feedback.is_empty() {
            return;
        }
        let dynamic = module.world.dynamic;
        if dynamic {
            self.feedback_store_overlap();
        }
        let overlap = move |g: &mut Self, log: V, address: V, size: V, bound: V| {
            if dynamic {
                g.ternary(
                    bound,
                    |g| g.call("recs_feedback_store_overlap", &[log, address, size]),
                    |g| g.call("recs_reads_overlap", &[log, address, size]),
                )
            } else {
                g.call("recs_reads_overlap", &[log, address, size])
            }
        };
        self.define(
            "recs_feedback_write",
            &["row", "address", "size", "bound"],
            |g| {
                let row = g.get("row");
                let address = g.get("address");
                let size = g.get("size");
                let bound = g.get("bound");
                let some = g.ne(row, g.null(row.t));
                g.if_(some, |g| {
                    let hit = overlap(g, row, address, size, bound);
                    g.if_(hit, |g| {
                        let yes = g.bool(true);
                        g.ret(Some(yes));
                    });
                });
                let mut cases: Vec<(usize, Box<dyn Fn(&mut Self) -> V>)> = Vec::new();
                for &work in &plan.feedback {
                    let globals = plan.feedback_globals.get(&work).into_iter().flatten();
                    let derives = plan.feedback_derives.get(&work).into_iter().flatten();
                    if globals.clone().next().is_none() && derives.clone().next().is_none() {
                        continue;
                    }
                    cases.push((
                        work,
                        Box::new(move |g: &mut Self| {
                            let mut any = g.bool(false);
                            for path in globals.clone() {
                                let target = g.global_path(path);
                                let size_of = g.size(g.size_of(target.t));
                                let pointer = g.addr(target);
                                let pointer = g.cast(pointer, PVOID);
                                let hit = g.call(
                                    "recs_ranges_overlap",
                                    &[address, size, pointer, size_of],
                                );
                                any = g.bor(any, hit);
                            }
                            for derive in derives.clone() {
                                let log = g.var(&format!("recs_reads_{derive}"));
                                let log = g.addr(log);
                                let hit = overlap(g, log, address, size, bound);
                                any = g.bor(any, hit);
                            }
                            any
                        }),
                    ));
                }
                g.reacting_switch(cases);
            },
        );
        self.define(
            "recs_feedback_membership",
            &["row", "entity", "resource", "target"],
            |g| {
                let row = g.get("row");
                let entity = g.get("entity");
                let resource = g.get("resource");
                let target = g.get("target");
                let some = g.ne(row, g.null(row.t));
                g.if_(some, |g| {
                    let hit = g.call("recs_reads_membership", &[row, entity, resource, target]);
                    g.if_(hit, |g| {
                        let yes = g.bool(true);
                        g.ret(Some(yes));
                    });
                });
                let mut cases: Vec<(usize, Box<dyn Fn(&mut Self) -> V>)> = Vec::new();
                for (&work, sources) in &plan.feedback_derives {
                    cases.push((
                        work,
                        Box::new(move |g: &mut Self| {
                            let mut any = g.bool(false);
                            for id in sources {
                                let log = g.var(&format!("recs_reads_{id}"));
                                let log = g.addr(log);
                                let hit = g.call(
                                    "recs_reads_membership",
                                    &[log, entity, resource, target],
                                );
                                any = g.bor(any, hit);
                            }
                            any
                        }),
                    ));
                }
                g.reacting_switch(cases);
            },
        );
    }

    /// A store through a bound value matches its reads by identity.
    fn feedback_store_overlap(&mut self) {
        let log = self.named("recs_read_log");
        let plog = self.ptr(log);
        let membership = self.struct_ty(
            "recs_read_membership",
            &[
                ("source", U64),
                ("target", U64),
                ("resource", U32),
                ("base", U64),
                ("size", SIZE),
            ],
        );
        let pmembership = self.ptr(membership);
        self.func(
            "recs_feedback_store_overlap",
            BOOL,
            &[plog, PVOID, SIZE],
            attr::INLINE,
        );
        self.define(
            "recs_feedback_store_overlap",
            &["log", "address", "size"],
            |g| {
                let log = g.get("log");
                let address = g.get("address");
                let size = g.get("size");
                let start = g.cast(address, U64);
                let bindings = g.g("recs_write_bindings");
                let count = g.load(g.member(bindings, "membership_count"));
                let i = g.let_("i", count);
                g.while_(
                    |g| {
                        let n = g.load(i);
                        g.ne(n, g.size(0))
                    },
                    |g| {
                        let n = g.dec(i);
                        let all = g.load(g.member(bindings, "memberships"));
                        let all = g.cast(all, pmembership);
                        let binding = g.index(all, n);
                        let base = g.load(g.member(binding, "base"));
                        let bound = g.load(g.member(binding, "size"));
                        let after = g.ge(start, base);
                        let fits = g.le(size, bound);
                        let offset = g.sub(start, base);
                        let room = g.sub(bound, size);
                        let inside = g.le(offset, room);
                        let hit = g.band(after, fits);
                        let hit = g.band(hit, inside);
                        g.if_(hit, |g| {
                            let source = g.load(g.member(binding, "source"));
                            let resource = g.load(g.member(binding, "resource"));
                            let target = g.load(g.member(binding, "target"));
                            let v = g.call(
                                "recs_reads_replaced_value",
                                &[log, source, resource, target, address, size, offset],
                            );
                            g.ret(Some(v));
                        });
                    },
                );
                let v = g.call("recs_reads_overlap", &[log, address, size]);
                g.ret(Some(v));
            },
        );
    }

    pub(super) fn feedback_bound_value_helper(&mut self) {
        let module = self.module;
        if module.host.feedback.is_empty() {
            return;
        }
        let params = ["row", "entity", "resource", "target", "address", "size"];
        self.define("recs_feedback_replaced_value", &params, |g| {
            let args: Vec<V> = params[1..].iter().map(|name| g.get(name)).collect();
            let zero = g.size(0);
            let row = g.get("row");
            let some = g.ne(row, g.null(row.t));
            let call = |g: &mut Self, log: V| {
                let mut all = vec![log];
                all.extend(args.iter().copied());
                all.push(zero);
                g.call("recs_reads_replaced_value", &all)
            };
            g.if_(some, |g| {
                let hit = call(g, row);
                g.if_(hit, |g| {
                    let yes = g.bool(true);
                    g.ret(Some(yes));
                });
            });
            let mut cases: Vec<(usize, Box<dyn Fn(&mut Self) -> V>)> = Vec::new();
            for (&work, sources) in &module.host.feedback_derives {
                let call = &call;
                cases.push((
                    work,
                    Box::new(move |g: &mut Self| {
                        let mut any = g.bool(false);
                        for derive in sources {
                            let log = g.var(&format!("recs_reads_{derive}"));
                            let log = g.addr(log);
                            let hit = call(g, log);
                            any = g.bor(any, hit);
                        }
                        any
                    }),
                ));
            }
            g.reacting_switch(cases);
        });
    }

    pub(super) fn has_pair_membership_feedback(&self) -> bool {
        self.feedback_scans
            .iter()
            .any(|&id| !self.module.scans[id].pairs.is_empty())
            || self
                .feedback_projections
                .iter()
                .any(|id| !self.module.projections[id].pairs.is_empty())
    }

    pub(super) fn composition_feedback_helpers(&mut self) {
        let module = self.module;
        let change = self.named("recs_membership_change");
        let pchange = self.ptr(change);
        let log = self.named("recs_read_log");
        let plog = self.ptr(log);
        if self.has_pair_membership_feedback() {
            self.membership_pair();
        }
        for &projection in self.feedback_projections {
            let name = format!("recs_membership_projection_{projection}");
            self.func(&name, BOOL, &[pchange, BOOL], 0);
        }
        for &projection in self.feedback_projections {
            self.feedback_projection_test(projection);
        }
        let membership = if self.has_struct("recs_read_membership") {
            self.named("recs_read_membership")
        } else {
            self.struct_ty(
                "recs_read_membership",
                &[
                    ("source", U64),
                    ("target", U64),
                    ("resource", U32),
                    ("base", U64),
                    ("size", SIZE),
                ],
            )
        };
        let pmembership = self.ptr(membership);
        self.func(
            "recs_reads_composition",
            BOOL,
            &[plog, pchange],
            attr::INLINE,
        );
        self.define("recs_reads_composition", &["reads", "change"], |g| {
            let reads = g.get("reads");
            let count = g.load(g.arrow(reads, "membership_count"));
            g.range("i", SIZE, g.size(0), count, |g| {
                let i = g.get("i");
                let all = g.load(g.arrow(reads, "memberships"));
                let all = g.cast(all, pmembership);
                let read = g.index(all, i);
                let resource = g.load(g.member(read, "resource"));
                let other = g.ne(resource, g.u32(QUERY_MEMBERSHIP.into()));
                g.if_(other, |g| g.cont());
                let target = g.load(g.member(read, "target"));
                let s = g.switch(target);
                for &id in g.feedback_scans {
                    g.case(&s, id as i128);
                    g.scope(|g| g.feedback_query_test(id));
                    g.brk();
                }
                if g.has_row_access_feedback() {
                    for (&query, plan) in &module.world_use.query_rows {
                        if plan.fixed
                            || (plan.tables.is_empty() && !module.commands.creates_tables())
                        {
                            continue;
                        }
                        for ordinal in [false, true] {
                            let id = module.scans.len() + 2 * query + usize::from(ordinal);
                            g.case(&s, id as i128);
                            g.scope(|g| g.feedback_rows_test(plan, ordinal));
                            g.brk();
                        }
                    }
                }
                g.end_switch(s);
            });
            let no = g.bool(false);
            g.ret(Some(no));
        });
        self.define("recs_feedback_composition", &["row", "change"], |g| {
            let row = g.get("row");
            let change = g.get("change");
            let some = g.ne(row, g.null(row.t));
            g.if_(some, |g| {
                let hit = g.call("recs_reads_composition", &[row, change]);
                g.if_(hit, |g| {
                    let yes = g.bool(true);
                    g.ret(Some(yes));
                });
            });
            let mut cases: Vec<(usize, Box<dyn Fn(&mut Self) -> V>)> = Vec::new();
            for (&work, sources) in &module.host.feedback_derives {
                cases.push((
                    work,
                    Box::new(move |g: &mut Self| {
                        let mut any = g.bool(false);
                        for derive in sources {
                            let log = g.var(&format!("recs_reads_{derive}"));
                            let log = g.addr(log);
                            let hit = g.call("recs_reads_composition", &[log, change]);
                            any = g.bor(any, hit);
                        }
                        any
                    }),
                ));
            }
            g.reacting_switch(cases);
        });
    }

    /// Whether `table` of the change holds `component`.
    fn change_has(&mut self, change: V, component: usize) -> V {
        let table = self.load(self.arrow(change, "table"));
        let tables = self.g("recs_tables");
        let storage = self.load(self.elem(tables, table));
        let key = self.call("recs_key_index", &[storage, self.u32(component as u64)]);
        self.ne(key, self.u32(u32::MAX.into()))
    }

    /// The membership before and after a change, from component filters.
    fn filter_terms(
        &mut self,
        change: V,
        filters: &[(usize, bool)],
        before: &mut Vec<V>,
        after: &mut Vec<V>,
    ) {
        let component = self.load(self.arrow(change, "component"));
        let add = self.load(self.arrow(change, "add_component"));
        for &(key, required) in filters {
            let present = self.change_has(change, key);
            let required = self.bool(required);
            before.push(self.eq(present, required));
            let edited = self.eq(component, self.u32(key as u64));
            let next = self.select(edited, add, present);
            after.push(self.eq(next, required));
        }
    }

    /// `if (!(table == a || table == b ...)) break;`
    fn break_unless_tables(&mut self, change: V, tables: &[usize]) {
        let table = self.load(self.arrow(change, "table"));
        let mut any = self.bool(false);
        for &id in tables {
            let same = self.eq(table, self.u32(id as u64));
            any = self.bor(any, same);
        }
        self.if_(self.not(any), |g| g.brk());
    }

    fn all(&mut self, terms: &[V]) -> V {
        let mut all = self.bool(true);
        for &term in terms {
            all = self.band(all, term);
        }
        all
    }

    /// The common start of a membership test: spawns were absent before and
    /// deleted sources are absent after.
    fn membership_bounds(&mut self, change: V) -> (Vec<V>, Vec<V>) {
        let spawn = self.load(self.arrow(change, "spawn"));
        let deleted = self.load(self.arrow(change, "deleted"));
        let source = self.load(self.arrow(change, "source"));
        let alive = self.eq(deleted, self.u64(0));
        let other = self.ne(deleted, source);
        (vec![self.not(spawn)], vec![self.bor(alive, other)])
    }

    fn feedback_rows_test(&mut self, plan: &crate::native::world::QueryRows, ordinal: bool) {
        let change = self.get("change");
        let (mut before, mut after) = self.membership_bounds(change);
        if let Some(query) = plan.query_match {
            let filters: Vec<_> = self.module.world_use.query_matches[query]
                .filters
                .iter()
                .map(|&(component, filter)| (component.index(), filter != Filter::Excluded))
                .collect();
            self.filter_terms(change, &filters, &mut before, &mut after);
        } else {
            self.break_unless_tables(change, &plan.tables);
        }
        let before = self.all(&before);
        let after = self.all(&after);
        let moved = self.ne(before, after);
        self.if_(moved, |g| {
            let yes = g.bool(true);
            g.ret(Some(yes));
        });
        if ordinal && plan.query_match.is_some() {
            let component = self.load(self.arrow(change, "component"));
            let edited = self.ne(component, self.u32(u32::MAX.into()));
            let hit = self.band(before, edited);
            self.if_(hit, |g| {
                let yes = g.bool(true);
                g.ret(Some(yes));
            });
        }
    }

    fn feedback_query_test(&mut self, id: usize) {
        let module = self.module;
        let scan = &module.scans[id];
        let change = self.get("change");
        let (mut before, mut after) = self.membership_bounds(change);
        if module.commands.migrates() {
            let filters: Vec<_> = scan
                .membership_filters
                .as_deref()
                .unwrap()
                .iter()
                .map(|&(component, required)| (component.index(), required))
                .collect();
            self.filter_terms(change, &filters, &mut before, &mut after);
        } else {
            if scan.tables.is_empty() {
                return;
            }
            self.break_unless_tables(change, &scan.tables);
        }
        for &(projection, filter) in &scan.projections {
            if filter == Filter::Optional {
                continue;
            }
            let name = format!("recs_membership_projection_{}", projection.index());
            for (terms, next) in [(&mut before, false), (&mut after, true)] {
                let active = self.all(terms);
                terms.clear();
                terms.push(self.and(active, |g| {
                    let hit = g.call(&name, &[change, g.bool(next)]);
                    if filter == Filter::Excluded {
                        g.not(hit)
                    } else {
                        hit
                    }
                }));
            }
        }
        let mut different = Vec::new();
        for term in &scan.pairs {
            let relation = term.relation.index();
            let fixed = term
                .target
                .map_or(0, |target| module.world.location(target).handle());
            let graph = self.var(&format!("r{relation}"));
            let graph = self.addr(graph);
            let pair = self.call(
                "recs_membership_pair",
                &[change, graph, self.u32(relation as u64), self.u64(fixed)],
            );
            let bit = |g: &mut Self, mask: u64| {
                let m = g.band(pair, g.u32(mask));
                g.ne(m, g.u32(0))
            };
            if term.filter != Filter::Optional {
                let was = bit(self, MATCH_BEFORE);
                let will = bit(self, MATCH_AFTER);
                if term.filter == Filter::Excluded {
                    before.push(self.not(was));
                    after.push(self.not(will));
                } else {
                    before.push(was);
                    after.push(will);
                }
            }
            if term.filter != Filter::Excluded {
                different.push(bit(self, MATCH_DIFFERENT));
            }
        }
        let before = self.all(&before);
        let after = self.all(&after);
        let moved = self.ne(before, after);
        self.if_(moved, |g| {
            let yes = g.bool(true);
            g.ret(Some(yes));
        });
        if !different.is_empty() {
            let mut any = self.bool(false);
            for d in different {
                any = self.bor(any, d);
            }
            let hit = self.band(before, any);
            self.if_(hit, |g| {
                let yes = g.bool(true);
                g.ret(Some(yes));
            });
        }
    }

    fn feedback_projection_test(&mut self, id: usize) {
        let module = self.module;
        let projection = &module.projections[&id];
        let name = format!("recs_membership_projection_{id}");
        self.define(&name, &["change", "after"], |g| {
            let change = g.get("change");
            let after = g.get("after");
            for &(key, filter) in &projection.components {
                if filter == Filter::Optional {
                    continue;
                }
                let present = if module.projections.contains_key(&key.index()) {
                    g.call(
                        &format!("recs_membership_projection_{}", key.index()),
                        &[change, after],
                    )
                } else {
                    g.feedback_component_present(change, after, key)
                };
                let excluded = g.bool(filter == Filter::Excluded);
                let fails = g.eq(present, excluded);
                g.if_(fails, |g| {
                    let no = g.bool(false);
                    g.ret(Some(no));
                });
            }
            for term in &projection.pairs {
                if term.filter == Filter::Optional {
                    continue;
                }
                let relation = term.relation.index();
                let target = term
                    .target
                    .map_or(0, |target| module.world.location(target).handle());
                let graph = g.var(&format!("r{relation}"));
                let graph = g.addr(graph);
                let pair = g.call(
                    "recs_membership_pair",
                    &[change, graph, g.u32(relation as u64), g.u64(target)],
                );
                let mask = g.select(after, g.u32(MATCH_AFTER), g.u32(MATCH_BEFORE));
                let hit = g.band(pair, mask);
                let hit = g.ne(hit, g.u32(0));
                let excluded = g.bool(term.filter == Filter::Excluded);
                let fails = g.eq(hit, excluded);
                g.if_(fails, |g| {
                    let no = g.bool(false);
                    g.ret(Some(no));
                });
            }
            let yes = g.bool(true);
            g.ret(Some(yes));
        });
    }

    fn feedback_component_present(&mut self, change: V, after: V, key: DeclId) -> V {
        let module = self.module;
        if module.commands.migrates() {
            let key = key.index();
            let component = self.load(self.arrow(change, "component"));
            let edited = self.eq(component, self.u32(key as u64));
            let edited = self.band(after, edited);
            let add = self.load(self.arrow(change, "add_component"));
            let present = self.change_has(change, key);
            return self.select(edited, add, present);
        }
        let table = self.load(self.arrow(change, "table"));
        let mut present = self.bool(false);
        for (id, storage) in module.world.tables.iter().enumerate() {
            if storage.contains(key) {
                let same = self.eq(table, self.u32(id as u64));
                present = self.bor(present, same);
            }
        }
        present
    }

    /// `recs_membership_pair(change, graph, relation, fixed)`: how a change
    /// affects the pairs of its source.
    fn membership_pair(&mut self) {
        let change = self.named("recs_membership_change");
        let pchange = self.ptr(change);
        let relation = self.named("recs_relation");
        let prelation = self.ptr(relation);
        self.func(
            "recs_membership_pair",
            U32,
            &[pchange, prelation, U32, U64],
            attr::INLINE,
        );
        self.define(
            "recs_membership_pair",
            &["change", "graph", "relation", "fixed"],
            |g| {
                let change = g.get("change");
                let graph = g.get("graph");
                let relation = g.get("relation");
                let fixed = g.get("fixed");
                let free = g.eq(fixed, g.u64(0));
                let spawn = g.load(g.arrow(change, "spawn"));
                g.if_(spawn, |g| {
                    let count = g.load(g.arrow(change, "pair_count"));
                    g.range("i", SIZE, g.size(0), count, |g| {
                        let i = g.get("i");
                        let pairs = g.load(g.arrow(change, "pairs"));
                        let pair = g.index(pairs, i);
                        let r = g.load(g.member(pair, "relation"));
                        let t = g.load(g.member(pair, "target"));
                        let same = g.eq(r, relation);
                        let target = g.eq(t, fixed);
                        let target = g.bor(free, target);
                        let hit = g.band(same, target);
                        g.if_(hit, |g| {
                            let v = g.u32(MATCH_AFTER);
                            g.ret(Some(v));
                        });
                    });
                    let none = g.u32(0);
                    g.ret(Some(none));
                });
                let edited_relation = g.load(g.arrow(change, "relation"));
                let edited = g.eq(edited_relation, relation);
                let added = g.load(g.arrow(change, "added"));
                let has_added = g.ne(added, g.u64(0));
                let fits = g.eq(fixed, added);
                let fits = g.bor(free, fits);
                let inserted = g.band(edited, has_added);
                let inserted = g.band(inserted, fits);
                let first = g.select(inserted, g.u32(MATCH_AFTER | MATCH_DIFFERENT), g.u32(0));
                let result = g.let_("result", first);
                let source = g.load(g.arrow(change, "source"));
                let deleted = g.load(g.arrow(change, "deleted"));
                let removed = g.load(g.arrow(change, "removed"));
                let start = g.call("recs_pair_first", &[graph, g.u32(0), source]);
                let row = g.let_("row", start);
                g.for_(
                    |g| {
                        let r = g.load(row);
                        g.ne(r, g.u32(0))
                    },
                    |g| {
                        let r = g.load(row);
                        let rows = g.load(g.arrow(graph, "rows"));
                        let at = g.sub(r, g.u32(1));
                        let pair = g.index(rows, at);
                        let link = g.elem(g.member(pair, "link"), g.u32(0));
                        let next = g.load(g.member(link, "next"));
                        let next = g.call("recs_pair_next", &[graph, g.u32(0), source, next]);
                        g.store(row, next);
                    },
                    |g| {
                        let r = g.load(row);
                        let rows = g.load(g.arrow(graph, "rows"));
                        let at = g.sub(r, g.u32(1));
                        let pair = g.index(rows, at);
                        let target = g.load(g.elem(g.member(pair, "endpoint"), g.u32(1)));
                        let other = g.ne(fixed, target);
                        let skip = g.band(g.not(free), other);
                        g.if_(skip, |g| g.cont());
                        let res = g.load(result);
                        let res = g.bor(res, g.u32(MATCH_BEFORE));
                        let kept = g.ne(target, deleted);
                        let not_removed = g.ne(target, removed);
                        let unaffected = g.bor(g.not(edited), not_removed);
                        let kept = g.band(kept, unaffected);
                        let bit = g.select(kept, g.u32(MATCH_AFTER), g.u32(MATCH_DIFFERENT));
                        let res = g.bor(res, bit);
                        g.store(result, res);
                        let alive = g.eq(deleted, g.u64(0));
                        let settled = g.band(g.not(edited), alive);
                        g.if_(settled, |g| g.ret(Some(res)));
                        let all = g.eq(res, g.u32(MATCH_BEFORE | MATCH_AFTER | MATCH_DIFFERENT));
                        g.if_(all, |g| g.brk());
                    },
                );
                let res = g.load(result);
                g.ret(Some(res));
            },
        );
    }

    /// Fail when a reacting command changes a membership its reaction read.
    pub(super) fn check_feedback_composition(&mut self, condition: V, change: &[(&str, V)]) {
        self.composition_change(condition, change, None);
    }

    pub(super) fn composition_change(
        &mut self,
        condition: V,
        change: &[(&str, V)],
        pair_source: Option<V>,
    ) {
        if !self.has_composition_feedback() {
            return;
        }
        let row = self.command_feedback();
        let reacting = self.get("recs_reacting");
        let reacting = self.ne(reacting, self.u32(0));
        let test = self.band(reacting, condition);
        self.if_(test, |g| {
            let ty = g.named("recs_membership_change");
            let place = g.temp(ty);
            g.clear(place);
            for &(field, value) in change {
                g.assign(g.member(place, field), value);
            }
            if let Some(entity) = pair_source {
                let table = g.slot_table(entity);
                g.store(g.member(place, "table"), table);
            }
            let pointer = g.addr(place);
            let hit = g.call("recs_feedback_composition", &[row, pointer]);
            g.if_(hit, |g| {
                let cmd = g.var("cmd");
                let site = g.load(g.member(cmd, "site"));
                g.fail("R013", site, "reaction changed one of its own sources");
            });
        });
    }

    pub(super) fn check_feedback_store(&mut self, mut place: usize, address: L, span: Span) {
        let module = self.module;
        if module.host.feedback.is_empty() {
            return;
        }
        let bound = loop {
            match module.places[place].address {
                Address::Local(local)
                    if module.storage[local.index()] == crate::native::low::Storage::Value =>
                {
                    return;
                }
                Address::Local(_) => break true,
                Address::Global(_) => break false,
                Address::Field(base, _) | Address::Index(base, _) => place = base.0,
            }
        };
        let row = self.feedback_row();
        let reacting = self.get("recs_reacting");
        let reacting = self.ne(reacting, self.u32(0));
        let failed = self.and(reacting, |g| {
            let pointer = g.addr(address);
            let pointer = g.cast(pointer, PVOID);
            let size = g.size(g.size_of(address.t));
            let bound = g.bool(bound);
            g.call("recs_feedback_write", &[row, pointer, size, bound])
        });
        self.fail_if(
            failed,
            "R013",
            "reaction wrote one of its own sources",
            span,
        );
    }

    pub(super) fn check_feedback_replacement(
        &mut self,
        condition: V,
        resource: usize,
        target: V,
        address: L,
    ) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        let row = self.command_feedback();
        let reacting = self.get("recs_reacting");
        let reacting = self.ne(reacting, self.u32(0));
        let test = self.band(reacting, condition);
        self.if_(test, |g| {
            let cmd = g.var("cmd");
            let entity = g.load(g.member(cmd, "entity"));
            let pointer = g.addr(address);
            let pointer = g.cast(pointer, PVOID);
            let size = g.size(g.size_of(address.t));
            let resource = g.u32(resource as u64);
            let hit = g.call(
                "recs_feedback_replaced_value",
                &[row, entity, resource, target, pointer, size],
            );
            g.if_(hit, |g| {
                let site = g.load(g.member(cmd, "site"));
                g.fail("R013", site, "reaction wrote one of its own sources");
            });
        });
    }

    pub(super) fn check_feedback_membership(&mut self, condition: V, resource: V, target: V) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        let row = self.command_feedback();
        let reacting = self.get("recs_reacting");
        let reacting = self.ne(reacting, self.u32(0));
        let test = self.band(reacting, condition);
        self.if_(test, |g| {
            let cmd = g.var("cmd");
            let entity = g.load(g.member(cmd, "entity"));
            let resource = g.convert(resource, U32);
            let hit = g.call("recs_feedback_membership", &[row, entity, resource, target]);
            g.if_(hit, |g| {
                let site = g.load(g.member(cmd, "site"));
                g.fail("R013", site, "reaction changed one of its own sources");
            });
        });
    }

    pub(super) fn capture_membership(&mut self, entity: V, resource: usize, target: V) {
        if self.module.host.feedback.is_empty() {
            return;
        }
        let resource = self.u32(resource as u64);
        self.record_membership(entity, resource, target);
    }

    pub(super) fn capture_value_binding(
        &mut self,
        capture: bool,
        entity: V,
        resource: usize,
        target: V,
        pointer: V,
    ) {
        if self.module.host.feedback.is_empty() || !self.module.world.dynamic {
            return;
        }
        let size = self.size(self.size_of(self.pointee(pointer.t)));
        let resource = self.u32(resource as u64);
        let some = self.ne(pointer, self.null(pointer.t));
        let address = self.cast(pointer, PVOID);
        let active = self.get("recs_active_reads");
        let reading = self.ne(active, self.null(active.t));
        if capture {
            let record = self.band(reading, some);
            self.if_(record, |g| {
                g.call(
                    "recs_record_binding",
                    &[active, entity, resource, target, address, size],
                );
            });
        }
        let reacting = self.get("recs_reacting");
        let reacting = self.ne(reacting, self.u32(0));
        let record = self.band(reacting, self.not(reading));
        let record = self.band(record, some);
        self.if_(record, |g| {
            let bindings = g.g("recs_write_bindings");
            let bindings = g.addr(bindings);
            g.call(
                "recs_record_binding",
                &[bindings, entity, resource, target, address, size],
            );
        });
    }

    pub(super) fn reset_row_feedback(&mut self) {
        if self.has_row_feedback() {
            let row = self.var("recs_feedback_row");
            self.store(row, self.null(row.t));
        }
    }
}
