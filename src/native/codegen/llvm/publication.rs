//! State, derivations and effect-bound publication stages.
use super::cg::*;
use super::{EMPTY, Gen};
use crate::ir::Type;
use crate::native::{
    low::Temp,
    publication::{Derivation, Path, Signal, Stages, Write},
};
use crate::source::Span;
use crate::syntax::ast::DeclId;
use llvm_sys::{LLVMIntPredicate::*, core::*};

impl Gen<'_> {
    pub(super) fn host_storage(&mut self) {
        let module = self.module;
        let plan = &module.host;
        self.cadence_storage();
        self.state_storage();
        self.ready_storage();
        let log = plan
            .dynamic_derives
            .iter()
            .next()
            .map(|_| self.named("recs_read_log"));
        for id in &plan.dynamic_derives {
            self.global(&format!("recs_reads_{id}"), log.unwrap(), None);
        }
        for derive in plan
            .derives
            .values()
            .filter(|derive| derive.reads || !derive.groups.is_empty())
        {
            let id = derive.id.index();
            let ty = self.rty(derive.ty);
            self.global(&format!("recs_derived_{id}"), ty, None);
            let one = self.u8(1);
            self.global(&format!("recs_derive_status_{id}"), U8, Some(one.v));
            if derive.reads {
                self.func(&format!("recs_observe_{id}"), ty, &[], 0);
            }
            if !derive.readers.is_empty() {
                self.func(&format!("recs_refresh_{id}"), VOID, &[], attr::INLINE);
            }
            if derive.parent.is_some() {
                let yes = self.const_mem(self.bool(true));
                self.global(&format!("recs_source_changed_{id}"), BOOL, Some(yes));
            }
            if derive.invalidated && !derive.groups.is_empty() {
                self.global(&format!("recs_published_{id}"), ty, None);
            }
        }
        for group in plan.changed.values() {
            let yes = self.const_mem(self.bool(true));
            self.global(&format!("recs_eligible_{group}"), BOOL, Some(yes));
        }
        for group in &plan.global_groups {
            self.global(&format!("recs_written_{group}"), BOOL, None);
        }
    }

    pub(super) fn host_helpers(&mut self) {
        let module = self.module;
        for derive in module
            .host
            .derives
            .values()
            .filter(|derive| derive.reads || !derive.groups.is_empty())
        {
            self.derivation_helpers(derive);
        }
        self.cadence_helpers();
        self.ready_helpers();
        self.state_routes();
    }

    /// The place of a field path below `place`.
    fn field_path(&self, mut place: L, fields: &[crate::ir::FieldId]) -> L {
        for field in fields {
            place = self.member(place, &format!("m{}", field.index()));
        }
        place
    }

    fn derivation_helpers(&mut self, derive: &Derivation) {
        let module = self.module;
        let host = &module.host;
        let id = derive.id.index();
        let ty = derive.ty;
        let subscribed = derive.invalidated && !derive.groups.is_empty();
        let refresh = format!("recs_refresh_{id}");
        self.func(&refresh, VOID, &[], attr::INLINE);
        self.define(&refresh, |g, []| {
            let status = g.var(&format!("recs_derive_status_{id}"));
            if host.cycle_checks.contains(&id) {
                let s = g.load(status);
                let cycle = g.band(s, g.u8(4));
                g.fail_if(cycle, "R015", "cyclic derivation dependency", derive.span);
            }
            let s = g.load(status);
            let stale = g.band(s, g.u8(1));
            g.if_(g.not(stale), |g| g.ret(None));
            if host.cycle_checks.contains(&id) {
                let s = g.load(status);
                let marked = g.bor(s, g.u8(4));
                g.assign(status, marked);
            }
            if let Some(parent) = derive.parent {
                g.call(&format!("recs_refresh_{parent}"), &[]);
                let changed = g.var(&format!("recs_source_changed_{id}"));
                let c = g.load(changed);
                g.if_(g.not(c), |g| {
                    let s = g.load(status);
                    let kept = g.band(s, g.u8(2));
                    g.assign(status, kept);
                    g.ret(None);
                });
                g.store(changed, g.bool(false));
            }
            let track = host.dynamic_derives.contains(&id);
            let reads = format!("recs_reads_{id}");
            let mut restore = None;
            if track {
                let active = g.var("recs_active_reads");
                let previous_init = g.load(active);
                let previous = g.spill(previous_init);
                let log = g.var(&reads);
                let log = g.addr(log);
                g.call("recs_begin_reads", &[log]);
                g.store(active, log);
                let capture = (host.scopes_captures()).then(|| {
                    let capture = g.var("recs_projection_capture");
                    let saved_init = g.load(capture);
                    let saved = g.spill(saved_init);
                    g.store(capture, g.u32(0));
                    (capture, saved)
                });
                restore = Some((active, previous, log, capture));
            }
            let function = format!("f{id}");
            let result = g.fn_sym(&function).ret;
            let next = if g.indirect(result) {
                let next = g.temp(result);
                g.call_into(&function, &[], next);
                next
            } else {
                let next = g.call(&function, &[]);
                g.spill(next)
            };
            if let Some((active, previous, log, capture)) = restore {
                let p = g.load(previous);
                g.store(active, p);
                if let Some((capture, saved)) = capture {
                    let s = g.load(saved);
                    g.store(capture, s);
                }
                g.call("recs_finish_reads", &[log]);
            }
            let cache = g.var(&format!("recs_derived_{id}"));
            if derive
                .readers
                .iter()
                .any(|reader| reader.fields.iter().any(Vec::is_empty))
            {
                let equal = g.derived_equal(ty, next, cache);
                g.if_(equal, |g| {
                    g.drop_value(ty, next);
                    let s = g.load(status);
                    let kept = g.band(s, g.u8(2));
                    g.assign(status, kept);
                    g.ret(None);
                });
            }
            for reader in &derive.readers {
                let changed = g.var(&format!("recs_source_changed_{}", reader.id));
                if reader.fields.iter().any(Vec::is_empty) {
                    g.store(changed, g.bool(true));
                } else {
                    let mut any = g.bool(false);
                    for path in &reader.fields {
                        let field_ty = module.field_types[path.last().unwrap().index()];
                        let a = g.field_path(next, path);
                        let b = g.field_path(cache, path);
                        let equal = g.derived_equal(field_ty, a, b);
                        let differs = g.not(equal);
                        any = g.bor(any, differs);
                    }
                    g.if_(any, |g| g.store(changed, g.bool(true)));
                }
            }
            g.drop_value(ty, cache);
            g.copy(cache, next);
            let fresh = if subscribed { 2 } else { 0 };
            g.assign(status, g.u8(fresh));
        });
        let cache_name = format!("recs_derived_{id}");
        if derive.reads {
            let observe = format!("recs_observe_{id}");
            let track = host.dynamic_derives.contains(&id);
            self.define(&observe, |g, []| {
                g.call(&format!("recs_refresh_{id}"), &[]);
                let cache = g.var(&cache_name);
                g.retain_value(ty, cache);
                if track {
                    let log = g.var(&format!("recs_reads_{id}"));
                    let log = g.addr(log);
                    g.include_reads(log);
                }
                let v = g.load(cache);
                g.ret(Some(v));
            });
        }
        if !subscribed {
            return;
        }
        let compare = format!("recs_compare_derived_{id}");
        self.func(&compare, VOID, &[], attr::INLINE);
        self.define(&compare, |g, []| {
            let status = g.var(&format!("recs_derive_status_{id}"));
            let s = g.load(status);
            let clean = g.eq(s, g.u8(0));
            g.if_(clean, |g| g.ret(None));
            g.call(&format!("recs_refresh_{id}"), &[]);
            let s = g.load(status);
            let subscribed = g.band(s, g.u8(2));
            g.if_(g.not(subscribed), |g| g.ret(None));
            let cache = g.var(&cache_name);
            let published = g.var(&format!("recs_published_{id}"));
            let equal = g.derived_equal(ty, cache, published);
            g.if_(g.not(equal), |g| {
                for (group, fields) in &derive.groups {
                    if fields.is_empty() {
                        g.wake_reaction(*group);
                    } else {
                        let field_ty = module.field_types[fields.last().unwrap().index()];
                        let a = g.field_path(cache, fields);
                        let b = g.field_path(published, fields);
                        let equal = g.derived_equal(field_ty, a, b);
                        g.if_(g.not(equal), |g| g.wake_reaction(*group));
                    }
                }
                g.drop_value(derive.ty, published);
                g.retain_value(derive.ty, cache);
                g.copy(published, cache);
            });
            g.assign(status, g.u8(0));
        });
    }

    pub(super) fn initialize_derivation(&mut self) {
        let module = self.module;
        for (&id, derive) in module
            .host
            .derives
            .iter()
            .filter(|(_, derive)| !derive.groups.is_empty())
        {
            self.call(&format!("recs_refresh_{id}"), &[]);
            if derive.invalidated {
                let cache = self.var(&format!("recs_derived_{id}"));
                self.retain_value(derive.ty, cache);
                let published = self.var(&format!("recs_published_{id}"));
                self.copy(published, cache);
                self.set(&format!("recs_derive_status_{id}"), self.u8(0));
            }
        }
    }

    pub(super) fn drop_derivation(&mut self) {
        let module = self.module;
        for (&id, derive) in &module.host.derives {
            if module.host.dynamic_derives.contains(&id) {
                let log = self.var(&format!("recs_reads_{id}"));
                let log = self.addr(log);
                self.call("recs_drop_reads", &[log]);
            }
            if derive.reads || !derive.groups.is_empty() {
                let cache = self.var(&format!("recs_derived_{id}"));
                self.drop_value(derive.ty, cache);
            }
            if derive.invalidated && !derive.groups.is_empty() {
                let published = self.var(&format!("recs_published_{id}"));
                self.drop_value(derive.ty, published);
            }
        }
    }

    /// Store a value and signal the change. Storing a value equal to the
    /// current one signals nothing: observers and the renderer stay clean.
    pub(super) fn store_value(
        &mut self,
        place: usize,
        address: L,
        input: Temp,
        span: Span,
        dirty: u16,
    ) {
        let module = self.module;
        // A parallel loop marks the tables it fills before it starts.
        let filled = self.parallel_done.is_some()
            && self
                .filled_table(crate::native::low::PlaceId(place))
                .is_some();
        let writes =
            (module.host.writes.get(&place).filter(|_| !filled)).map_or(&[][..], Vec::as_slice);
        self.check_bound_store(place, address, span);
        self.persist_before_store(place, address);
        let ty = module.ty(input);
        let audio = self.audio_write_resource(place);
        let tracked = !writes.is_empty() || dirty != 0 || audio.is_some();
        let same = tracked.then(|| {
            let input = self.tp(input);
            self.derived_equal(ty, address, input)
        });
        self.drop_value(ty, address);
        let value = self.tv(input);
        self.store(address, value);
        self.persist_write(place, address, input);
        if let Some(same) = same
            && dirty == 0
            && audio.is_none()
        {
            let changed = self.not(same);
            if self.mark_scan_store(place, changed) {
                return;
            }
        }
        let signals = |g: &mut Self| {
            if !filled {
                g.store_signals(place, address, false, span);
            }
            if let Some(resource) = audio {
                g.audio_write(resource, address);
            }
            let mut dirty = dirty;
            use crate::ir::Engine;
            if dirty & (Engine::UI_COLLECTION | Engine::UI_DIRTY) != 0 {
                use crate::native::low::Address;
                let mut root = place;
                while let Address::Field(parent, _) | Address::Index(parent, _) =
                    module.places[root].address
                {
                    root = parent.0;
                }
                if let Type::Record(resource) = module.places[root].ty
                    && module
                        .host
                        .row_address_resources
                        .contains(&resource.index())
                {
                    let pointer = g.addr(address);
                    let pointer = g.cast(pointer, PVOID);
                    let notice = g.call(
                        &format!("recs_row_write_owner_{}", resource.index()),
                        &[pointer],
                    );
                    let owner = g.spill(notice);
                    let owner = g.load(g.member(owner, "entity"));
                    if dirty & Engine::UI_DIRTY != 0 {
                        g.call("ui_mark_delta", &[owner]);
                        dirty &= !Engine::UI_DIRTY;
                    }
                    if dirty & Engine::UI_COLLECTION != 0 {
                        g.call("ui_rows_touch", &[owner]);
                        dirty &= !Engine::UI_COLLECTION;
                    }
                } else if dirty & Engine::UI_DIRTY != 0 {
                    g.call("ui_mark_structure", &[]);
                    dirty &= !Engine::UI_DIRTY;
                }
            }
            if dirty != 0 {
                g.mark_dirty(dirty.into());
            }
        };
        match same {
            Some(same) => self.if_(self.not(same), signals),
            None => signals(self),
        }
    }

    fn check_bound_store(&mut self, mut place: usize, address: L, span: Span) {
        use crate::native::low::{Address, Storage};
        let module = self.module;
        let Some(engine) = module.engine else {
            return;
        };
        if engine.bindings.is_empty() {
            return;
        }
        let mut field = None;
        let local = loop {
            match module.places[place].address {
                Address::Global(_) => return,
                Address::Local(local) => break local,
                Address::Field(parent, f) => {
                    field = Some(f);
                    place = parent.0;
                }
                Address::Index(parent, _) => place = parent.0,
            }
        };
        if module.storage[local.index()] == Storage::Value {
            return;
        }
        let Type::Record(data) = module.local_types[local.index()] else {
            return;
        };
        let bindings = engine
            .bindings
            .iter()
            .filter(|b| {
                b.component == data && field.is_none_or(|f| b.field.is_none_or(|bound| bound == f))
            })
            .collect::<Vec<_>>();
        if bindings.is_empty() || bindings.iter().any(|b| b.span == span) {
            return;
        }
        let tags: Vec<_> = bindings.iter().map(|b| b.tag).collect();
        // A scan that no bound entity matches needs no check.
        if !module.commands.creates_tables()
            && let Some(scan) = module
                .scans
                .iter()
                .find(|scan| scan.bindings.iter().any(|&(bound, _)| bound == local))
            && scan.tables.iter().all(|&table| {
                !tags
                    .iter()
                    .any(|&tag| module.world.tables[table].contains(tag))
            })
        {
            return;
        }
        let name = match field {
            Some(field) => format!("recs_bound_store_{}_{}", data.index(), field.index()),
            None => format!("recs_bound_store_{}", data.index()),
        };
        if self.services.bound_checks.insert(name.clone()) {
            self.define_bound_store(&name, data, &tags);
        }
        let at = self.addr(address);
        let at = self.cast(at, U64);
        let bound = self.call(&name, &[at]);
        self.fail_if(bound, "R018", "write conflicts with a bound property", span);
    }

    /// Whether an address lies in a `data` column of a table with a bound row.
    /// Only the initial tables that hold a tag and the tables created at
    /// runtime are searched.
    fn define_bound_store(&mut self, name: &str, data: DeclId, tags: &[DeclId]) {
        let module = self.module;
        let record = self.rty(Type::Record(data));
        let size = self.size_of(record);
        let tables = &module.world.tables;
        let bound: Vec<u32> = (0..tables.len())
            .filter(|&i| tables[i].contains(data) && tags.iter().any(|&t| tables[i].contains(t)))
            .map(|i| i as u32)
            .collect();
        self.func(name, BOOL, &[U64], attr::NOINLINE);
        self.define(name, |g, [at]| {
            let search = |g: &mut Self, table: V, created: bool| {
                let key = g.call("recs_key_index", &[table, g.u32(data.index() as u64)]);
                let present = g.ne(key, g.u32(u32::MAX.into()));
                g.if_(present, |g| {
                    let entries = g.load(g.arrow(table, "entries"));
                    let entry = g.index(entries, key);
                    let base = g.load(g.member(entry, "base"));
                    let base = g.cast(base, U64);
                    let offset = g.sub(at, base);
                    let rows = g.load(g.arrow(table, "count"));
                    let rows = g.cast(rows, U64);
                    let bytes = g.mul(rows, g.u64(size));
                    let inside = g.lt(offset, bytes);
                    g.if_(inside, |g| {
                        if !created {
                            g.ret(Some(g.bool(true)));
                            return;
                        }
                        for tag in tags {
                            let key = g.call("recs_key_index", &[table, g.u32(tag.index() as u64)]);
                            let has = g.ne(key, g.u32(u32::MAX.into()));
                            g.if_(has, |g| g.ret(Some(g.bool(true))));
                        }
                        g.ret(Some(g.bool(false)));
                    });
                });
            };
            if !bound.is_empty() {
                let bytes: Vec<u8> = bound.iter().flat_map(|i| i.to_le_bytes()).collect();
                let list = g.table_global(&format!("{name}_tables"), U32, &bytes, true);
                g.range(U32, g.u32(0), g.u32(bound.len() as u64), |g, i| {
                    let table = g.load(g.elem(list, i));
                    let table = g.table_at(table);
                    search(g, table, false);
                });
            }
            if module.commands.creates_tables() {
                let count = g.get("recs_table_count");
                g.range(U32, g.u32(tables.len() as u64), count, |g, i| {
                    let table = g.table_at(i);
                    search(g, table, true);
                });
            }
            g.ret(Some(g.bool(false)));
        });
    }

    /// The buffer of a global that holds the element `place`.
    fn filled_table(
        &self,
        mut place: crate::native::low::PlaceId,
    ) -> Option<crate::native::low::PlaceId> {
        use crate::native::low::Address;
        let mut table = None;
        loop {
            match self.module.places[place.0].address {
                Address::Field(base, _) => place = base,
                Address::Index(base, _) => {
                    if matches!(self.module.places[base.0].ty, Type::Buffer(_)) {
                        table = Some(base);
                    }
                    place = base;
                }
                Address::Global(_) => return table,
                Address::Local(_) => return None,
            }
        }
    }

    /// Mark once the watched tables that the blocks of a parallel loop fill.
    pub(super) fn mark_parallel_tables(&mut self, blocks: &[crate::native::low::BlockId]) {
        use crate::native::low::Op;
        let mut marked = std::collections::BTreeSet::new();
        for block in blocks {
            let steps = self.module.blocks[block.0].code.clone();
            for step in &self.module.steps[steps] {
                if let Op::Store(place, _) = step.op
                    && self.module.host.writes.contains_key(&place.0)
                    && let Some(table) = self.filled_table(place)
                    && marked.insert((table.0, place.0))
                {
                    let address = self.address(table);
                    self.store_signals(place.0, address, true, step.span);
                }
            }
        }
    }

    /// Mark what observes `place`. `table`: a buffer whose elements moved, so
    /// the address of a single value says nothing.
    pub(super) fn store_signals(&mut self, place: usize, address: L, table: bool, span: Span) {
        use crate::native::publication::ProjectionWriteHandle;
        let module = self.module;
        let host = &module.host;
        let writes = host.writes.get(&place).map_or(&[][..], Vec::as_slice);
        let handle = host.projection_write_handles.get(&place);
        let mut routes = 0;
        let mut owners = std::collections::BTreeSet::new();
        for write in writes {
            match write.signal {
                Signal::Projection(_) => routes += 1,
                Signal::ProjectionRow { resource, .. } => {
                    routes += 1;
                    if handle.is_none() {
                        owners.insert(resource);
                    }
                }
                _ => {}
            }
        }
        let shared_epoch = routes > 1;
        let pointer = self.addr(address);
        let pointer = self.cast(pointer, PVOID);
        self.scope(|g| {
            let epoch_slot = shared_epoch.then(|| g.spill(g.u64(0)));
            let mut owner_notices = std::collections::BTreeMap::new();
            for &resource in &owners {
                let notice = g.call(&format!("recs_row_write_owner_{resource}"), &[pointer]);
                owner_notices.insert(resource, g.spill(notice));
            }
            // The shared epoch is drawn once, on the first route that fires.
            let epoch = |g: &mut Self| -> V {
                match epoch_slot {
                    Some(slot) => {
                        let e = g.load(slot);
                        let none = g.eq(e, g.u64(0));
                        g.if_(none, |g| {
                            let next = g.call("recs_next_projection_epoch", &[]);
                            g.store(slot, next);
                        });
                        g.load(slot)
                    }
                    None => g.call("recs_next_projection_epoch", &[]),
                }
            };
            for write in writes {
                let test = g.write_test(write, address, table);
                let body = |g: &mut Self| match write.signal {
                    Signal::Version(resource) => g.touch_change(place, resource, address, span),
                    Signal::Projection(route) => {
                        if host.projection_point_versions.contains(&route) {
                            let w = g.var(&format!("recs_projection_write_{route}"));
                            let version = g.var(&format!("recs_projection_version_{route}"));
                            let version = g.load(version);
                            g.assign(g.member(w, "before"), version);
                            let start = if table { g.null(PVOID) } else { pointer };
                            g.assign(g.member(w, "address"), start);
                            let bytes = if table {
                                i64::MAX as u64
                            } else {
                                g.size_of(address.t)
                            };
                            let size = g.size(bytes);
                            g.assign(g.member(w, "size"), size);
                        }
                        let e = epoch(g);
                        g.set(&format!("recs_projection_version_{route}"), e);
                    }
                    Signal::ProjectionRow {
                        projection,
                        field,
                        resource,
                        target,
                    } => {
                        let (entity, endpoint) = match handle {
                            Some(ProjectionWriteHandle::Static(entity)) => (g.u64(*entity), None),
                            Some(ProjectionWriteHandle::Dynamic(entity)) => (g.tv(*entity), None),
                            Some(ProjectionWriteHandle::Local(local)) => {
                                (g.get(&format!("l{}", local.index())), None)
                            }
                            Some(ProjectionWriteHandle::Pair { source, target }) => {
                                (g.tv(*source), Some(g.tv(*target)))
                            }
                            None => {
                                let notice = owner_notices[&resource];
                                (
                                    g.load(g.member(notice, "entity")),
                                    Some(g.load(g.member(notice, "target"))),
                                )
                            }
                        };
                        let condition = if let Some(target) = target {
                            let endpoint = endpoint.expect("pair write target");
                            Some(g.eq(endpoint, g.u64(target)))
                        } else if handle.is_none() {
                            Some(g.ne(entity, g.u64(0)))
                        } else {
                            None
                        };
                        let mark = |g: &mut Self| {
                            let e = epoch(g);
                            let row = g.cast(entity, U32);
                            let rows = g.var(&format!("recs_projection_rows_{projection}"));
                            let slot = g.elem(rows, row);
                            g.assign(g.member(slot, &format!("input_version_{field}")), e);
                        };
                        match condition {
                            Some(c) => g.if_(c, mark),
                            None => mark(g),
                        }
                    }
                    Signal::RowSource {
                        group,
                        source,
                        resource,
                    } => g.record_row_write(group, source, resource, address, span),
                    Signal::Derivation(id) | Signal::DynamicDerivation(id) => {
                        g.invalidate_derivation(id)
                    }
                    Signal::Reaction(group) => {
                        g.set(&format!("recs_written_{group}"), g.bool(true))
                    }
                };
                match test {
                    Some(test) => g.if_(test, body),
                    None => body(g),
                }
            }
        });
    }

    fn write_test(&mut self, write: &Write, address: L, table: bool) -> Option<V> {
        let pointer = self.addr(address);
        let pointer = self.cast(pointer, PVOID);
        let mut targets: Option<V> = None;
        for path in &write.compare {
            let target = self.global_path(path);
            let target = self.addr(target);
            let target = self.cast(target, PVOID);
            let same = self.eq(pointer, target);
            targets = Some(match targets {
                Some(any) => self.bor(any, same),
                None => same,
            });
        }
        if let Signal::DynamicDerivation(id) = write.signal
            && !table
        {
            let log = self.var(&format!("recs_reads_{id}"));
            let log = self.addr(log);
            let size = self.size(self.size_of(address.t));
            return Some(match targets {
                Some(targets) => self.and(targets, |g| {
                    g.call("recs_reads_overlap", &[log, pointer, size])
                }),
                None => self.call("recs_reads_overlap", &[log, pointer, size]),
            });
        }
        targets
    }

    pub(super) fn global_path(&self, path: &Path) -> L {
        let place = self.g(&format!("g{}", path.global.index()));
        self.field_path(place, &path.fields)
    }

    /// Bitwise equality for floats, value equality for the rest.
    pub(super) fn derived_equal(&mut self, ty: Type, left: L, right: L) -> V {
        match ty {
            Type::Record(_) | Type::Array(_) => {
                let name = self.helper("derived_equal", ty);
                let a = self.addr(left);
                let b = self.addr(right);
                self.call(&name, &[a, b])
            }
            Type::Float { bits } => {
                let int = if bits == 32 { U32 } else { U64 };
                let a = self.load(L::new(left.p, int));
                let b = self.load(L::new(right.p, int));
                self.eq(a, b)
            }
            Type::Simd { lanes } => {
                let a = self.load(left);
                let b = self.load(right);
                unsafe {
                    let builder = self.builder();
                    let int_vec = LLVMVectorType(self.o.int(32), u32::from(lanes));
                    let ia = LLVMBuildBitCast(builder, a.v, int_vec, EMPTY);
                    let ib = LLVMBuildBitCast(builder, b.v, int_vec, EMPTY);
                    let eq = LLVMBuildICmp(builder, LLVMIntEQ, ia, ib, EMPTY);
                    let id = LLVMLookupIntrinsicID(c"llvm.vector.reduce.and".as_ptr(), 22);
                    let mut mask_ty = LLVMVectorType(self.o.int(1), u32::from(lanes));
                    let f = LLVMGetIntrinsicDeclaration(self.o.module, id, &mut mask_ty, 1);
                    let mut args = [eq];
                    V {
                        v: LLVMBuildCall2(
                            builder,
                            LLVMGlobalGetValueType(f),
                            f,
                            args.as_mut_ptr(),
                            1,
                            EMPTY,
                        ),
                        t: BOOL,
                    }
                }
            }
            // A new table is a change, even with the same content.
            Type::Buffer(_) => {
                let [a, b] = [left, right].map(|place| {
                    let base = self.member(place, "base");
                    let base = self.load(base);
                    let count = self.member(place, "count");
                    (base, self.load(count))
                });
                let same = self.eq(a.0, b.0);
                let count = self.eq(a.1, b.1);
                self.band(same, count)
            }
            _ => self.equal_places(ty, left, right),
        }
    }

    pub(super) fn load_derived(&mut self, out: Temp, id: DeclId) {
        let name = format!("recs_observe_{}", id.index());
        if self.indirect(self.fn_sym(&name).ret) {
            let dest = self.output_slot(out);
            self.call_into(&name, &[], dest);
        } else {
            let v = self.call(&name, &[]);
            self.put(out, v);
        }
    }

    pub(super) fn invalidate_derivation(&mut self, id: usize) {
        let derive = &self.module.host.derives[&id];
        if self.module.host.has_row_reactions() {
            self.set("recs_rows_dirty", self.bool(true));
        }
        let status = self.var(&format!("recs_derive_status_{id}"));
        if !derive.groups.is_empty() && (derive.parent.is_some() || !derive.readers.is_empty()) {
            let s = self.load(status);
            let stale = self.bor(s, self.u8(1));
            self.assign(status, stale);
        } else {
            self.assign(status, self.u8(1));
        }
    }

    pub(super) fn notify(&mut self, stages: &Stages) {
        let module = self.module;
        for id in &stages.derives {
            let derive = &module.host.derives[id];
            if derive.invalidated && !derive.groups.is_empty() {
                self.call(&format!("recs_compare_derived_{id}"), &[]);
            }
        }
        for id in &module.host.projection_derives {
            if stages.derives.binary_search(id).is_err() {
                let derive = &module.host.derives[id];
                if !derive.groups.is_empty() {
                    self.call(&format!("recs_compare_derived_{id}"), &[]);
                }
            }
        }
        for &group in &stages.groups {
            let written = self.var(&format!("recs_written_{group}"));
            let w = self.load(written);
            self.if_(w, |g| {
                g.wake_reaction(group);
                g.store(written, g.bool(false));
            });
        }
    }

    pub(super) fn invocation(&mut self, id: DeclId) {
        let module = self.module;
        let plan = &module.host;
        let index = id.index();
        if let Some((event, _, _)) = plan.works[index].handler {
            self.invoke_handler(id, event);
            return;
        }
        let reaction = plan.works[index].reaction.as_ref();
        let function = module.functions[index].as_ref().unwrap();
        let guarded = function.expression.is_some()
            && !plan.activation_handles_condition(index)
            && !plan.scans.iter().any(|scan| scan.guard == Some(index));
        let state_only = reaction.is_none()
            && plan.works[index].activation.is_some()
            && !self.state_dispatch.contains(index);
        let publish_after_guard = guarded && plan.works[index].guard_publishes;
        let run = |g: &mut Self| {
            g.profile_begin(super::profile::Series::Work(id));
            if plan.works[index].rows.is_some() {
                g.call(&format!("f{index}"), &[g.bool(false)]);
            } else {
                g.call(&format!("f{index}"), &[]);
            }
            g.ack_changes(id);
            if let Some(groups) = reaction {
                if plan.works[index].rows.is_some() {
                    g.update_row_reaction_ready(index);
                } else {
                    g.set_ready(index, false);
                }
                for group in groups {
                    g.set(&format!("recs_eligible_{group}"), g.bool(false));
                }
            }
            if !publish_after_guard {
                g.publish(id);
            }
            g.profile_end();
        };
        let core = |g: &mut Self| {
            g.begin_changes(id);
            if guarded {
                let pass = g.call(&format!("recs_guard_{index}"), &[]);
                g.if_(pass, run);
            } else {
                run(g);
            }
        };
        let tail = |g: &mut Self| {
            if guarded {
                g.ack_changes(id);
            }
            if publish_after_guard {
                g.publish(id);
            }
        };
        if reaction.is_some() {
            let pending = self.pending_reaction(index);
            let ready = if plan.works[index].activation.is_some() {
                let active = self.get(&format!("recs_active_{index}"));
                self.and(active, |_| pending)
            } else {
                pending
            };
            self.if_(ready, |g| {
                core(g);
                tail(g);
            });
        } else if state_only {
            let active = self.get(&format!("recs_active_{index}"));
            self.if_(active, core);
            tail(self);
        } else {
            core(self);
            tail(self);
        }
    }

    pub(super) fn publish(&mut self, id: DeclId) {
        let module = self.module;
        let stages = module.host.for_work(&module.schedule, id);
        let profile = self.profile.is_some() && *stages != Stages::default();
        if profile {
            self.profile_begin(super::profile::Series::Publication(id));
        }
        self.publish_stages(stages, true);
        if profile {
            self.profile_end();
        }
    }

    pub(super) fn publish_stages(&mut self, stages: &Stages, events: bool) {
        let module = self.module;
        let plan = &module.host;
        self.publish_stage_commands(stages);
        if plan.machines.is_empty() || !stages.transitions {
            self.publish_stage_observers(stages, events);
            return;
        }
        let mut changed = plan.transition.clone();
        changed.merge_observers(stages.clone());
        let distinct = changed.derives != stages.derives
            || changed.groups != stages.groups
            || (events && changed.events != stages.events)
            || changed.changes != stages.changes;
        let count = self.get("recs_state_count");
        let pending = self.ne(count, self.size(0));
        if distinct {
            self.if_else(
                pending,
                |g| {
                    g.call("recs_state_waves", &[g.bool(false)]);
                    g.publish_stage_observers(&changed, events);
                },
                |g| g.publish_stage_observers(stages, events),
            );
        } else {
            self.if_(pending, |g| {
                g.call("recs_state_waves", &[g.bool(false)]);
            });
            self.publish_stage_observers(stages, events);
        }
    }

    pub(super) fn publish_observers(&mut self, stages: &Stages) {
        self.publish_stage_observers(stages, true);
    }

    fn publish_stage_observers(&mut self, stages: &Stages, events: bool) {
        if stages.changes {
            self.call("recs_publish_changes", &[]);
        }
        self.publish_projection_changes();
        self.notify(stages);
        self.publish_row_observations();
        if events {
            self.publish_events(&stages.events);
        }
    }
}
