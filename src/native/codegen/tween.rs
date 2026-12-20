use super::c::{C, c_type};
use crate::ir::Type;
use crate::native::low::Function;
use crate::syntax::ast::{DeclId, Tween};

impl C<'_, '_> {
    fn tracks(&self) -> &[Tween] {
        self.module.engine.map_or(&[], |e| &e.tweens)
    }

    pub(super) fn has_tweens(&self) -> bool {
        !self.tracks().is_empty()
    }

    pub(super) fn tween_storage(&mut self) {
        if !self.has_tweens() {
            return;
        }
        self.services.math = true;
        self.services.failure = true;
        self.line(format_args!(
            "static inline double recs_cubic(uint32_t curve, double x) {{"
        ));
        self.line(format_args!("switch (curve) {{"));
        for (i, [a, b, c]) in self
            .module
            .engine
            .unwrap()
            .curves
            .iter()
            .copied()
            .enumerate()
        {
            self.line(format_args!(
                "case {}: return x*({a:e} + x*({b:e} + x*{c:e}));",
                7 + i
            ));
        }
        self.line(format_args!("default: return x; }} }}"));
        self.out.push_str(include_str!("../runtime/tween.c"));
        for i in 0..self.tracks().len() {
            let id = self.tracks()[i].start.index();
            let Some(ty) = self.module.functions[id + 2]
                .as_ref()
                .map(|f| f.result)
                .or_else(|| {
                    self.module.functions[id]
                        .as_ref()
                        .map(|f| self.module.local_types[f.parameters.start as usize + 1])
                })
            else {
                self.line(format_args!("static recs_channel channel_{id};"));
                continue;
            };
            self.use_type(ty);
            let name = c_type(ty);
            let track = &self.tracks()[i];
            let cache = match (track.custom, track.kind) {
                _ if Some(track.start) == self.module.visual_color => {
                    "double linear[3], delta[3], sample; bool deferred;"
                }
                (false, "Quat") => "double angle, inverse_sine, sign;",
                (false, "Color" | "UiPaint") => "double linear[3], delta[3];",
                _ => "",
            };
            self.line(format_args!(
                "typedef struct {{ {name} from, to; {cache} }} tween_values_{id};"
            ));
            let release = if self.module.layouts.get(ty).owned {
                self.line(format_args!("static void tween_release_{id}(void *raw) {{"));
                self.line(format_args!("tween_values_{id} *v = raw;"));
                self.drop_value(ty, "v->from");
                self.drop_value(ty, "v->to");
                self.line(format_args!("}}"));
                format!("tween_release_{id}")
            } else {
                "NULL".into()
            };
            self.line(format_args!("static recs_channel channel_{id} = {{.stride = sizeof(tween_values_{id}), .release = {release}}};"));
        }
    }

    pub(super) fn drop_tweens(&mut self) {
        for i in 0..self.tracks().len() {
            let id = self.tracks()[i].start.index();
            self.line(format_args!("recs_channel_drop(&channel_{id});"));
        }
    }

    pub(super) fn cancel_tweens(&mut self, component: Option<DeclId>) {
        for i in 0..self.tracks().len() {
            let track = &self.tracks()[i];
            if component.is_none_or(|data| data == track.component) {
                let id = track.start.index();
                self.line(format_args!(
                    "recs_track_cancel(&channel_{id}, cmd.entity);"
                ));
            }
        }
    }

