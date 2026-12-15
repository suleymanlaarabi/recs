use super::c::{C, c_type};
use crate::ir::{Engine, Type};
use crate::native::low::{Function, Storage};
use crate::syntax::ast::DeclId;

impl C<'_, '_> {
    pub(super) fn engine_runtime(&mut self) {
        let Some(engine) = self.module.engine else {
            return;
        };
        let uses_math = engine.functions.iter().any(|(id, name)| {
            matches!(*name, "rotation_euler" | "look_at")
                && self.module.functions[id.index()].is_some()
        });
        if uses_math || self.module.engine_graphics {
            self.services.math = true;
            self.out.push_str(include_str!("../runtime/engine_math.c"));
        }
        if self.module.engine_graphics {
            self.line(format_args!(
                "#define ENG_INPUT {}",
                self.module.engine_input
            ));
            self.out.push_str("#include <SDL3/SDL.h>\n");
            self.out
                .push_str(include_str!("../runtime/engine_shaders.inc"));
            self.out.push_str(include_str!("../runtime/engine.c"));
        }
    }

    pub(super) fn engine_invoke(&mut self, work: usize) {
        let id = self.module.engine.unwrap().host_work[work].unwrap();
        self.invocation(id);
    }

    pub(super) fn engine_sync(&mut self) {
        self.line(format_args!("eng_dirty &= ~1u;"));
        self.line(format_args!("eng_begin_sync();"));
        self.engine_invoke(Engine::SYNC);
        self.line(format_args!("eng_end_sync();"));
    }

    pub(super) fn engine_snapshots(&mut self) {
        if self.module.engine_snapshots[0] {
            self.engine_invoke(Engine::INPUT);
        }
        if self.module.engine_snapshots[1] {
            self.engine_invoke(Engine::SIZE);
        }
    }

    pub(super) fn engine_mark_changes(&mut self, work: usize) {
        if self.module.schedule.facts.bodies[work].boundary.is_some()
            && let Some(&flags) = self.module.engine_changes.get(work)
            && flags != 0
        {
            self.line(format_args!("eng_dirty |= {flags}u;"));
        }
    }

