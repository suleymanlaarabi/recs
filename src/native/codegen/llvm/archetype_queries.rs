use super::super::bindings::scan_column;
use super::Gen;
use super::cg::*;
use crate::native::world::{Availability, Handles};
use crate::syntax::ast::{DeclId, Filter};

impl Gen<'_> {
    pub(super) fn archetype_queries(&mut self) {
        let queries = &self.module.world_use.query_matches;
        let dynamic = self.module.commands.creates_tables();
        let table = self.named("recs_table");
        let ptable = self.ptr(table);
        // Register a newly interned table from immutable descriptors. The
        // hot scan still uses its own typed, prebound match array.
        let descriptor = self.struct_ty(
            "recs_query_plan",
            &[
                ("data", PVOID),
                ("image", PVOID),
                ("count", PVOID),
                ("capacity", PVOID),
                ("keys", PVOID),
                ("filters", SIZE),
                ("columns", SIZE),
                ("stride", SIZE),
            ],
        );
        assert_eq!(self.size_of(descriptor), 64);
        let mut plans = Vec::new();
        for (id, plan) in queries.iter().enumerate() {
            let names: Vec<_> = plan.columns.iter().map(|key| format!("c{key}")).collect();
            let mut fields = vec![("table", ptable)];
            fields.extend(names.iter().map(|name| (name.as_str(), U32)));
            let ty = self.struct_ty(&format!("recs_match_{id}"), &fields);
            let ptr = self.ptr(ty);
            let mut items = Vec::new();
            for &t in &plan.tables {
                let mut values = vec![self.g(&format!("recs_table_{t}")).p];
                for &key in &plan.columns {
                    let col = self.module.world.tables[t].signature_index(DeclId::from_index(key));
                    values.push(self.u32(col.map_or(u32::MAX as u64, |i| i as u64)).v);
                }
                items.push(self.const_struct(ty, &mut values));
            }
            let name = format!("recs_matches_{id}");
            let count = items.len() as u64;
            let image = if items.is_empty() {
                self.null(ptr)
            } else {
                let init = self.const_array(ty, &mut items);
                let array = self.array(ty, count);
                let data = self.global(&format!("{name}_image"), array, Some(init));
                self.constant(data);
                V { v: data.p, t: ptr }
            };

            let matches = self.global(&name, ptr, Some(image.v));
            let length = self.global(&format!("{name}_count"), SIZE, Some(self.size(count).v));
            if !dynamic {
                self.constant(matches);
                self.constant(length);
                continue;
            }
            let capacity = self.global(&format!("{name}_capacity"), SIZE, Some(self.size(count).v));
            let mut keys = Vec::new();
            for &(key, filter) in &plan.filters {
                keys.extend((key.index() as u32).to_le_bytes());
                keys.extend(u32::from(filter == Filter::Excluded).to_le_bytes());
            }
            for &key in &plan.columns {
                keys.extend((key as u32).to_le_bytes());
            }
            let keys = self.table_global(&format!("{name}_keys"), U32, &keys, true);
            plans.push(self.const_struct(
                descriptor,
                &mut [
                    matches.p,
                    image.v,
                    length.p,
                    capacity.p,
                    keys.p,
                    self.size(plan.filters.len() as u64).v,
                    self.size(plan.columns.len() as u64).v,
                    self.size(self.size_of(ty)).v,
                ],
            ));
        }
        if dynamic {
            let count = plans.len() as u64;
            let ty = self.array(descriptor, count);
            let init = self.const_array(descriptor, &mut plans);
            let plans = self.global("recs_query_plans", ty, Some(init));
            let count = self.global("recs_query_count", SIZE, Some(self.size(count).v));
            for global in [plans, count] {
                self.constant(global);
                self.export(global);
            }
        }
    }

    pub(super) fn archetype_scan_setup(&mut self, id: usize, end: usize) {
        let plan = &self.module.world_use.scans[id];
        let query = plan.query_match;
        self.label(&format!("q{id}_setup"));
        let t = self.get(&format!("q{id}_table"));
        let n = self.get(&format!("recs_matches_{query}_count"));
        self.goto_if(self.eq(t, n), &format!("b{end}"));
        let item = self.elem(self.var(&format!("recs_matches_{query}")), t);
        let table = self.load(self.member(item, "table"));
        self.let_(&format!("q{id}_storage"), table);
        let tid = self.load(self.arrow(table, "id"));
        let advance = format!("q{id}_advance");
        if let Some((scan, tables)) = &self.module.pose_tables
            && *scan == id
        {
            let bytes: Vec<_> = tables.iter().map(|&v| u8::from(v)).collect();
            let mask = self.table_global(&format!("q{id}_pose_tables"), U8, &bytes, true);
            self.if_(self.lt(tid, self.u32(bytes.len() as u64)), |g| {
                let nodes = g.load(g.member(g.var("eng_scene"), "node_count"));
                let dirty = g.band(g.get("eng_dirty"), g.u32(64));
                let clean = g.eq(dirty, g.u32(0));
                let unused = g.eq(g.load(g.elem(mask, tid)), g.zero(U8));
                let clean_pose = g.band(clean, g.ne(nodes, g.zero(nodes.t)));
                let skip = g.band(unused, clean_pose);
                g.goto_if(skip, &advance);
            });
        }
        if self.mesh_runs.contains_key(&id) {
            self.select_mesh_run(id, tid);
        }
        let count = self.load(self.arrow(table, "count"));
        self.goto_if(self.eq(count, self.u32(0)), &advance);
        self.set(&format!("q{id}_row"), self.u32(0));
        self.bind_archetype_scan(id, item, table, count, true);
        self.goto(&format!("q{id}_body"));
    }

    pub(super) fn bind_archetype_scan(
        &mut self,
        id: usize,
        item: L,
        table: V,
        count: V,
        open: bool,
    ) {
        self.set(&format!("q{id}_count"), count);
        self.bind_prefetch(id, count);
        let plan = &self.module.world_use.scans[id];
        if plan.virtual_sources {
            self.set(
                &format!("q{id}_virtual_sources"),
                self.load(self.arrow(table, "entities")),
            );
        }
        if matches!(plan.source, Handles::Indirect(_)) {
            self.set(
                &format!("q{id}_entities"),
                self.load(self.arrow(table, "entities")),
            );
        }
        let changes = &self.module.host.scans[id];
        let versions = |g: &mut Self, key: usize| {
            let col = g.load(g.member(item, &format!("c{key}")));
            let entry = g.entry_at(table, col);
            g.load(g.arrow(entry, "versions"))
        };
        if changes.tracked() {
            let columns: Vec<_> = changes
                .changed
                .iter()
                .map(|&key| versions(self, key))
                .collect();
            self.bind_changed_rows(id, count, &columns);
        }
        if open {
            self.open_scan_changes(id, item, table, count);
        }
        for &key in &changes.version_columns {
            // An optional column can be absent from the table.
            let col = self.load(self.member(item, &format!("c{key}")));
            let present = self.ne(col, self.u32(u32::MAX as u64));
            let pending = self.var(&format!("q{id}_write_version_{key}"));
            self.store(pending, self.null(pending.t));
            self.if_(present, |g| {
                let column = versions(g, key);
                let rows = g.load(g.arrow(column, "pending"));
                g.store(pending, rows);
            });
        }
        self.bind_pair_sources(id);
        self.bind_pair_columns(id, None);
        for col in &plan.columns {
            if col.availability == Availability::Never
                || (!col.address && col.availability == Availability::Always)
            {
                continue;
            }
            let out = self.var(&scan_column(id, col.component));
            let index = self.load(self.member(item, &format!("c{}", col.component.index())));
            let present = self.ne(index, self.u32(u32::MAX as u64));
            let bind = |g: &mut Self| {
                let entry = g.entry_at(table, index);
                g.assign(out, g.load(g.arrow(entry, "base")));
            };
            if !col.address {
                self.store(out, present);
            } else if col.availability == Availability::Mixed {
                self.if_else(present, bind, |g| g.store(out, g.null(out.t)));
            } else {
                bind(self);
            }
        }
    }

    /// Prepare the tracked columns that a scan of `count` rows writes.
    pub(super) fn open_scan_changes(&mut self, id: usize, item: L, table: V, count: V) {
        for &key in &self.module.host.scans[id].version_columns {
            let col = self.load(self.member(item, &format!("c{key}")));
            let present = self.ne(col, self.u32(u32::MAX as u64));
            self.if_(present, |g| {
                let entry = g.entry_at(table, col);
                let column = g.load(g.arrow(entry, "versions"));
                let site = g.cstr("change tracking");
                g.call("recs_open_changes", &[column, count, site]);
            });
        }
    }
}
