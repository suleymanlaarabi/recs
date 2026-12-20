//! Typed channel values and interpolation. Queue and deadline management
//! live in the fixed runtime, which calls the program's cubic curves.
use super::{Gen, cg::*};
use crate::ir::Type;
use crate::native::low::Function;
use crate::syntax::ast::{DeclId, Tween};

impl Gen<'_> {
    pub(super) fn tween_storage(&mut self) {
        let Some(engine) = self.module.engine else {
            return;
        };
        if engine.tweens.is_empty() {
            return;
        }
        let track = self.struct_ty(
            "recs_track",
            &[
                ("entity", U64),
                ("start", U64),
                ("duration", U64),
                ("next", SIZE),
                ("tail", SIZE),
                ("position", SIZE),
                ("hash_next", SIZE),
                ("cycles", U32),
                ("curve", U32),
                ("reverse", BOOL),
                ("captured", BOOL),
                ("waiting", BOOL),
            ],
        );
        let tracks = self.ptr(track);
        let channel = self.struct_ty(
            "recs_channel",
            &[
                ("tracks", tracks),
                ("values", PVOID),
                ("buckets", PVOID),
                ("active", PVOID),
                ("heap", PVOID),
                ("capacity", SIZE),
                ("used", SIZE),
                ("free_head", SIZE),
                ("running", SIZE),
                ("sleeping", SIZE),
                ("cursor", SIZE),
                ("current", SIZE),
                ("stride", SIZE),
                ("release", PVOID),
                ("finished", BOOL),
                ("progress", F64),
            ],
        );
        assert_eq!(
            (self.size_of(track), self.offset_of(track, "captured")),
            (72, 65)
        );
        assert_eq!(
            (self.size_of(channel), self.offset_of(channel, "progress")),
            (128, 120)
        );
        let p = self.ptr(channel);
        self.runtime("recs_channel_drop", VOID, &[p]);
        self.runtime("recs_track_cancel", VOID, &[p, U64]);
        self.runtime("recs_track_next", BOOL, &[p, U64]);
        self.runtime(
            "recs_tween_enqueue",
            PVOID,
            &[p, U64, U64, U64, U32, U32, BOOL, BOOL, U64],
        );
        self.runtime("recs_previous", PVOID, &[p, U64]);
        self.runtime("recs_prepare_quat", VOID, &[PVOID, F64]);
        self.runtime("recs_prepare_tint", VOID, &[PVOID, U8, U8]);
        self.runtime("recs_sample_tint", U8, &[PVOID, F64]);
        self.runtime("recs_sample_alpha", U8, &[U8, U8, F64]);
        self.runtime("recs_sample_signed", I64, &[I64, I64, F64, I64, I64]);
        self.runtime("recs_sample_unsigned", U64, &[U64, U64, F64, U64]);
        let cubic = self.func("recs_cubic", F64, &[U32, F64], 0);
        self.export_symbol(cubic);
        self.define("recs_cubic", &["curve", "x"], |g| {
            let x = g.get("x");
            let switch = g.switch(g.get("curve"));
            for (i, &[a, b, c]) in engine.curves.iter().enumerate() {
                g.case(&switch, (7 + i) as i128);
                let mut v = g.mul(x, g.f64(c));
                v = g.add(g.f64(b), v);
                v = g.mul(x, v);
                v = g.add(g.f64(a), v);
                v = g.mul(x, v);
                g.ret(Some(v));
            }
            g.default(&switch);
            g.ret(Some(x));
            g.end_switch(switch);
        });
        for t in &engine.tweens {
            let id = t.start.index();
            let name = format!("channel_{id}");
            let Some(ty) = self.module.functions[id + 2]
                .as_ref()
                .map(|f| f.result)
                .or_else(|| {
                    self.module.functions[id]
                        .as_ref()
                        .map(|f| self.module.local_types[f.parameters.start as usize + 1])
                })
            else {
                self.global(&name, channel, None);
                continue;
            };
            let value = self.rty(ty);
            let mut fields = vec![("from", value), ("to", value)];
            let visual = self.module.visual_color == Some(t.start);
            if visual || !t.custom && matches!(t.kind, "Color" | "UiPaint" | "Quat") {
                fields.push((
                    "cache",
                    self.array(F64, if t.kind == "Quat" { 3 } else { 6 }),
                ));
            }
            if visual {
                fields.extend([("sample", F64), ("deferred", BOOL)]);
            }
            let values = self.struct_ty(&format!("tween_values_{id}"), &fields);
            let release = if self.module.layouts.get(ty).owned {
                let name = format!("tween_release_{id}");
                let f = self.func(&name, VOID, &[PVOID], 0);
                let ptr = self.ptr(values);
                self.define(&name, &["raw"], |g| {
                    let data = g.cast(g.get("raw"), ptr);
                    g.drop_value(ty, g.arrow(data, "from"));
                    g.drop_value(ty, g.arrow(data, "to"));
                });
                f
            } else {
                self.null(PVOID).v
            };
            let mut init = vec![self.null(PVOID).v; 5];
            init.extend([self.size(0).v; 7]);
            init.extend([
                self.size(self.size_of(values)).v,
                release,
                self.u8(0).v,
                self.f64(0.).v,
            ]);
            let init = self.const_struct(channel, &mut init);
            self.global(&name, channel, Some(init));
        }
    }

    fn channel(&mut self, id: usize) -> V {
        self.addr(self.g(&format!("channel_{id}")))
    }

    pub(super) fn cancel_tweens(&mut self, component: Option<DeclId>) {
        if let Some(engine) = self.module.engine {
            for t in &engine.tweens {
                if component.is_none_or(|key| key == t.component) {
                    let c = self.channel(t.start.index());
                    self.call("recs_track_cancel", &[c, self.cmd("entity")]);
                }
            }
        }
    }
    pub(super) fn drop_tweens(&mut self) {
        if let Some(engine) = self.module.engine {
            for t in &engine.tweens {
                let c = self.channel(t.start.index());
                self.call("recs_channel_drop", &[c]);
            }
        }
    }

    fn tween_rgb(&self, value: L, first: u32) -> V {
        let byte = |i: u32| self.load(self.member(value, &format!("m{}", first + i)));
        self.record(
            self.named("eng_color"),
            &[("r", byte(0)), ("g", byte(1)), ("b", byte(2))],
        )
    }

    fn sample_rgb(&mut self, values: L, x: V, result: L, first: u32) {
        let cache = self.member(values, "cache");
        for i in 0..3 {
            let ptr = self.addr(self.elem(cache, self.size(2 * i)));
            let v = self.call("recs_sample_tint", &[ptr, x]);
            self.store(self.member(result, &format!("m{}", first + i as u32)), v);
        }
    }

    pub(super) fn tween_function(&mut self, index: usize, f: &Function) -> bool {
        let Some(engine) = self.module.engine else {
            return false;
        };
        let tracks = &engine.tweens;
        let Some(i) = tracks
            .partition_point(|t| t.start.index() <= index)
            .checked_sub(1)
        else {
            return false;
        };
        let t = &tracks[i];
        let id = t.start.index();
        let op = index - id;
        if op >= 5 {
            return false;
        }
        let c = self.channel(id);
        let visual = self.module.visual_color == Some(t.start);
        let arg = |g: &Self, i: u32| g.get(&format!("l{}", f.parameters.start + i));
        let current = self.load(self.arrow(c, "current"));
        let track = self.index(self.load(self.arrow(c, "tracks")), current);
        match op {
            0 => {
                let [entity, goal, length, delay, curve, cycles, reverse, append] =
                    std::array::from_fn(|j| arg(self, j as u32));
                for (j, other) in tracks.iter().enumerate() {
                    if i != j
                        && (t.path.starts_with(&other.path) || other.path.starts_with(&t.path))
                    {
                        let conflict = self.channel(other.start.index());
                        self.call("recs_track_cancel", &[conflict, entity]);
                    }
                }
                let values = self.named(&format!("tween_values_{id}"));
                let ptr = self.ptr(values);
                if visual {
                    let key = t.component.index();
                    let first = self.module.records[key].start;
                    self.if_(self.not(append), |g| {
                        let prev = g.call("recs_previous", &[c, entity]);
                        let prev = g.cast(prev, ptr);
                        let deferred = g.and(g.truth(prev), |g| g.load(g.arrow(prev, "deferred")));
                        g.if_(deferred, |g| {
                            let mut args = vec![entity];
                            if g.module.host.point_version_components.contains(&key) {
                                args.extend([g.null(PVOID); 2]);
                            }
                            let dst = g.call(&format!("recs_find_{key}"), &args);
                            let dst = g.deref(dst);
                            g.sample_rgb(
                                g.deref(prev),
                                g.load(g.arrow(prev, "sample")),
                                dst,
                                first,
                            );
                            g.call("eng_restyle_color", &[entity, g.tween_rgb(dst, first)]);
                        });
                    });
                }
                let data = self.call(
                    "recs_tween_enqueue",
                    &[
                        c,
                        entity,
                        length,
                        delay,
                        curve,
                        cycles,
                        reverse,
                        append,
                        self.get("recs_elapsed"),
                    ],
                );
                let place = self.deref(self.cast(data, ptr));
                self.store(place, self.record(values, &[("to", goal)]));
            }
            1 => {
                let next = self.call("recs_track_next", &[c, arg(self, 0)]);
                let ty = self.rty(f.result);
                let Type::Record(r) = f.result else {
                    unreachable!()
                };
                let first = self.module.records[r.index()].start;
                let entity = self.ternary(
                    next,
                    |g| {
                        let row =
                            g.index(g.load(g.arrow(c, "tracks")), g.load(g.arrow(c, "current")));
                        g.load(g.member(row, "entity"))
                    },
                    |g| g.u64(0),
                );
                self.ret(Some(self.record(
                    ty,
                    &[
                        (&format!("m{first}"), entity),
                        (&format!("m{}", first + 1), self.not(next)),
                    ],
                )));
            }
            2 => {
                let values = self.named(&format!("tween_values_{id}"));
                let ptr = self.ptr(values);
                let data = self.cast(self.load(self.arrow(c, "values")), ptr);
                let v = self.index(data, current);
                let from = self.member(v, "from");
                let to = self.member(v, "to");
                let input = self.deref(arg(self, 0));
                let captured = self.member(track, "captured");
                self.if_(self.not(self.load(captured)), |g| {
                    g.store(from, g.load(input));
                    g.store(captured, g.bool(true));
                    g.retain_value(f.result, from);
                    if !t.custom
                        && let Type::Record(owner) = f.result
                    {
                        let first = g.module.records[owner.index()].start;
                        if matches!(t.kind, "Color" | "UiPaint") {
                            for j in 0..3 {
                                let field = format!("m{}", first + j);
                                let pair =
                                    g.addr(g.elem(g.member(v, "cache"), g.size(2 * j as u64)));
                                g.call(
                                    "recs_prepare_tint",
                                    &[
                                        pair,
                                        g.load(g.member(from, &field)),
                                        g.load(g.member(to, &field)),
                                    ],
                                );
                            }
                        } else if t.kind == "Quat" {
                            let mut dot = None;
                            for k in first..first + 4 {
                                let field = format!("m{k}");
                                let x = g.mul(
                                    g.cast(g.load(g.member(from, &field)), F64),
                                    g.load(g.member(to, &field)),
                                );
                                dot = Some(dot.map_or(x, |d| g.add(d, x)));
                            }
                            let cache = g.addr(g.member(v, "cache"));
                            g.call("recs_prepare_quat", &[cache, dot.unwrap()]);
                        }
                    }
                });
                let x = self.load(self.arrow(c, "progress"));
                let finished = self.load(self.arrow(c, "finished"));
                if visual {
                    let first = self.module.records[t.component.index()].start;
                    let entity = self.load(self.member(track, "entity"));
                    let deferred = self.member(v, "deferred");
                    let in_range = self.band(self.ge(x, self.f64(0.)), self.le(x, self.f64(1.)));
                    let active = self.band(self.not(finished), in_range);
                    self.if_(active, |g| {
                        let sent = g.call(
                            "eng_tween_color",
                            &[entity, g.tween_rgb(from, first), g.tween_rgb(to, first), x],
                        );
                        g.if_(sent, |g| {
                            g.store(g.member(v, "sample"), x);
                            g.store(deferred, g.bool(true));
                            g.ret(Some(g.load(input)));
                        });
                    });
                    self.if_(self.load(deferred), |g| {
                        g.call("eng_restyle_color", &[entity, g.tween_rgb(input, first)]);
                        g.store(deferred, g.bool(false));
                    });
                }
                if t.custom {
                    let v = self.select(arg(self, 1), self.load(to), self.load(from));
                    self.retain_value(f.result, self.spill(v));
                    self.ret(Some(v));
                } else {
                    self.interpolate_tween(t, f.result, v, x, finished);
                }
            }
            3 => {
                let entity = self.load(self.member(track, "entity"));
                self.call("recs_track_cancel", &[c, entity]);
                self.store(self.arrow(c, "current"), self.size(0));
            }
            _ => self.ret(Some(self.load(self.arrow(c, "progress")))),
        }
        true
    }
    fn interpolate_tween(&mut self, t: &Tween, ty: Type, v: L, x: V, finished: V) {
        let from = self.member(v, "from");
        let to = self.member(v, "to");
        let a = self.load(from);
        let b = self.load(to);
        let end = self.eq(x, self.f64(1.));
        if matches!(ty, Type::Float { .. } | Type::Int { .. } | Type::Duration)
            || !t.kind.is_empty()
        {
            self.if_(self.eq(x, self.f64(0.)), |g| g.ret(Some(a)));
            self.if_(end, |g| g.ret(Some(b)));
        }
        let left = self.sub(self.f64(1.), x);
        let blend = |g: &mut Self, u: V, w: V, a: V, b: V| {
            let p = g.mul(u, a);
            let q = g.mul(w, b);
            g.add(p, q)
        };
        let result = match ty {
            Type::Float { .. } => blend(self, left, x, a, b),
            Type::Int { .. } | Type::Duration => {
                let (min, max) = match ty {
                    Type::Int { signed, bits } => crate::ir::integer_bounds(signed, bits),
                    _ => (0, u64::MAX as i128),
                };
                if min < 0 {
                    self.call(
                        "recs_sample_signed",
                        &[a, b, x, self.i64(min as i64), self.i64(max as i64)],
                    )
                } else {
                    self.call("recs_sample_unsigned", &[a, b, x, self.u64(max as u64)])
                }
            }
            Type::Record(owner) if !t.kind.is_empty() => {
                let first = self.module.records[owner.index()].start;
                let dst = self.spill(a);
                let mut weights = (left, x);
                let count = match t.kind {
                    "Vec2" => 2,
                    "Vec3" => 3,
                    "UiLength" => {
                        let unit = format!("m{}", first + 1);
                        let different = self.ne(
                            self.load(self.member(from, &unit)),
                            self.load(self.member(to, &unit)),
                        );
                        self.if_(different, |g| g.ret(Some(a)));
                        1
                    }
                    "Quat" => {
                        let cache = self.member(v, "cache");
                        let sign = self.load(self.elem(cache, self.size(0)));
                        let angle = self.load(self.elem(cache, self.size(1)));
                        let inv = self.load(self.elem(cache, self.size(2)));
                        let weight = |g: &mut Self, z: V| {
                            g.ternary(
                                g.truth(angle),
                                |g| {
                                    let phase = g.mul(z, angle);
                                    let sine = g.intrinsic(c"llvm.sin", phase);
                                    g.mul(sine, inv)
                                },
                                |_| z,
                            )
                        };
                        let u = weight(self, left);
                        let w = weight(self, x);
                        weights = (u, self.mul(sign, w));
                        4
                    }
                    "Color" | "UiPaint" => {
                        self.sample_rgb(v, x, dst, first);
                        if t.kind == "UiPaint" {
                            let field = format!("m{}", first + 3);
                            let alpha = self.call(
                                "recs_sample_alpha",
                                &[
                                    self.load(self.member(from, &field)),
                                    self.load(self.member(to, &field)),
                                    x,
                                ],
                            );
                            self.store(self.member(dst, &field), alpha);
                        }
                        0
                    }
                    _ => 4,
                };
                for k in first..first + count {
                    let field = format!("m{k}");
                    let value = blend(
                        self,
                        weights.0,
                        weights.1,
                        self.load(self.member(from, &field)),
                        self.load(self.member(to, &field)),
                    );
                    self.assign(self.member(dst, &field), value);
                }
                self.load(dst)
            }
            _ => {
                let done = self.band(finished, end);
                let value = self.select(self.truth(done), b, a);
                self.retain_value(ty, self.spill(value));
                value
            }
        };
        self.ret(Some(result));
    }
}