    pub(super) fn tween_function(&mut self, index: usize, f: &Function) -> bool {
        let tracks = self.tracks();
        let Some(i) = tracks
            .partition_point(|t| t.start.index() <= index)
            .checked_sub(1)
        else {
            return false;
        };
        let track = &tracks[i];
        let id = track.start.index();
        let op = index - id;
        if op >= 5 {
            return false;
        }
        let kind = track.kind;
        let custom = track.custom;
        let visual = Some(track.start) == self.module.visual_color;
        let component = track.component.index();
        let arg = |offset: u32| format!("l{}", f.parameters.start + offset);
        self.line(format_args!("recs_channel *c = &channel_{id};"));
        match op {
            0 => {
                let [entity, goal, length, delay, curve, cycles, reverse, append] =
                    std::array::from_fn(|i| arg(i as u32));
                for j in 0..self.tracks().len() {
                    let a = &self.tracks()[i].path;
                    let other = &self.tracks()[j];
                    if i != j && (a.starts_with(&other.path) || other.path.starts_with(a)) {
                        let conflict = other.start.index();
                        self.line(format_args!(
                            "recs_track_cancel(&channel_{conflict}, {entity});"
                        ));
                    }
                }
                if visual {
                    // Materialize the last published sample before replacing a
                    // track. Appending instead captures the preceding endpoint.
                    let outputs = if self
                        .module
                        .host
                        .point_version_components
                        .contains(&component)
                    {
                        ", NULL, NULL"
                    } else {
                        ""
                    };
                    let first = self.module.records[component].start;
                    let ty = c_type(Type::Record(self.module.engine.unwrap().color.unwrap()));
                    self.line(format_args!("if (!{append} && c->capacity) {{"));
                    self.line(format_args!("size_t old = *recs_track_link(c, {entity});"));
                    self.line(format_args!(
                        "if (old) {{ tween_values_{id} *prev = (void *)(c->values + old*c->stride);"
                    ));
                    self.line(format_args!("if (prev->deferred) {{ {ty} *dst = recs_find_{component}({entity}{outputs});"));
                    for j in 0..3 {
                        self.line(format_args!("dst->m{} = recs_tint(prev->linear[{j}] + prev->sample*prev->delta[{j}]);",first+j));
                    }
                    self.line(format_args!("eng_restyle_color({entity}, (eng_color){{dst->m{first},dst->m{},dst->m{}}});", first+1,first+2));
                    self.line(format_args!("}} }} }}"));
                }
                self.line(format_args!("recs_track track = {{.entity={entity}, .start={delay}, .duration={length}, .curve={curve}, .cycles={cycles}, .reverse={reverse}}};"));
                self.line(format_args!(
                    "tween_values_{id} *v = recs_track_start(c, track, recs_elapsed, {append});"
                ));
                self.line(format_args!("*v = (tween_values_{id}){{.to = {goal}}};"));
            }
            1 => {
                let result = c_type(f.result);
                self.line(format_args!(
                    "if (!recs_track_next(c, {})) return ({result}){{0, true}};",
                    arg(0)
                ));
                self.line(format_args!(
                    "return ({result}){{c->tracks[c->current].entity, false}};"
                ));
            }
            2 => {
                let ty = f.result;
                self.line(format_args!(
                    "tween_values_{id} *v = (void *)(c->values + c->current * c->stride);"
                ));
                self.line(format_args!("recs_track *track = &c->tracks[c->current];"));
                self.line(format_args!(
                    "if (!track->captured) {{ v->from = *{}; track->captured = true;",
                    arg(0)
                ));
                self.retain_value(ty, "v->from");
                if !custom && let Type::Record(owner) = ty {
                    self.prepare_tween(kind, self.module.records[owner.index()].start);
                }
                self.line(format_args!("}}"));
                if visual {
                    let first = self.module.records[component].start;
                    let rgb = |v: &str| {
                        format!(
                            "(eng_color){{v->{v}.m{first},v->{v}.m{},v->{v}.m{}}}",
                            first + 1,
                            first + 2
                        )
                    };
                    self.line(format_args!("if (!c->finished && c->progress >= 0 && c->progress <= 1 && eng_tween_color(track->entity, {}, {}, c->progress)) {{",rgb("from"),rgb("to")));
                    self.line(format_args!(
                        "v->sample = c->progress; v->deferred = true; return *{}; }}",
                        arg(0)
                    ));
                    self.line(format_args!("if (v->deferred) {{ eng_restyle_color(track->entity, {}); v->deferred = false; }}",format_args!("(eng_color){{{}->m{first},{}->m{},{}->m{}}}",arg(0),arg(0),first+1,arg(0),first+2)));
                }
                if custom {
                    let name = c_type(ty);
                    self.line(format_args!(
                        "{name} result = {} ? v->to : v->from;",
                        arg(1)
                    ));
                    self.retain_value(ty, "result");
                    self.line(format_args!("return result;"));
                } else {
                    self.interpolate_tween(ty, kind);
                }
            }
            4 => self.line(format_args!("return (float)c->progress;")),
            _ => {
                self.line(format_args!(
                    "recs_track_cancel(c, c->tracks[c->current].entity);"
                ));
                self.line(format_args!("c->current = 0;"));
            }
        }
        true
    }

