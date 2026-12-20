//! Emit typed, lazy field caches for virtual component rows.
use super::{Gen, cg::*};
use crate::ir::Type;
use crate::native::low::{Address, Expression, PlaceId, Storage};
use crate::native::world::{Binding, PairTerm, STATIC_HANDLE_BASE};
use crate::syntax::ast::{DeclId, Filter};
use std::collections::BTreeSet;
impl Gen<'_> {
    // A one-field projection can keep the public record at offset zero and
    // store its cache state separately. The value slice keeps the record ABI.
    pub(super) fn scalar_projection_column(&self, id: usize) -> bool {
        let [(field, _)] = self.module.projections[&id].fields.as_slice() else {
            return false;
        };
        let host = &self.module.host;
        let field = field.index();
        !self.module.world.dynamic
            && self.module.world.entities.len() >= 32
            && !host.versioned_projections.contains(&id)
            && !host.logged_projection_fields.contains(&field)
            && !host.projection_cycles.contains(&field)
            && !matches!(
                self.module.field_types[field],
                Type::Record(_) | Type::String
            )
    }

    fn projection_locals(&self, expression: &Expression) -> BTreeSet<usize> {
        use crate::native::low::Op;
        let mut locals = BTreeSet::new();
        let mut ranges = vec![expression.code.clone()];
        while let Some(range) = ranges.pop() {
            for index in range {
                match &self.module.steps[index].op {
                    Op::Borrow(_, place, _) | Op::Read { place, .. } => {
                        if let (Some(local), _) = self.projection_place(*place) {
                            locals.insert(local);
                        }
                    }
                    Op::ShortCircuit {
                        right, otherwise, ..
                    } => {
                        ranges.push(right.clone());
                        ranges.extend(otherwise.iter().map(|(range, _)| range.clone()));
                    }
                    _ => {}
                }
            }
        }
        locals
    }

    pub(super) fn refresh_projection_read(
        &mut self,
        place: PlaceId,
        refreshed: &mut Vec<(usize, Option<u32>)>,
    ) {
        if self.module.projections.is_empty() {
            return;
        }
        if let (Some(local), field) = self.projection_place(place) {
            let projects = self
                .module
                .host
                .projection_parameters
                .contains(&(local as u32))
                || (self.module.storage[local] != Storage::Value
                    && !self.module.parameter_locals[local]
                    && matches!(self.module.local_types[local], Type::Record(owner)
                        if self.module.projections.contains_key(&owner.index())));
            if !projects {
                return;
            }
            if self.module.host.feedback.is_empty() {
                if refreshed
                    .iter()
                    .any(|&(read, head)| read == local && (head.is_none() || head == field))
                {
                    return;
                }
                refreshed.push((local, field));
            }
            self.refresh_projection_local(local, field);
        }
    }

    fn projection_place(&self, mut place: PlaceId) -> (Option<usize>, Option<u32>) {
        let mut head = None;
        loop {
            match self.module.places[place.0].address {
                Address::Local(local) => {
                    return (Some(local.index()), head);
                }
                Address::Field(base, field) => {
                    head = Some(field.index() as u32);
                    place = base;
                }
                Address::Index(base, _) => place = base,
                Address::Global(_) => return (None, head),
            }
        }
    }

    pub(super) fn projection_storage(&mut self) {
        let m = self.module;
        if m.projections.is_empty() {
            return;
        }
        let h = &m.host;
        for name in [
            "recs_projection_epoch",
            "recs_projection_structure",
            "recs_ui_model_structure",
        ] {
            self.global(name, U64, Some(self.u64(1).v));
        }
        let write = self.struct_ty(
            "recs_projection_write",
            &[("before", U64), ("address", PVOID), ("size", SIZE)],
        );
        for v in h
            .projection_field_routes
            .values()
            .chain(h.projection_fixed_routes.values())
            .collect::<BTreeSet<_>>()
        {
            self.global(&format!("recs_projection_version_{v}"), U64, None);
            if h.projection_point_versions.contains(v) {
                self.global(&format!("recs_projection_write_{v}"), write, None);
            }
        }
        self.struct_ty(
            "recs_projection_reference",
            &[("row", PVOID), ("refresh", PVOID), ("field", U32)],
        );
        self.func("recs_next_projection_epoch", U64, &[], attr::INLINE);
        self.func("recs_invalidate_projections", VOID, &[], attr::INLINE);
        let slots = m.world.entities.len().max(1) as u64;
        let mut limit = u32::MAX as u64;
        for (&id, plan) in &m.projections {
            let ty = self.rty(Type::Record(DeclId::from_index(id)));
            let ptr = self.ptr(ty);
            let mut fields = vec![("value".to_owned(), ty)];
            if m.world.dynamic {
                fields.push(("entity".into(), U64));
            }
            if h.versioned_projections.contains(&id) {
                fields.extend([("published".into(), ty), ("published_version".into(), U64)]);
            }
            for (f, _) in &plan.fields {
                let k = f.index();
                if self.scalar_projection_column(id) {
                    let a = self.array(U64, slots);
                    self.global(&format!("recs_projection_cache_{k}"), a, None);
                    if h.projection_row_fields.contains(&k) {
                        self.global(&format!("recs_projection_input_{k}"), a, None);
                    }
                    continue;
                }
                fields.push((format!("version_{k}"), U64));
                if h.logged_projection_fields.contains(&k) {
                    fields.push((format!("reads_{k}"), self.named("recs_read_log")));
                }
                if h.projection_cycles.contains(&k) {
                    fields.push((format!("evaluating_{k}"), BOOL));
                }
                if h.projection_row_fields.contains(&k) {
                    fields.push((format!("input_version_{k}"), U64));
                }
            }
            let fields: Vec<_> = fields.iter().map(|(n, t)| (n.as_str(), *t)).collect();
            let row = self.struct_ty(&format!("recs_projection_{id}"), &fields);
            let p = self.ptr(row);
            limit = limit.min(i64::MAX as u64 / self.size_of(row).max(1));
            let a = self.array(row, slots);
            let image = self.global(&format!("recs_projection_image_{id}"), a, None);
            let base = self.global(&format!("recs_projection_rows_{id}"), p, Some(image.p));
            if !m.commands.has_spawn() {
                self.constant(base);
            }
            let name = format!("recs_find_{id}");
            let implementation = format!("{name}_impl");
            self.func(&implementation, ptr, &[U64, BOOL], 0);
            self.func(&name, ptr, &[U64], attr::INLINE);
            self.define(&name, &["e"], |g| {
                let v = g.call(&implementation, &[g.get("e"), g.bool(true)]);
                g.ret(Some(v));
            });
            for (field, _) in &plan.fields {
                self.func(
                    &format!("recs_refresh_projection_{}", field.index()),
                    VOID,
                    &[p],
                    0,
                );
            }
            if !h.projection_parameters.is_empty() {
                self.func(
                    &format!("recs_refresh_projected_{id}"),
                    VOID,
                    &[PVOID, U32],
                    0,
                );
            }
        }
        if h.reconciles_projections() {
            self.func("recs_mark_projection_membership", VOID, &[U64], 0);
            self.func("recs_reconcile_projections", VOID, &[], 0);
        }
        if !h.versioned_projections.is_empty() {
            self.func("recs_publish_projection_changes", VOID, &[], 0);
        }
        if m.commands.has_spawn() {
            let cap = self.global("recs_projection_capacity", U32, Some(self.u32(slots).v));
            self.func("recs_grow_projections", VOID, &[U32, PCHAR], 0);
            self.define("recs_grow_projections", &["count", "site"], |g| {
                let old = g.load(cap);
                let n = g.get("count");
                let site = g.get("site");
                g.if_(g.le(n, old), |g| g.ret(None));
                g.if_(g.gt(n, g.u32(limit)), |g| {
                    g.call("recs_storage_error", &[site]);
                    g.unreachable();
                });
                let capacity = g.call("recs_capacity", &[old, n, g.size(limit)]);
                let added = g.sub(capacity, g.cast(old, SIZE));
                for id in m.projections.keys() {
                    let ptr = g.g(&format!("recs_projection_rows_{id}"));
                    let image = g.addr(g.g(&format!("recs_projection_image_{id}")));
                    g.grow(ptr, image, old, capacity, site);
                    let start = g.elem(ptr, old);
                    let bytes = g.mul(added, g.size(g.size_of(start.t)));
                    let dst = g.addr(start);
                    g.memset(dst, 0, bytes);
                }
                g.assign(cap, capacity);
            });
        }
    }

    fn projection_pair(&mut self, term: PairTerm, entity: V) -> V {
        let id = term.relation.index();
        let graph = self.graph(id);
        if let Some(target) = term.target {
            let handle = self.module.world.location(target).handle();
            self.call(
                "recs_pair_find",
                &[
                    graph,
                    entity,
                    self.u64(handle),
                    self.bool(self.module.relations[&id].exclusive),
                ],
            )
        } else {
            self.call("recs_pair_first", &[graph, self.u32(0), entity])
        }
    }

    pub(super) fn projection_helpers(&mut self) {
        let m = self.module;
        if m.projections.is_empty() {
            return;
        }
        self.define("recs_next_projection_epoch", &[], |g| {
            let epoch = g.g("recs_projection_epoch");
            let at = g.cstr("projection cache");
            g.fail_at(
                g.eq(g.load(epoch), g.u64(u64::MAX)),
                "R017",
                "change version overflow",
                at,
            );
            g.inc(epoch);
            for &derive in &m.host.projection_derives {
                g.invalidate_derivation(derive);
            }
            if !m.host.row_reactions.is_empty() {
                g.set("recs_rows_dirty", g.bool(true));
            }
            g.ret(Some(g.load(epoch)));
        });
        self.define("recs_invalidate_projections", &[], |g| {
            let epoch = g.call("recs_next_projection_epoch", &[]);
            g.set("recs_projection_structure", epoch);
        });
        for (&id, plan) in &m.projections {
            self.define(&format!("recs_find_{id}_impl"), &["entity", "track"], |g| {
                let entity = g.get("entity");
                let track = g.get("track");
                let ptr = g.column_pointer(DeclId::from_index(id));
                let absent = |g: &mut Self| g.ret(Some(g.null(ptr)));
                if m.host.uses_subscriptions() && m.world.dynamic {
                    g.if_(track, |g| {
                        for &(key, filter) in &plan.components {
                            if filter != Filter::Optional
                                && !m.projections.contains_key(&key.index())
                            {
                                g.capture_membership(entity, key.index(), g.u64(0));
                            }
                        }
                        for term in &plan.pairs {
                            if term.filter != Filter::Optional {
                                let target =
                                    term.target.map_or(0, |t| m.world.location(t).handle());
                                g.capture_membership(entity, term.relation.index(), g.u64(target));
                            }
                        }
                    });
                }
                let index = g.cast(entity, U32);
                let components: Vec<_> = plan
                    .components
                    .iter()
                    .copied()
                    .filter(|(k, f)| {
                        *f != Filter::Optional && !m.projections.contains_key(&k.index())
                    })
                    .collect();
                let mask: Vec<_> =
                    m.world
                        .tables
                        .iter()
                        .map(|t| {
                            u8::from(components.iter().all(|&(key, filter)| {
                                t.contains(key) != (filter == Filter::Excluded)
                            }))
                        })
                        .collect();
                let table = if m.world.dynamic {
                    let slot = g.call("recs_live_slot", &[entity]);
                    g.if_(g.not(slot), absent);
                    Some(g.load(g.arrow(slot, "table")))
                } else {
                    let offset = g.sub(entity, g.u64(STATIC_HANDLE_BASE));
                    g.if_(g.ge(offset, g.u64(m.world.entities.len() as u64)), absent);
                    if mask.contains(&0) && !m.world.entities.is_empty() {
                        let loc = g.elem(g.g("recs_locations"), index);
                        Some(g.load(if m.world_use.location_rows {
                            g.member(loc, "table")
                        } else {
                            loc
                        }))
                    } else {
                        None
                    }
                };
                if let Some(table) = table {
                    let known = g.lt(table, g.u32(mask.len() as u64));
                    if mask.contains(&0) {
                        let data = g.table_global(
                            &format!("recs_projection_tables_{id}"),
                            U8,
                            &mask,
                            true,
                        );
                        g.if_(known, |g| {
                            g.if_(g.eq(g.load(g.elem(data, table)), g.u8(0)), absent)
                        });
                    }
                    if m.commands.creates_tables() && !components.is_empty() {
                        g.if_(g.not(known), |g| {
                            let t = g.table_at(table);
                            for (key, filter) in components {
                                let c = g.call("recs_key_index", &[t, g.u32(key.index() as u64)]);
                                g.if_(
                                    g.eq(
                                        g.eq(c, g.u32(u32::MAX as u64)),
                                        g.bool(filter != Filter::Excluded),
                                    ),
                                    absent,
                                );
                            }
                        });
                    }
                }
                for &(key, filter) in &plan.components {
                    if filter != Filter::Optional && m.projections.contains_key(&key.index()) {
                        let v =
                            g.call(&format!("recs_find_{}_impl", key.index()), &[entity, track]);
                        g.if_(g.eq(g.truth(v), g.bool(filter == Filter::Excluded)), absent);
                    }
                }
                for term in &plan.pairs {
                    if term.filter != Filter::Optional {
                        let v = g.projection_pair(*term, entity);
                        g.if_(
                            g.eq(g.truth(v), g.bool(term.filter == Filter::Excluded)),
                            absent,
                        );
                    }
                }
                let row = g.elem(g.g(&format!("recs_projection_rows_{id}")), index);
                if m.world.dynamic {
                    g.store(g.member(row, "entity"), entity);
                }
                let addr = g.addr(g.member(row, "value"));
                g.ret(Some(addr));
            });
            for (f, expr) in &plan.fields {
                let field = f.index();
                self.define(&format!("recs_refresh_projection_{field}"), &["row"], |g| {
                    g.projection_field(id, field, expr)
                });
            }
            if !m.host.projection_parameters.is_empty() {
                self.define(
                    &format!("recs_refresh_projected_{id}"),
                    &["row", "field"],
                    |g| {
                        let field = g.get("field");
                        for (f, _) in &plan.fields {
                            let k = f.index();
                            let run = g.bor(
                                g.eq(field, g.u32(k as u64)),
                                g.eq(field, g.u32(u32::MAX as u64)),
                            );
                            g.if_(run, |g| {
                                g.call(&format!("recs_refresh_projection_{k}"), &[g.get("row")]);
                            });
                        }
                    },
                );
            }
        }
        self.projection_membership_helpers();
        self.projection_change_helpers();
    }
    fn projection_field(&mut self, id: usize, k: usize, expr: &Expression) {
        let m = self.module;
        let h = &m.host;
        let plan = &m.projections[&id];
        let row = self.get("row");
        let column = self.scalar_projection_column(id);
        let slot = if m.world.dynamic {
            self.zero(SIZE)
        } else {
            let base = self.get(&format!("recs_projection_rows_{id}"));
            let bytes = self.sub(self.cast(row, SIZE), self.cast(base, SIZE));
            self.div(bytes, self.size(self.size_of(self.pointee(row.t))))
        };
        let cached = if column {
            self.elem(self.g(&format!("recs_projection_cache_{k}")), slot)
        } else {
            self.arrow(row, &format!("version_{k}"))
        };
        let old = self.load(cached);
        let mut fixed = self.get(if h.ui_isolated_fields.contains(&k) {
            "recs_ui_model_structure"
        } else {
            "recs_projection_structure"
        });
        if let Some(route) = h.projection_fixed_routes.get(&k) {
            let v = self.get(&format!("recs_projection_version_{route}"));
            fixed = self.select(self.gt(v, fixed), v, fixed);
        }
        if h.projection_row_fields.contains(&k) {
            let input = if column {
                self.elem(self.g(&format!("recs_projection_input_{k}")), slot)
            } else {
                self.arrow(row, &format!("input_version_{k}"))
            };
            let v = self.load(input);
            fixed = self.select(self.gt(v, fixed), v, fixed);
        }
        let version = if let Some(route) = h.projection_field_routes.get(&k) {
            let v = self.get(&format!("recs_projection_version_{route}"));
            self.select(self.gt(v, fixed), v, fixed)
        } else {
            fixed
        };
        let feedback = h.feedback_projection_fields.contains(&k);
        let log = h
            .logged_projection_fields
            .contains(&k)
            .then(|| self.addr(self.arrow(row, &format!("reads_{k}"))));
        let done = |g: &mut Self| {
            if feedback {
                g.call("recs_include_reads", &[log.unwrap()]);
            }
            g.ret(None);
        };
        self.if_(self.eq(old, version), done);
        if h.projection_point_fields.contains(&k) {
            let route = h.projection_field_routes[&k];
            let w = self.g(&format!("recs_projection_write_{route}"));
            let before = self.load(self.member(w, "before"));
            let disjoint = self.band(self.ge(old, fixed), self.ge(old, before));
            self.if_(disjoint, |g| {
                let overlap = g.call(
                    "recs_reads_overlap",
                    &[
                        log.unwrap(),
                        g.load(g.member(w, "address")),
                        g.load(g.member(w, "size")),
                    ],
                );
                g.if_(g.not(overlap), |g| {
                    g.store(cached, version);
                    done(g);
                });
            });
        }
        if self.hooks().refresh {
            self.runtime("recs_test_refresh", VOID, &[U32]);
            self.call("recs_test_refresh", &[self.u32(k as u64)]);
        }
        let cyclic = h
            .projection_cycles
            .contains(&k)
            .then(|| self.arrow(row, &format!("evaluating_{k}")));
        if let Some(flag) = cyclic {
            self.fail_if(
                self.load(flag),
                "R015",
                "cyclic projection dependency",
                m.steps[expr.code.start].span,
            );
            self.store(flag, self.bool(true));
        }
        let previous = log.map(|reads| {
            let old = self.get("recs_active_reads");
            self.call("recs_begin_reads", &[reads]);
            self.set("recs_active_reads", reads);
            let capture = (!h.scoped_projection_captures.is_empty()).then(|| {
                let c = self.get("recs_projection_capture");
                let scope = if h.scoped_projection_captures.contains(&k) {
                    k + 1
                } else {
                    0
                };
                self.set("recs_projection_capture", self.u32(scope as u64));
                c
            });
            (reads, old, capture)
        });
        let locals = self.projection_locals(expr);
        let entity = if m.world.dynamic {
            self.load(self.arrow(row, "entity"))
        } else {
            self.add(self.u64(STATIC_HANDLE_BASE), self.cast(slot, U64))
        };
        let mut pairs = std::collections::BTreeMap::new();
        for &(local, binding) in &plan.bindings {
            let i = local.index();
            if !locals.contains(&i) {
                continue;
            }
            let value = match binding {
                Binding::Source => entity,
                Binding::Column(c) => {
                    let key = c.index();
                    if feedback && m.world.dynamic && !m.projections.contains_key(&key) {
                        self.capture_membership(entity, key, self.u64(0));
                    }
                    let mut args = vec![entity];
                    if h.point_version_components.contains(&key) {
                        args.extend([self.null(PVOID); 2]);
                    }
                    self.call(&format!("recs_find_{key}"), &args)
                }
                Binding::PairData { term, .. } | Binding::PairTarget(term) => {
                    let desc = *plan.pairs.iter().find(|p| p.index == term).unwrap();
                    let key = desc.relation.index();
                    let p = *pairs.entry(term).or_insert_with(|| {
                        let p = self.projection_pair(desc, entity);
                        if feedback && m.world.dynamic {
                            let t = desc.target.map_or(0, |t| m.world.location(t).handle());
                            self.capture_membership(entity, key, self.u64(t));
                        }
                        p
                    });
                    if matches!(binding, Binding::PairData { .. }) {
                        let values = self.g(&format!("r{key}_values"));
                        let t = self.rty(m.local_types[i]);
                        let ptr = self.ptr(t);
                        self.ternary(
                            self.truth(p),
                            |g| {
                                let index = g.sub(p, g.u32(1));
                                g.addr(g.elem(values, index))
                            },
                            |g| g.null(ptr),
                        )
                    } else {
                        let graph = self.graph(key);
                        self.ternary(
                            self.truth(p),
                            |g| g.pair_endpoint(graph, p, 1),
                            |g| g.u64(0),
                        )
                    }
                }
            };
            self.let_(&format!("l{i}"), value);
        }
        self.temps(expr.temps.clone());
        self.steps(expr.code.clone());
        if let Some((reads, old, capture)) = previous {
            self.set("recs_active_reads", old);
            if let Some(c) = capture {
                self.set("recs_projection_capture", c);
            }
            self.call("recs_finish_reads", &[reads]);
            if feedback {
                self.call("recs_include_reads", &[reads]);
            }
        }
        let dst = self.member(self.arrow(row, "value"), &format!("m{k}"));
        self.drop_value(m.field_types[k], dst);
        self.store(dst, self.tv(expr.result));
        self.store(cached, version);
        if let Some(flag) = cyclic {
            self.store(flag, self.bool(false));
        }
    }

    pub(super) fn refresh_projection_local(&mut self, index: usize, head: Option<u32>) {
        let m = self.module;
        if m.host.projection_parameters.contains(&(index as u32)) {
            let p = self.var(&format!("p{index}"));
            let f = self.load(self.member(p, "refresh"));
            self.if_(self.truth(f), |g| {
                let ty = g.fn_ty(VOID, vec![PVOID, U32]);
                let field = g.load(g.member(p, "field"));
                let which = g.select(
                    g.eq(field, g.u32(u32::MAX as u64)),
                    g.u32(head.unwrap_or(u32::MAX) as u64),
                    field,
                );
                g.call_ptr(f, ty, &[g.load(g.member(p, "row")), which]);
            });
        } else if m.storage[index] != Storage::Value
            && !m.parameter_locals[index]
            && let Type::Record(owner) = m.local_types[index]
            && m.projections.contains_key(&owner.index())
        {
            let row = self.get(&format!("l{index}"));
            for field in head.map_or_else(|| m.records[owner.index()].clone(), |f| f..f + 1) {
                self.call(&format!("recs_refresh_projection_{field}"), &[row]);
            }
        }
    }

    pub(super) fn projection_argument(&mut self, arg: usize) -> V {
        let ty = self.named("recs_projection_reference");
        let Some(&place) = self.module.host.projection_arguments.get(&arg) else {
            return self.zero(ty);
        };
        let (local, field) = self.projection_place(place);
        let local = local.unwrap();
        let which = self.u32(field.unwrap_or(u32::MAX) as u64);
        if self
            .module
            .host
            .projection_parameters
            .contains(&(local as u32))
        {
            let p = self.var(&format!("p{local}"));
            let field = self.load(self.member(p, "field"));
            let next = self.select(self.eq(field, self.u32(u32::MAX as u64)), which, field);
            return self.record(
                ty,
                &[
                    ("row", self.load(self.member(p, "row"))),
                    ("refresh", self.load(self.member(p, "refresh"))),
                    ("field", next),
                ],
            );
        }
        let Type::Record(id) = self.module.local_types[local] else {
            unreachable!()
        };
        self.record(
            ty,
            &[
                ("row", self.get(&format!("l{local}"))),
                (
                    "refresh",
                    self.fn_addr(&format!("recs_refresh_projected_{}", id.index())),
                ),
                ("field", which),
            ],
        )
    }

    pub(super) fn bind_scan_projections(&mut self, id: usize, repeat: &str) {
        let scan = &self.module.scans[id];
        if scan.projections.is_empty() {
            return;
        }
        let row = self.get(&format!("q{id}_row"));
        let entity = self.load(self.elem(self.var(&format!("q{id}_virtual_sources")), row));
        let mut bound = std::collections::BTreeMap::new();
        for &(key, filter) in &scan.projections {
            let k = key.index();
            let ptr = *bound.entry(k).or_insert_with(|| {
                let track = filter == Filter::Optional || scan.membership_filters.is_none();
                self.call(&format!("recs_find_{k}_impl"), &[entity, self.bool(track)])
            });
            if filter != Filter::Optional {
                self.goto_if(
                    self.eq(self.truth(ptr), self.bool(filter == Filter::Excluded)),
                    repeat,
                );
            }
            if filter == Filter::Changed {
                let ty = self.named(&format!("recs_projection_{k}"));
                let p = self.ptr(ty);
                let version = self.load(self.arrow(self.cast(ptr, p), "published_version"));
                let skip = self.band(
                    self.get(&format!("q{id}_seen")),
                    self.le(version, self.get(&format!("q{id}_last"))),
                );
                self.goto_if(skip, repeat);
            }
        }
        for &(local, binding) in &scan.bindings {
            if let Binding::Column(key) = binding
                && let Some(&ptr) = bound.get(&key.index())
                && self.module.world_use.locals[local.index()]
            {
                self.set(&format!("l{}", local.index()), ptr);
            }
        }
    }
    fn release_projection(&mut self, id: usize, row: L, published: bool) {
        let t = Type::Record(DeclId::from_index(id));
        let value = self.member(row, "value");
        self.drop_value(t, value);
        for (f, _) in &self.module.projections[&id].fields {
            let k = f.index();
            if self.module.host.logged_projection_fields.contains(&k) {
                let log = self.member(row, &format!("reads_{k}"));
                let ptr = self.addr(log);
                self.call("recs_drop_reads", &[ptr]);
                if !published {
                    self.store(log, self.zero(log.t));
                }
            }
            if !published {
                self.store(self.member(row, &format!("version_{k}")), self.u64(0));
            }
        }
        if published {
            if self.module.host.versioned_projections.contains(&id) {
                self.drop_value(t, self.member(row, "published"));
            }
        } else {
            self.store(value, self.zero(value.t));
            self.store(self.member(row, "entity"), self.u64(0));
        }
    }

    pub(super) fn clear_projection_rows(&mut self, index: V) {
        for &id in self.module.projections.keys() {
            let row = self.elem(self.g(&format!("recs_projection_rows_{id}")), index);
            self.release_projection(id, row, true);
            self.store(row, self.zero(row.t));
        }
    }

    pub(super) fn drop_projections(&mut self) {
        let m = self.module;
        if m.host.reconciles_projections() {
            self.call("free", &[self.get("recs_projection_dirty")]);
        }
        for (&id, plan) in &m.projections {
            let rows = self.g(&format!("recs_projection_rows_{id}"));
            if m.layouts.get(Type::Record(DeclId::from_index(id))).owned
                || plan
                    .fields
                    .iter()
                    .any(|(f, _)| m.host.logged_projection_fields.contains(&f.index()))
            {
                let n = if m.commands.has_spawn() {
                    self.get("recs_projection_capacity")
                } else {
                    self.u32(m.world.entities.len() as u64)
                };
                self.range("i", U32, self.u32(0), n, |g| {
                    g.release_projection(id, g.elem(rows, g.get("i")), true)
                });
            }
            if m.commands.has_spawn() {
                let image = self.addr(self.g(&format!("recs_projection_image_{id}")));
                let p = self.load(rows);
                self.if_(self.ne(p, image), |g| {
                    g.call("free", &[p]);
                });
            }
        }
    }

    fn projection_membership_helpers(&mut self) {
        let h = &self.module.host;
        if !h.reconciles_projections() {
            return;
        }
        let p = self.ptr(U64);
        let dirty = self.global("recs_projection_dirty", p, None);
        let count = self.global("recs_projection_dirty_count", SIZE, None);
        let capacity = self.global("recs_projection_dirty_capacity", SIZE, None);
        self.define("recs_mark_projection_membership", &["entity"], |g| {
            let e = g.get("entity");
            let slot = g.elem(g.g("recs_slots"), g.cast(e, U32));
            let flag = g.member(slot, "projection_dirty");
            g.if_(g.load(flag), |g| g.ret(None));
            let n = g.load(count);
            let cap = g.load(capacity);
            g.if_(g.eq(n, cap), |g| {
                let limit = g.size(i64::MAX as u64 / 8);
                let site = g.cstr("projection membership");
                g.if_(g.eq(n, limit), |g| {
                    g.call("recs_storage_error", &[site]);
                    g.unreachable();
                });
                let next = g.add(n, g.size(1));
                let new = g.call("recs_capacity", &[cap, next, limit]);
                g.grow(dirty, g.null(p), n, new, site);
                g.store(capacity, new);
            });
            g.store(flag, g.bool(true));
            g.store(g.elem(dirty, n), e);
            g.inc(count);
        });
        self.define("recs_reconcile_projections", &[], |g| {
            g.range("i", SIZE, g.size(0), g.load(count), |g| {
                let e = g.load(g.elem(dirty, g.get("i")));
                let index = g.cast(e, U32);
                let slot = g.elem(g.g("recs_slots"), index);
                g.store(g.member(slot, "projection_dirty"), g.bool(false));
                let live = g.call("recs_live_slot", &[e]);
                g.if_(g.not(live), |g| g.cont());
                for &id in &h.owned_projections {
                    let row = g.elem(g.g(&format!("recs_projection_rows_{id}")), index);
                    let active = g.load(g.member(row, "entity"));
                    g.if_(g.truth(active), |g| {
                        let found = g.call(&format!("recs_find_{id}"), &[e]);
                        g.if_(g.not(found), |g| g.release_projection(id, row, false));
                    });
                }
            });
            g.store(count, g.size(0));
        });
    }

    fn projection_change_helpers(&mut self) {
        let m = self.module;
        if m.host.versioned_projections.is_empty() {
            return;
        }
        let published = self.global("recs_projection_published_epoch", U64, None);
        self.define("recs_publish_projection_changes", &[], |g| {
            let epoch = g.get("recs_projection_epoch");
            let last = g.load(published);
            g.if_(g.eq(epoch, last), |g| g.ret(None));
            let initial = g.eq(last, g.u64(0));
            g.store(published, epoch);
            let changed = g.let_("changed", g.bool(false));
            let count = if m.world.dynamic {
                g.get("recs_slot_count")
            } else {
                g.u32(m.world.entities.len() as u64)
            };
            for &id in &m.host.versioned_projections {
                let ty = Type::Record(DeclId::from_index(id));
                let mut n = count;
                let writers = m.host.static_projection_changes.get(&id).and_then(|slots| {
                    n = g.select(initial, count, g.u32(slots.len() as u64));
                    if slots.is_empty() {
                        return None;
                    }
                    let bytes: Vec<_> = slots.iter().flat_map(|i| i.to_le_bytes()).collect();
                    Some(g.table_global(
                        &format!("recs_projection_writers_{id}"),
                        U32,
                        &bytes,
                        true,
                    ))
                });
                g.range("i", U32, g.u32(0), n, |g| {
                    let i = g.get("i");
                    let index = if let Some(data) = writers {
                        g.ternary(initial, |_| i, |g| g.load(g.elem(data, i)))
                    } else {
                        i
                    };
                    let e = if m.world.dynamic {
                        let slot = g.elem(g.g("recs_slots"), index);
                        let generation = g.load(g.member(slot, "generation"));
                        let high = g.shl(g.cast(generation, U64), g.u64(32));
                        g.bor(high, g.cast(index, U64))
                    } else {
                        g.add(g.u64(STATIC_HANDLE_BASE), g.cast(index, U64))
                    };
                    let row = g.elem(g.g(&format!("recs_projection_rows_{id}")), index);
                    let prev = g.member(row, "published");
                    let version = g.member(row, "published_version");
                    let seen = g.load(version);
                    let found = g.call(&format!("recs_find_{id}"), &[e]);
                    g.if_(g.not(found), |g| {
                        g.if_(g.truth(seen), |g| {
                            g.drop_value(ty, prev);
                            g.store(prev, g.zero(prev.t));
                            g.store(version, g.u64(0));
                        });
                        g.cont();
                    });
                    let ptr = g.addr(row);
                    for (f, _) in &m.projections[&id].fields {
                        g.call(&format!("recs_refresh_projection_{}", f.index()), &[ptr]);
                    }
                    let value = g.member(row, "value");
                    let equal = g.derived_equal(ty, value, prev);
                    let update = g.bor(g.not(seen), g.not(equal));
                    g.if_(update, |g| {
                        let change = g.g("recs_change_version");
                        g.if_(g.not(g.load(changed)), |g| {
                            let at = g.cstr("projection changes");
                            g.fail_at(
                                g.eq(g.load(change), g.u64(u64::MAX)),
                                "R017",
                                "change version overflow",
                                at,
                            );
                            g.inc(change);
                            g.store(changed, g.bool(true));
                        });
                        g.drop_value(ty, prev);
                        g.retain_value(ty, value);
                        g.store(prev, g.load(value));
                        g.store(version, g.load(change));
                    });
                });
            }
        });
    }

    pub(super) fn publish_projection_changes(&mut self) {
        if !self.module.host.versioned_projections.is_empty() {
            self.call("recs_publish_projection_changes", &[]);
        }
    }
}