    pub(super) fn engine_draw(&mut self) {
        self.line(format_args!("if (eng_window_count) {{"));
        self.indent += 1;
        for (flag, work, reset, finish) in [
            (2, Engine::BOXES, "eng_begin_boxes()", "eng_finish_boxes()"),
            (4, Engine::LIGHTS, "eng_light_count = 0", ""),
            (8, Engine::VIEWS, "eng_view_count = 0", "eng_finish_views()"),
        ] {
            self.line(format_args!("if (eng_dirty & {flag}u) {{"));
            self.indent += 1;
            self.line(format_args!("{reset};"));
            self.engine_invoke(work);
            if !finish.is_empty() {
                self.line(format_args!("{finish};"));
            }
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        self.line(format_args!("if (eng_dirty & 12u) eng_update_lighting();"));
        self.line(format_args!("eng_dirty &= ~14u;"));
        self.line(format_args!("eng_present();"));
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn engine_function(&mut self, index: usize, function: &Function) -> bool {
        let Some(&name) = self
            .module
            .engine
            .and_then(|engine| engine.functions.get(&DeclId::from_index(index)))
        else {
            return false;
        };
        if !self.module.engine_graphics && !matches!(name, "rotation_euler" | "look_at") {
            return false;
        }
        let args = function
            .parameters
            .clone()
            .map(|local| {
                let ty = self.module.local_types[local as usize];
                let indirect = !matches!(self.module.storage[local as usize], Storage::Value);
                (format!("l{local}"), ty, indirect)
            })
            .collect::<Vec<_>>();
        let member = |arg: usize, field: usize| {
            let (name, ty, indirect) = &args[arg];
            self.engine_member(*ty, name, *indirect, field)
        };
        let record = |arg: usize, name: &str, count: usize| {
            let fields = (0..count)
                .map(|field| member(arg, field).0)
                .collect::<Vec<_>>()
                .join(", ");
            format!("({name}){{{fields}}}")
        };
        let pose = |arg: usize| {
            let fields = [(0, "eng_vec", 3), (1, "eng_quat", 4), (2, "eng_vec", 3)];
            let parts = fields
                .into_iter()
                .map(|(index, name, count)| {
                    let (expr, ty) = member(arg, index);
                    self.engine_record(ty, &expr, name, count)
                })
                .collect::<Vec<_>>()
                .join(", ");
            format!("(eng_pose){{{parts}}}")
        };
        let component = |arg, field, name, count| {
            let (expr, ty) = member(arg, field);
            self.engine_record(ty, &expr, name, count)
        };
        let call = match name {
            "__engine_window" => {
                let (title, _) = member(1, 0);
                let (width, _) = member(1, 1);
                let (height, _) = member(1, 2);
                let clear = component(1, 3, "eng_color", 3);
                format!(
                    "eng_set_window({}, {title}.data, {title}.length, {width}, {height}, {clear});",
                    args[0].0
                )
            }
            "__engine_box" => format!(
                "eng_add_box({}, {}, {});",
                pose(0),
                record(1, "eng_color", 3),
                args[2].0
            ),
            "__engine_light" => {
                let color = component(2, 0, "eng_color", 3);
                let (intensity, _) = member(2, 1);
                let (priority, _) = member(2, 2);
                format!(
                    "eng_add_light({}, {}, {color}, {intensity}, {priority}, {});",
                    args[0].0,
                    pose(1),
                    args[3].0
                )
            }
            "__engine_view" => format!(
                "eng_add_view({}, {}, {}, {}, {});",
                args[0].0,
                args[1].0,
                pose(2),
                record(3, "eng_lens", 3),
                record(4, "eng_viewport", 6)
            ),
            "__engine_keep_alive" => "eng_keep_alive = true;".into(),
            "__engine_close_requested" => format!("return eng_close_requested({});", args[0].0),
            "window_input" => {
                self.line(format_args!(
                    "const eng_input input = eng_get_input({});",
                    args[0].0
                ));
                format!(
                    "return ({}){{input.focused, input.x, input.y, input.dx, input.dy}};",
                    c_type(function.result)
                )
            }
            "window_size" => {
                self.line(format_args!(
                    "const eng_size size = eng_get_size({});",
                    args[0].0
                ));
                format!(
                    "return ({}){{size.width, size.height, size.pixel_width, size.pixel_height}};",
                    c_type(function.result)
                )
            }
            "rotation_euler" | "look_at" => {
                let rotation = if name == "look_at" {
                    format!(
                        "eng_look_at({}, {}, {})",
                        record(0, "eng_vec", 3),
                        record(1, "eng_vec", 3),
                        record(2, "eng_vec", 3)
                    )
                } else {
                    format!(
                        "eng_rotation_euler({}, {}, {})",
                        args[0].0, args[1].0, args[2].0
                    )
                };
                self.line(format_args!("const eng_quat rotation = {rotation};"));
                format!(
                    "return ({}){{rotation.x, rotation.y, rotation.z, rotation.w}};",
                    c_type(function.result)
                )
            }
            key => {
                let event = if key.ends_with("_down") {
                    1
                } else if key.ends_with("_pressed") {
                    2
                } else {
                    4
                };
                if key.starts_with("__engine_primary_") {
                    format!(
                        "return eng_window_count && eng_button(eng_windows, {}, {event}, false);",
                        args[0].0
                    )
                } else {
                    self.line(format_args!(
                        "const eng_window *window = eng_find_window({});",
                        args[0].0
                    ));
                    format!(
                        "return window && eng_button(window, {}, {event}, {});",
                        args[1].0,
                        key.starts_with("mouse_")
                    )
                }
            }
        };
        self.line(format_args!("{call}"));
        true
    }

    fn engine_record(&self, ty: Type, expr: &str, name: &str, count: usize) -> String {
        let fields = (0..count)
            .map(|field| self.engine_member(ty, expr, false, field).0)
            .collect::<Vec<_>>()
            .join(", ");
        format!("({name}){{{fields}}}")
    }

    fn engine_member(&self, ty: Type, expr: &str, indirect: bool, index: usize) -> (String, Type) {
        let Type::Record(owner) = ty else {
            unreachable!("engine record")
        };
        let field = self.module.records[owner.index()].start as usize + index;
        let access = if indirect { "->" } else { "." };
        (
            format!("{expr}{access}m{field}"),
            self.module.field_types[field],
        )
    }
}