    // Endpoint-dependent factors are constant for every leg of the track.
    fn prepare_tween(&mut self, kind: &str, first: u32) {
        match kind {
            "Quat" => {
                let dot = (first..first + 4)
                    .map(|k| format!("(double)v->from.m{k}*v->to.m{k}"))
                    .collect::<Vec<_>>()
                    .join(" + ");
                self.line(format_args!("double dot = {dot};"));
                self.line(format_args!("v->sign = dot < 0 ? -1 : 1;"));
                self.line(format_args!(
                    "v->angle = fabs(dot) < 0.99999999 ? acos(fabs(dot)) : 0;"
                ));
                self.line(format_args!(
                    "v->inverse_sine = v->angle ? 1/sin(v->angle) : 0;"
                ));
            }
            "Color" | "UiPaint" => {
                for channel in 0..3 {
                    let k = first + channel;
                    self.line(format_args!(
                        "v->linear[{channel}] = recs_linear_channel(v->from.m{k});"
                    ));
                    self.line(format_args!("v->delta[{channel}] = recs_linear_channel(v->to.m{k}) - v->linear[{channel}];"));
                }
            }
            _ => {}
        }
    }

    fn interpolate_tween(&mut self, ty: Type, kind: &str) {
        let name = c_type(ty);
        self.line(format_args!("double x = c->progress;"));
        if matches!(ty, Type::Float { .. } | Type::Int { .. } | Type::Duration) || !kind.is_empty()
        {
            self.line(format_args!("if (x == 0) return v->from;"));
            self.line(format_args!("if (x == 1) return v->to;"));
        }
        match ty {
            Type::Float { .. } => {
                self.line(format_args!("return ({name})((1-x)*v->from + x*v->to);"))
            }
            Type::Int { .. } | Type::Duration => {
                let (min, max) = match ty {
                    Type::Int { signed, bits } => crate::ir::integer_bounds(signed, bits),
                    _ => (0, u64::MAX as i128),
                };
                self.line(format_args!(
                    "long double y = roundl((1.0L-x)*v->from + (long double)x*v->to);"
                ));
                self.line(format_args!(
                    "return ({name})fminl({max}.0L, fmaxl({min}.0L, y));"
                ));
            }
            Type::Record(owner) if !kind.is_empty() => {
                let first = self.module.records[owner.index()].start;
                self.line(format_args!("{name} a=v->from, b=v->to, result=a;"));
                let count = match kind {
                    "Vec2" => 2,
                    "Vec3" | "Color" => 3,
                    "UiLength" => 1,
                    _ => 4,
                };
                if kind == "Quat" {
                    self.line(format_args!(
                        "double u = v->angle ? sin((1-x)*v->angle)*v->inverse_sine : 1-x;"
                    ));
                    self.line(format_args!(
                        "double w = v->sign * (v->angle ? sin(x*v->angle)*v->inverse_sine : x);"
                    ));
                } else if kind == "UiLength" {
                    let unit = first + 1;
                    self.line(format_args!("if (a.m{unit} != b.m{unit}) return a;"));
                }
                for k in first..first + count {
                    let expr = match kind {
                        "Quat" => format!("u*a.m{k} + w*b.m{k}"),
                        "UiPaint" if k == first + 3 => {
                            format!("(uint8_t)fmin(255, fmax(0, .5 + (1-x)*a.m{k} + x*b.m{k}))")
                        }
                        "UiPaint" | "Color" => {
                            let channel = k - first;
                            format!("recs_tint(v->linear[{channel}] + x*v->delta[{channel}])")
                        }
                        _ => format!("(1-x)*a.m{k} + x*b.m{k}"),
                    };
                    self.line(format_args!("result.m{k} = {expr};"));
                }
                self.line(format_args!("return result;"));
            }
            _ => {
                self.line(format_args!(
                    "{name} result = c->finished && x == 1 ? v->to : v->from;"
                ));
                self.retain_value(ty, "result");
                self.line(format_args!("return result;"));
            }
        }
    }
}
