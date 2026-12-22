//! Bind typed globals to storage once. Only instrument stores reached by persistent paths.
use super::{Gen, cg::*};
use crate::ir::Type;
use crate::native::{
    low::{Address, Temp},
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
        self.runtime("recs_persist_start", VOID, &[PVOID; 20]);
        self.runtime("recs_persist_tick", U32, &[U32]);
        self.runtime("recs_persist_mark", VOID, &[U32, PVOID, U64]);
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
            let ty = m.globals[index].as_ref().unwrap().ty;
            let (element, buffer) = match ty {
                Type::Buffer(id) => (m.layouts.arrays[id.index()].element, 1),
                _ => (ty, 0),
            };
            let name = self.cstr(&f.storage_key);
            let format = self.cstr(&m.persist_types[i]);
            let addr = self.addr(self.g(&format!("g{index}")));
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
        ]
        .map(|key| {
            let index = p.api[&format!("__{key}")].index();
            let addr = self.addr(self.g(&format!("g{index}")));
            self.cast(addr, PVOID)
        });
        self.call("recs_persist_start", &args);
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

    pub(super) fn persist_before_store(&mut self, place: usize, address: L) {
        if let Some(ids) = self.module.host.persist_writes.get(&place) {
            let addr = self.addr(address);
            for &i in ids {
                self.persist_mark(i, addr, self.size_of(address.t));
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
