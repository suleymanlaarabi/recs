//! Bind typed globals to storage once. Only instrument stores reached by persistent paths.
use super::{Gen, cg::*};
use crate::ir::Type;
use crate::native::{
    low::{Address, Storage, Temp},
    publication::Signal,
};

impl Gen<'_> {
    pub(super) fn persist_runtime(&mut self) {
        if self.module.persist.api.is_empty() {
            return;
        }
        self.runtime("recs_persist_init", VOID, &[PCHAR, U32]);
        self.runtime(
            "recs_persist_field",
            VOID,
            &[U32, U32, PCHAR, PVOID, PCHAR, U64, U32, F64, F64],
        );
        self.runtime("recs_persist_start", VOID, &[PVOID; 23]);
        self.runtime("recs_persist_steps", VOID, &[]);
        self.runtime("recs_persist_tick", U32, &[U32]);
        self.runtime("recs_persist_mark", VOID, &[U32, PVOID, U64]);
        if self.module.persist_relocates() {
            self.runtime("recs_persist_row", VOID, &[U32, U32, U64, PVOID, U32]);
            self.runtime("recs_persist_settle", VOID, &[]);
            self.runtime("recs_persist_moved", VOID, &[]);
        }
    }

    pub(super) fn persist_function(
        &mut self,
        index: usize,
        function: &crate::native::low::Function,
    ) -> bool {
        let p = self.module.persist;
        if p.api.is_empty() {
            return false;
        }
        // Both only change the type of the bits.
        if ["__kept_bits", "__kept_handle"]
            .iter()
            .any(|key| p.api.get(*key).is_some_and(|id| id.index() == index))
        {
            let bits = self.load(self.lp(function.parameters.start as usize));
            self.ret(Some(bits));
            return true;
        }
        if let Some(&(relation, _)) = p.relations.iter().find(|r| r.1.index() == index) {
            let revision = self.pair_revision(relation);
            self.ret(Some(self.load(revision)));
            return true;
        }
        if self.persist_text(index, function) {
            return true;
        }
        let profile = p.api["__profile_at"].index() == index;
        if !profile && p.api["__save_at"].index() != index {
            return false;
        }
        self.runtime("recs_persist_at", VOID, &[U32, U32, PVOID]);
        let arg = self.load(self.lp(function.parameters.start as usize));
        let result = self.temp(self.named("recs_string"));
        self.clear(result);
        let ptr = self.addr(result);
        self.call(
            "recs_persist_at",
            &[self.u32(profile as u64), arg, self.cast(ptr, PVOID)],
        );
        self.ret(Some(self.load(result)));
        true
    }

    /// The bodies of `__kept_text_length`, `__kept_text_byte` and
    /// `__kept_text_read`, which take their text or bytes by reference.
    fn persist_text(&mut self, index: usize, function: &crate::native::low::Function) -> bool {
        let m = self.module;
        let is = |key| m.persist.api.get(key).is_some_and(|id| id.index() == index);
        let (length, byte, read) = (
            is("__kept_text_length"),
            is("__kept_text_byte"),
            is("__kept_text_read"),
        );
        if !(length || byte || read) {
            return false;
        }
        let first = function.parameters.start as usize;
        let value = if m.storage[first] == Storage::Value {
            let place = self.addr(self.lp(first));
            self.cast(place, PVOID)
        } else {
            let place = self.load(self.lp(first));
            self.cast(place, PVOID)
        };
        if length {
            self.runtime("recs_text_length", U32, &[PVOID]);
            let count = self.call("recs_text_length", &[value]);
            self.ret(Some(count));
        } else if byte {
            self.runtime("recs_text_byte", I8, &[PVOID, U32]);
            let at = self.load(self.lp(first + 1));
            let byte = self.call("recs_text_byte", &[value, at]);
            self.ret(Some(byte));
        } else {
            self.runtime("recs_text_read", VOID, &[PVOID, U32, U32, PVOID]);
            let from = self.load(self.lp(first + 1));
            let to = self.load(self.lp(first + 2));
            let result = self.temp(self.named("recs_string"));
            self.clear(result);
            let out = self.addr(result);
            let out = self.cast(out, PVOID);
            self.call("recs_text_read", &[value, from, to, out]);
            self.ret(Some(self.load(result)));
        }
        true
    }

    pub(super) fn persist_start(&mut self) {
        let m = self.module;
        let p = m.persist;
        if p.api.is_empty() {
            return;
        }
        let game = self.cstr(&p.game);
        self.call(
            "recs_persist_init",
            &[game, self.u32((p.fields.len() + p.world.len()) as u64)],
        );
        for (i, f) in p.fields.iter().enumerate() {
            let index = f.id.index();
            let mut place = self.g(&format!("g{index}"));
            let mut ty = m.globals[index].as_ref().unwrap().ty;
            for field in &f.path {
                place = self.member(place, &format!("m{}", field.index()));
                ty = m.field_types[field.index()];
            }
            let (element, buffer) = match ty {
                Type::Buffer(id) => (m.layouts.arrays[id.index()].element, 1),
                _ => (ty, 0),
            };
            let name = self.cstr(&f.storage_key);
            let format = self.cstr(&m.persist_types[i]);
            let addr = self.addr(place);
            let (lo, hi) = f.range.unwrap_or((f64::NEG_INFINITY, f64::INFINITY));
            self.call(
                "recs_persist_field",
                &[
                    self.u32(i as u64),
                    self.u32(f.scope.into()),
                    name,
                    self.cast(addr, PVOID),
                    format,
                    self.u64(m.layouts.get(element).size),
                    self.u32(buffer),
                    self.f64(lo),
                    self.f64(hi),
                ],
            );
        }
        for (i, f) in p.world.iter().enumerate() {
            let at = m.world.location(f.entity);
            let record = self.seed_column(at.table, f.component, self.u32(at.row as u64));
            let addr = self.addr(self.member(record, &format!("m{}", f.member)));
            let ty = m.field_types[f.member as usize];
            let key = self.cstr(&f.key);
            let format = self.cstr(&m.persist_types[p.fields.len() + i]);
            self.call(
                "recs_persist_field",
                &[
                    self.u32((i + p.fields.len()) as u64),
                    self.u32(2),
                    key,
                    self.cast(addr, PVOID),
                    format,
                    self.u64(m.layouts.get(ty).size),
                    self.u32(0),
                    self.f64(f64::NEG_INFINITY),
                    self.f64(f64::INFINITY),
                ],
            );
        }
        self.persist_rows();
        let args = [
            "save_op",
            "save_arg",
            "save_current",
            "save_active",
            "save_dirty",
            "save_interval",
            "save_result",
            "profile_current",
            "profile_op",
            "profile_arg",
            "profile_result",
            "settings_op",
            "settings_editing",
            "save_count",
            "profile_count",
            "save_saving",
            "save_progress",
            "profile_ready",
            "profile_dirty",
            "settings_dirty",
            "save_step",
            "save_undo_count",
            "save_redo_count",
        ]
        .map(|key| {
            let index = p.api[&format!("__{key}")].index();
            let addr = self.addr(self.g(&format!("g{index}")));
            self.cast(addr, PVOID)
        });
        if p.steps {
            self.call("recs_persist_steps", &[]);
        }
        self.call("recs_persist_start", &args);
    }

    /// Tell the runtime how to find the rows that can move: a run of fields of
    /// one component, its entity and the lookup of the component.
    fn persist_rows(&mut self) {
        let m = self.module;
        let p = m.persist;
        let mut finders = std::collections::BTreeMap::new();
        let mut start = 0;
        for run in p
            .world
            .chunk_by(|a, b| (a.entity, a.component) == (b.entity, b.component))
        {
            let first = start;
            start += run.len();
            if !m.persist_moves(&run[0]) {
                continue;
            }
            let component = run[0].component.index();
            let name = format!("recs_persist_find_{component}");
            let find = *finders.entry(component).or_insert_with(|| {
                self.func(&name, PVOID, &[U64], 0);
                self.define(&name, |g, [entity]| {
                    let mut args = vec![entity];
                    if m.host.point_version_components.contains(&component) {
                        args.extend([g.null(PVOID); 2]);
                    }
                    let found = g.call(&format!("recs_find_{component}"), &args);
                    let found = g.cast(found, PVOID);
                    g.ret(Some(found));
                });
                self.fn_addr(&name)
            });
            let handle = m.world.location(run[0].entity).handle();
            let replaced = m.commands.commands.iter().any(|command| {
                matches!(command.action, crate::native::commands::Action::Mutate {
                    component, add: true
                } if component == run[0].component)
            });
            self.call(
                "recs_persist_row",
                &[
                    self.u32((p.fields.len() + first) as u64),
                    self.u32(run.len() as u64),
                    self.u64(handle),
                    find,
                    self.u32(replaced.into()),
                ],
            );
        }
    }

    pub(super) fn persist_tick(&mut self, shutdown: bool) {
        if self.module.persist.api.is_empty() {
            return;
        }
        self.profile_begin(super::profile::Series::Persist);
        let changed = self.call("recs_persist_tick", &[self.u32(shutdown as u64)]);
        self.profile_end();
        if shutdown {
            return;
        }
        for (&scope, signals) in &self.module.host.persist_signals {
            let updated = self.band(changed, self.u32(1 << scope));
            self.if_(updated, |g| {
                for &signal in signals {
                    match signal {
                        Signal::Derivation(id) | Signal::DynamicDerivation(id) => {
                            g.invalidate_derivation(id)
                        }
                        Signal::Reaction(group) => g.wake_reaction(group),
                        _ => {}
                    }
                }
            });
        }
    }

    pub(super) fn persist_mark(&mut self, i: usize, addr: V, len: u64) {
        self.call(
            "recs_persist_mark",
            &[
                self.u32(i as u32 as u64),
                self.cast(addr, PVOID),
                self.u64(len),
            ],
        );
    }

    fn pair_revision(&mut self, relation: usize) -> L {
        let name = format!("r{relation}_revision");
        if self.has_global(&name) {
            self.g(&name)
        } else {
            self.global(&name, U32, None)
        }
    }

    /// Count a change of the pairs of a saved relation.
    pub(super) fn persist_pairs_changed(&mut self, relation: usize) {
        if self
            .module
            .persist
            .relations
            .iter()
            .any(|r| r.0 == relation)
        {
            let revision = self.pair_revision(relation);
            let next = self.add(self.load(revision), self.u32(1));
            self.store(revision, next);
        }
    }

    pub(super) fn persist_before_store(&mut self, place: usize, address: L) {
        if let Some(&relation) = self.module.host.persist_pair_writes.get(&place) {
            self.persist_pairs_changed(relation);
        }
        if let Some(ids) = self.module.host.persist_writes.get(&place) {
            let addr = self.addr(address);
            // A record with text or buffers holds several stored fields.
            let split = self.module.layouts.get(self.module.places[place].ty).owned
                && matches!(self.module.places[place].ty, Type::Record(_));
            for &i in ids {
                if split && i != usize::MAX {
                    self.persist_mark(i, self.null(PVOID), u64::MAX);
                } else {
                    self.persist_mark(i, addr, self.size_of(address.t));
                }
            }
        }
    }

    pub(super) fn persist_write(&mut self, place: usize, address: L, input: Temp) {
        let m = self.module;
        let Some(ids) = m.host.persist_writes.get(&place) else {
            return;
        };
        for &i in ids {
            let Some(f) = m.persist.fields.get(i) else {
                continue;
            };
            let ty = m.globals[f.id.index()].as_ref().unwrap().ty;
            let write = |g: &mut Self| {
                if let Some((lo, hi)) = f.range {
                    let v = g.tv(input);
                    let bound = |n: f64| match ty {
                        Type::Float { bits: 32 } => g.f32(n as f32),
                        Type::Float { .. } => g.f64(n),
                        _ => g.int(v.t, n as i128),
                    };
                    let (lo, hi) = (bound(lo), bound(hi));
                    let value = g.select(g.ge(v, lo), g.select(g.gt(v, hi), hi, v), lo);
                    g.store(address, value);
                }
            };
            if matches!(m.places[place].address, Address::Local(_)) && f.range.is_some() {
                let ptr = self.addr(address);
                let target = self.addr(self.g(&format!("g{}", f.id.index())));
                self.if_(self.eq(ptr, target), write);
            } else {
                write(self);
            }
        }
    }
}
