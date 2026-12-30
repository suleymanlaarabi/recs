//! Bodies of the built-in engine functions declared in `engine.ecs`.
use super::super::cg::*;
use super::super::engine::Init;
use super::super::{Gen, Value};
use crate::ir::{Engine, Type};
use crate::native::low::{Function, Storage};
use crate::syntax::ast::DeclId;

/// One engine function with its parameters resolved to places.
struct Call<'a> {
    id: DeclId,
    name: &'static str,
    engine: &'a Engine,
    args: Vec<(L, Type)>,
    result: Type,
}

impl Call<'_> {
    fn value(&self, g: &Gen<'_>, arg: usize) -> V {
        g.load(self.args[arg].0)
    }

    fn member(&self, g: &Gen<'_>, arg: usize, field: usize) -> (L, Type) {
        g.engine_member(self.args[arg].1, self.args[arg].0, field)
    }

    fn scalar(&self, g: &Gen<'_>, arg: usize, field: usize) -> V {
        g.load(self.member(g, arg, field).0)
    }

    fn component(&self, g: &mut Gen<'_>, arg: usize, field: usize, name: &str, count: usize) -> V {
        let (place, ty) = self.member(g, arg, field);
        g.engine_record(ty, place, name, count)
    }

    fn record(&self, g: &mut Gen<'_>, arg: usize, name: &str, count: usize) -> V {
        let (place, ty) = self.args[arg];
        g.engine_record(ty, place, name, count)
    }

    fn pose(&self, g: &mut Gen<'_>, arg: usize) -> V {
        let position = self.component(g, arg, 0, "eng_vec", 3);
        let rotation = self.component(g, arg, 1, "eng_quat", 4);
        let scale = self.component(g, arg, 2, "eng_vec", 3);
        let ty = g.named("eng_pose");
        g.literal(ty, &[Init::V(position), Init::V(rotation), Init::V(scale)])
    }

    /// The pose of a flat scene entity. With a hierarchy the renderer
    /// propagates the pose itself and ignores this one.
    fn world_pose(&self, g: &mut Gen<'_>, transform: usize) -> V {
        if self.engine.hierarchy() {
            let ty = g.named("eng_pose");
            g.literal(ty, &[])
        } else {
            self.pose(g, transform)
        }
    }

    fn result(&self, g: &mut Gen<'_>, items: &[Init]) {
        let ty = g.rty(self.result);
        let v = g.literal(ty, items);
        g.ret(Some(v));
    }
}

pub(in super::super) const TEXTURES: &str = "eng_textures";

fn field(g: &Gen<'_>, place: L, name: &str) -> V {
    g.load(g.member(place, name))
}

impl Gen<'_> {
    /// The body of a built-in engine function. False when the function is
    /// ordinary code.
    pub(in super::super) fn engine_function(&mut self, index: usize, function: &Function) -> bool {
        let module = self.module;
        let Some(engine) = module.engine else {
            return false;
        };
        let Some(&name) = engine.functions.get(&DeclId::from_index(index)) else {
            return false;
        };
        if !module.engine_graphics
            && !matches!(
                name,
                "rotation_euler"
                    | "look_at"
                    | "pose_parent"
                    | "__engine_mesh_hit"
                    | "__engine_mesh_near"
                    | "__engine_mesh_box"
                    | "mesh_cut"
                    | "mesh_refine"
                    | "__engine_mesh_rims"
                    | "mesh_relax"
                    | "mesh_append"
                    | "mesh_tube"
                    | "__engine_mesh_point"
                    | "__engine_mesh_at"
                    | "__engine_mesh_bake"
                    | "__engine_texel"
                    | "__engine_mesh_load"
                    | "__engine_mesh_bone"
                    | "__engine_shape_of"
            )
        {
            return false;
        }
        let args = function
            .parameters
            .clone()
            .map(|local| {
                let local = local as usize;
                let place = self.lp(local);
                let place = if matches!(module.storage[local], Storage::Value) {
                    place
                } else {
                    let pointer = self.load(place);
                    self.deref(pointer)
                };
                (place, module.local_types[local])
            })
            .collect();
        let call = Call {
            id: DeclId::from_index(index),
            name,
            engine,
            args,
            result: function.result,
        };
        match name {
            "despawn_tree" => return self.despawn_tree(&call),
            "reorder" | "__engine_table_extent" => self.table_function(&call),
            "__engine_keep_alive" | "__engine_close_requested" => self.window_function(&call),
            "__engine_mesh_hit" | "__engine_mesh_near" | "__engine_mesh_box" => {
                self.mesh_query(&call)
            }
            "__engine_mesh_load" | "__engine_mesh_bone" => self.mesh_file(&call),
            "__engine_texel" => self.texel(&call),
            "mesh_cut"
            | "mesh_refine"
            | "__engine_mesh_rims"
            | "mesh_relax"
            | "mesh_append"
            | "mesh_tube"
            | "__engine_mesh_point"
            | "__engine_mesh_at"
            | "__engine_mesh_bake" => self.mesh_tool(&call),
            "__engine_shape_of" => self.window_function(&call),
            _ if name.starts_with("__engine_rows_") => self.table_function(&call),
            _ if name.starts_with("__engine_ui_") => self.ui_function(&call),
            _ if name.starts_with("__engine_primary_") => self.window_function(&call),
            _ if name.starts_with("__engine_") => self.scene_function(&call),
            _ => self.window_function(&call),
        }
        true
    }

    /// The table of the pictures, then their pixels.
    pub(in super::super) fn textures(&mut self) {
        let pictures = self.module.textures;
        if self.has_global(TEXTURES) || pictures.is_empty() {
            return;
        }
        let mut start = 3 * pictures.len() as u32;
        let mut bytes = Vec::new();
        for picture in pictures {
            for word in [picture.width, picture.height, start] {
                bytes.extend(word.to_le_bytes());
            }
            start += picture.width * picture.height;
        }
        for picture in pictures {
            bytes.extend(&picture.pixels);
        }
        self.table_global(TEXTURES, U32, &bytes, true);
    }

    /// Read a picture on the CPU, see `core/texture.c`.
    fn texel(&mut self, call: &Call<'_>) {
        self.textures();
        let ty = self.rty(call.result);
        let out = self.temp(ty);
        self.clear(out);
        // A program without a picture never calls this.
        if self.has_global(TEXTURES) {
            self.runtime("recs_texel", VOID, &[PVOID, U32, F32, F32, PVOID, PVOID]);
            let Type::Record(owner) = call.result else {
                unreachable!()
            };
            let [color, alpha] = [0, 1].map(|at| {
                let field = self.module.records[owner.index()].start + at;
                let place = self.member(out, &format!("m{field}"));
                let place = self.addr(place);
                self.cast(place, PVOID)
            });
            let table = self.g(TEXTURES);
            let repeat = call.value(self, 3);
            let [u, v] = [1, 2].map(|at| {
                let value = call.value(self, at);
                self.mul(value, repeat)
            });
            let table = V {
                v: table.p,
                t: PVOID,
            };
            let picture = call.value(self, 0);
            self.call("recs_texel", &[table, picture, u, v, color, alpha]);
        }
        let result = self.load(out);
        self.ret(Some(result));
    }

    /// Read an embedded `MeshFile`, see `meshes/query.c`.
    fn mesh_file(&mut self, call: &Call<'_>) {
        const NAME: &str = "recs_mesh_files";
        if !self.has_global(NAME) {
            // The start of each file in words, then the files.
            let files = self.module.mesh_files;
            let mut start = files.len();
            let mut bytes = Vec::new();
            for file in files {
                bytes.extend((start as u32).to_le_bytes());
                start += file.len() / 4;
            }
            bytes.extend(files.concat());
            // A program without a file never calls this with a valid one.
            if bytes.is_empty() {
                bytes.resize(4, 0);
            }
            self.table_global(NAME, U32, &bytes, true);
        }
        let files = self.g(NAME);
        let files = V {
            v: files.p,
            t: PVOID,
        };
        if call.name == "__engine_mesh_load" {
            self.runtime("recs_mesh_load", VOID, &[PVOID, PVOID, U32]);
            let data = self.addr(call.args[0].0);
            let args = [self.cast(data, PVOID), files, call.value(self, 1)];
            self.call("recs_mesh_load", &args);
        } else {
            self.runtime("recs_mesh_bone", U32, &[PVOID, U32, PVOID]);
            let name = self.addr(call.args[1].0);
            let args = [files, call.value(self, 0), self.cast(name, PVOID)];
            let bone = self.call("recs_mesh_bone", &args);
            self.ret(Some(bone));
        }
    }

    /// Questions about the points and faces of a `MeshData`, see `meshes/query.c`.
    fn mesh_query(&mut self, call: &Call<'_>) {
        let data = self.addr(call.args[0].0);
        let mut args = vec![self.cast(data, PVOID)];
        match call.name {
            "__engine_mesh_box" => {
                let ty = self.rty(call.result);
                let out = self.temp(ty);
                self.runtime("recs_mesh_box", VOID, &[PVOID, PVOID]);
                let place = self.addr(out);
                args.push(self.cast(place, PVOID));
                self.call("recs_mesh_box", &args);
                let bounds = self.load(out);
                self.ret(Some(bounds));
            }
            "__engine_mesh_hit" => {
                let ty = self.struct_ty("recs_mesh_cross", &[("face", U32), ("distance", F32)]);
                self.runtime(
                    "recs_mesh_hit",
                    ty,
                    &[PVOID, F32, F32, F32, F32, F32, F32, BOOL],
                );
                for vector in 1..3 {
                    args.extend((0..3).map(|axis| call.scalar(self, vector, axis)));
                }
                args.push(call.value(self, 3));
                let cross = self.call("recs_mesh_hit", &args);
                let cross = self.spill(cross);
                let items = ["face", "distance"].map(|name| Init::V(field(self, cross, name)));
                call.result(self, &items);
            }
            _ => {
                self.runtime(
                    "recs_mesh_near",
                    VOID,
                    &[PVOID, F32, F32, F32, F32, F32, F32, F32, PVOID, PVOID],
                );
                for vector in 1..3 {
                    args.extend((0..3).map(|axis| call.scalar(self, vector, axis)));
                }
                args.push(call.value(self, 3));
                for table in 0..2 {
                    let place = self.addr(call.member(self, 4, table).0);
                    args.push(self.cast(place, PVOID));
                }
                self.call("recs_mesh_near", &args);
            }
        }
    }

    /// Changes of the shape of a `MeshData`, see `meshes/tools.c`. Records and
    /// tables go by address.
    fn mesh_tool(&mut self, call: &Call<'_>) {
        let (name, types): (&str, &[Ty]) = match call.name {
            "mesh_cut" => ("recs_mesh_cut", &[PVOID; 2]),
            "mesh_refine" => ("recs_mesh_refine", &[PVOID; 2]),
            "__engine_mesh_rims" => ("recs_mesh_rims", &[PVOID; 3]),
            "mesh_relax" => ("recs_mesh_relax", &[PVOID, PVOID, U32]),
            "mesh_append" => ("recs_mesh_append", &[PVOID; 2]),
            "mesh_tube" => ("recs_mesh_tube", &[PVOID, PVOID, BOOL]),
            "__engine_mesh_point" => ("recs_mesh_point", &[PVOID, U32, PVOID]),
            "__engine_mesh_at" => ("recs_mesh_at", &[PVOID, U32, F32, F32, F32, PVOID]),
            _ => ("recs_mesh_bake", &[PVOID; 3]),
        };
        let mut args = Vec::new();
        let count = call.args.len();
        for index in 0..count {
            match call.name {
                "__engine_mesh_at" if index == 2 => {
                    args.extend((0..3).map(|axis| call.scalar(self, index, axis)));
                    continue;
                }
                "__engine_mesh_rims" if index == 1 => {}
                "__engine_mesh_bake" if index == 1 => {}
                _ if types[args.len()] != PVOID => {
                    args.push(call.value(self, index));
                    continue;
                }
                _ => {
                    let place = self.addr(call.args[index].0);
                    args.push(self.cast(place, PVOID));
                    continue;
                }
            }
            // Both tables of a record.
            for field in 0..2 {
                let place = self.addr(call.member(self, index, field).0);
                args.push(self.cast(place, PVOID));
            }
        }
        self.runtime(name, VOID, types);
        self.call(name, &args);
    }

    /// Queue the despawn of a whole subtree, children first.
    fn despawn_tree(&mut self, call: &Call<'_>) -> bool {
        let module = self.module;
        let engine = call.engine;

        // Use the deferred queue as the traversal frontier. Reverse just
        // this suffix so every child is published before its parent.
        let Some(command) = module
            .commands
            .commands
            .iter()
            .position(|c| matches!(c.action, crate::native::commands::Action::Despawn))
        else {
            return false;
        };
        let parent = engine.parent.unwrap().index();
        let root = call.value(self, 0);
        let site = self.cstr("despawn_tree");
        let kind = self.u32(command as u64);
        let count = self.g("recs_command_count");
        let commands = self.g("recs_commands");
        let graph = self.g(&format!("r{parent}"));
        let graph = self.addr(graph);
        let start = self.spill(self.load(count));
        self.call("recs_append", &[kind, root, self.size(0), site]);
        // The frontier grows while it is walked: re-read the count.
        let i = self.spill(self.load(start));
        self.while_(
            |g| {
                let n = g.load(count);
                g.lt(g.load(i), n)
            },
            |g| {
                let list = g.load(commands);
                let target = g.load(g.member(g.index(list, g.load(i)), "entity"));
                let first = g.call("recs_pair_first", &[graph, g.u32(1), target]);
                let row = g.spill(first);
                g.while_(
                    |g| g.load(row),
                    |g| {
                        let rows = g.load(g.arrow(graph, "rows"));
                        let at = g.sub(g.load(row), g.u32(1));
                        let pair = g.index(rows, at);
                        let child = g.load(g.elem(g.member(pair, "endpoint"), g.u32(0)));
                        g.call("recs_append", &[kind, child, g.size(0), site]);
                        let link = g.elem(g.member(pair, "link"), g.u32(1));
                        let next = g.load(g.member(link, "next"));
                        let next = g.call("recs_pair_next", &[graph, g.u32(1), target, next]);
                        g.store(row, next);
                    },
                );
                g.inc(i);
            },
        );
        let low = self.spill(self.load(start));
        let high = self.load(count);
        let high = self.sub(high, self.size(1));
        let high = self.spill(high);
        self.while_(
            |g| g.lt(g.load(low), g.load(high)),
            |g| {
                let list = g.load(commands);
                let a = g.index(list, g.load(low));
                let b = g.index(list, g.load(high));
                let swap = g.temp(a.t);
                g.copy(swap, a);
                g.copy(a, b);
                g.copy(b, swap);
                g.inc(low);
                g.dec(high);
            },
        );
        true
    }

    /// Virtual tables and row reordering.
    fn table_function(&mut self, call: &Call<'_>) {
        match call.name {
            "reorder" => {
                let (a, b) = (call.value(self, 0), call.value(self, 1));
                self.call("ui_move", &[a, b]);
            }
            "__engine_table_extent" => {
                let v = self.call("ui_table_extent", &[call.value(self, 0)]);
                self.ret(Some(v));
            }
            "__engine_rows_begin" => {
                let (text, length) = self.string_parts(call.member(self, 2, 2).0);
                let args = [
                    call.value(self, 0),
                    call.value(self, 1),
                    call.scalar(self, 2, 0),
                    call.scalar(self, 2, 1),
                    text,
                    length,
                    call.scalar(self, 2, 3),
                    call.value(self, 3),
                    call.value(self, 4),
                ];
                let v = self.call("ui_rows_begin", &args);
                self.ret(Some(v));
            }
            "__engine_rows_add" => {
                let (text, length) = self.string_parts(call.args[2].0);
                let args = [
                    call.value(self, 0),
                    call.value(self, 1),
                    text,
                    length,
                    self.f64(0.),
                ];
                self.call("ui_rows_add", &args);
            }
            "__engine_rows_number" => {
                let args = [
                    call.value(self, 0),
                    call.value(self, 1),
                    self.null(PCHAR),
                    self.size(0),
                    call.value(self, 2),
                ];
                self.call("ui_rows_add", &args);
            }
            "__engine_rows_next" => {
                let t = self.call("ui_rows_next", &[]);
                let t = self.spill(t);
                let items = ["done", "remove", "row", "source", "target", "refresh"]
                    .map(|name| Init::V(field(self, t, name)));
                call.result(self, &items);
            }
            "__engine_rows_attach" => {
                self.call("ui_rows_attach", &[call.value(self, 0)]);
            }
            name => unreachable!("engine table function {name}"),
        }
    }

    /// UI events, requests and layout results.
    fn ui_function(&mut self, call: &Call<'_>) {
        match call.name {
            "__engine_ui_default" => {
                let v = self.call("ui_default", &[]);
                self.ret(Some(v));
            }
            "__engine_ui_edit" => {
                let s = self.call("ui_edit_value", &[]);
                let length = self.call("strlen", &[s]);
                let v = self.join_text(s, length, "UI edit");
                self.ret(Some(v));
            }
            "__engine_ui_number" => {
                let (text, length) = self.string_parts(call.args[0].0);
                let v = self.call("ui_number", &[text, length]);
                self.ret(Some(v));
            }
            "__engine_ui_match" => {
                let (text, length) = self.string_parts(call.args[0].0);
                let (part, size) = self.string_parts(call.args[1].0);
                let v = self.call("ui_match", &[text, length, part, size]);
                self.ret(Some(v));
            }
            "__engine_ui_offset" => {
                let v = self.call("ui_offset", &[call.value(self, 0)]);
                self.ret(Some(v));
            }
            "__engine_ui_blur" => {
                self.call("ui_blur", &[]);
            }
            "__engine_ui_index" => {
                let id = call.value(self, 0);
                let index = self.convert(id, U32);
                self.ret(Some(index));
            }
            "__engine_ui_inspect" => {
                self.call(
                    "ui_inspect_input",
                    &[
                        call.value(self, 0),
                        call.value(self, 1),
                        call.value(self, 2),
                    ],
                );
            }
            "__engine_ui_aim" => {
                self.call(
                    "ui_aim",
                    &[
                        call.value(self, 0),
                        call.value(self, 1),
                        call.value(self, 2),
                    ],
                );
            }
            "__engine_ui_aimed" => {
                let v = self.call("ui_aimed", &[call.value(self, 0)]);
                self.ret(Some(v));
            }
            "__engine_ui_command" => {
                let v = self.call("ui_command", &[]);
                self.ret(Some(v));
            }
            "__engine_ui_prevent" => {
                self.call("ui_prevent", &[]);
            }
            "__engine_ui_step" => {
                let a = self.call("ui_current", &[]);
                let a = self.spill(a);
                let step = self.call("ui_route_step", &[call.value(self, 1)]);
                let step = self.spill(step);
                let text = field(self, a, "text");
                let some = self.truth(text);
                let empty = self.cstr("");
                let data = self.select(some, text, empty);
                let length = self.ternary(some, |g| g.call("strlen", &[text]), |g| g.size(0));
                let joined = self.join_text(data, length, "UI input");
                let items = vec![
                    Init::V(field(self, a, "target")),
                    Init::V(field(self, step, "current")),
                    Init::V(field(self, step, "stage")),
                    Init::V(field(self, a, "kind")),
                    Init::G(vec![
                        Init::V(field(self, step, "x")),
                        Init::V(field(self, step, "y")),
                    ]),
                    Init::V(field(self, a, "device")),
                    Init::V(field(self, a, "code")),
                    Init::G(vec![
                        Init::V(field(self, a, "dx")),
                        Init::V(field(self, a, "dy")),
                    ]),
                    Init::V(joined),
                ];
                call.result(self, &items);
            }
            "__engine_ui_action" => {
                let a = self.call("ui_current", &[]);
                let a = self.spill(a);
                let target = field(self, a, "target");
                let drop = field(self, a, "drop");
                let dropped = self.ne(drop, self.u64(0));
                let source = self.sub(drop, self.u64(1));
                let source = self.select(dropped, source, target);
                let items = vec![
                    Init::V(target),
                    Init::V(field(self, a, "click")),
                    Init::V(field(self, a, "activate")),
                    Init::G(vec![
                        Init::V(field(self, a, "x")),
                        Init::V(field(self, a, "y")),
                    ]),
                    Init::V(field(self, a, "button")),
                    Init::V(field(self, a, "value")),
                    Init::V(field(self, a, "steps")),
                    Init::V(field(self, a, "request")),
                    Init::V(field(self, a, "hover")),
                    Init::V(dropped),
                    Init::V(source),
                ];
                call.result(self, &items);
            }
            "__engine_ui_full" => {
                let v = self.call("ui_full", &[]);
                self.ret(Some(v));
            }
            "__engine_ui_delta_parent" => {
                let v = self.call("ui_delta_parent", &[call.value(self, 0)]);
                self.ret(Some(v));
            }
            "__engine_ui_delta" | "__engine_ui_next_result" => {
                let queue = if call.name == "__engine_ui_delta" {
                    "ui_delta"
                } else {
                    "ui_next_result"
                };
                let item = self.call(queue, &[]);
                let empty = self.eq(item, self.u64(0));
                let entity = self.sub(item, self.u64(1));
                let entity = self.select(empty, self.u64(0), entity);
                call.result(self, &[Init::V(empty), Init::V(entity)]);
            }
            "__engine_ui_widget_request" => {
                let r = self.call("ui_widget_current", &[]);
                let r = self.spill(r);
                let items =
                    ["kind", "target", "source", "index"].map(|name| Init::V(field(self, r, name)));
                call.result(self, &items);
            }
            "__engine_ui_layout" => {
                let v = self.call("ui_result", &[call.value(self, 0)]);
                let v = self.spill(v);
                let items = [
                    "x", "y", "w", "h", "cx", "cy", "cw", "ch", "baseline", "ew", "eh",
                ]
                .map(|name| Init::V(field(self, v, name)));
                call.result(self, &items);
            }
            "__engine_ui_clip" => {
                let v = self.call("ui_result", &[call.value(self, 0)]);
                let v = self.spill(v);
                let clip = field(self, v, "clip");
                call.result(self, &[Init::V(clip)]);
            }
            "__engine_ui_node" => {
                let slot = self.call("ui_add", &[call.value(self, 0), call.value(self, 1)]);
                let node = self.deref(slot);
                for (i, key) in ["dim", "space", "flex", "item", "pos", "appearance"]
                    .into_iter()
                    .enumerate()
                {
                    let (place, ty) = call.args[i + 2];
                    let target = self.member(node, key);
                    match self.ui_init(ty, place) {
                        Init::G(items) => self.fill(target, &items),
                        Init::V(v) => self.assign(target, v),
                    }
                }
            }
            "__engine_ui_theme_default" | "__engine_ui_theme" => {
                let default = call.name == "__engine_ui_theme_default";
                let (place, ty) = call.args[usize::from(!default)];
                let id = if default {
                    self.u64(0)
                } else {
                    call.value(self, 0)
                };
                self.theme_call(ty, place, id, default);
            }
            _ => self.ui_part(call),
        }
    }

    /// Copy one UI component into the retained element.
    fn ui_part(&mut self, call: &Call<'_>) {
        let module = self.module;
        let engine = call.engine;

        if call.name == "__engine_ui_icon" && module.ui_icons.is_none() {
            return;
        }
        let id = call.value(self, 0);
        let s = self.call("ui_get", &[id]);
        let present = self.truth(s);
        let source = self.source;
        let sites = &engine.ui_sites;
        self.if_(present, |g| {
            let set = |g: &Self, name: &str, v: V| g.assign(g.arrow(s, name), v);
            let paint = |g: &mut Self, i: usize| call.component(g, 1, i, "ui_paint", 4);
            let string = |g: &mut Self, slot: u64, i: usize| {
                let (data, length) = g.string_parts(call.member(g, 1, i).0);
                g.call("ui_string", &[id, g.u32(slot), data, length])
            };
            let init = |g: &mut Self, target: L| {
                let (place, ty) = call.args[1];
                match g.ui_init(ty, place) {
                    Init::G(items) => g.fill(target, &items),
                    Init::V(v) => g.assign(target, v),
                }
            };
            let next = |g: &mut Self, i: u64| {
                let v = call.scalar(g, 1, 0);
                let v = g.convert(v, U64);
                let v = g.add(v, g.u64(1));
                let neighbors = g.arrow(s, "neighbors");
                g.assign(g.elem(neighbors, g.u64(i)), v);
            };
            match call.name {
                "__engine_ui_focus_left" => next(g, 0),
                "__engine_ui_focus_right" => next(g, 1),
                "__engine_ui_focus_up" => next(g, 2),
                "__engine_ui_focus_down" => next(g, 3),
                "__engine_ui_site" => {
                    let mut paths: Vec<Value> = vec![g.null(PCHAR).v];
                    for &span in sites {
                        paths.push(g.location(span).v);
                    }
                    let count = paths.len() as u64;
                    let init = g.const_array(PCHAR, &mut paths);
                    let table = if g.has_global("ui_site_paths") {
                        g.g("ui_site_paths")
                    } else {
                        let ty = g.array(PCHAR, count);
                        let table = g.global("ui_site_paths", ty, Some(init));
                        g.constant(table);
                        table
                    };
                    let index = call.scalar(g, 1, 0);
                    let index = g.convert(index, U64);
                    let known = g.lt(index, g.u64(count - 1));
                    g.if_(known, |g| {
                        let at = g.add(index, g.u64(1));
                        let path = g.load(g.elem(table, at));
                        set(g, "site", path);
                    });
                    let _ = source;
                }
                "__engine_ui_scroll" => {
                    let items = vec![
                        Init::V(g.bool(true)),
                        Init::G(vec![
                            Init::V(call.scalar(g, 1, 0)),
                            Init::V(call.scalar(g, 1, 1)),
                        ]),
                        Init::G(vec![
                            Init::V(call.scalar(g, 1, 2)),
                            Init::V(call.scalar(g, 1, 3)),
                        ]),
                    ];
                    let ty = g.named("ui_scroll");
                    let v = g.literal(ty, &items);
                    set(g, "scroll", v);
                }
                "__engine_ui_control" => {
                    let mut items: Vec<Init> =
                        (0..8).map(|i| Init::V(call.scalar(g, 1, i))).collect();
                    items.push(Init::V(string(g, 3, 8)));
                    items.extend((9..12).map(|i| Init::V(call.scalar(g, 1, i))));
                    items.push(Init::V(paint(g, 12)));
                    let ty = g.named("ui_control");
                    let v = g.literal(ty, &items);
                    set(g, "control", v);
                }
                "__engine_ui_checked"
                | "__engine_ui_invalid"
                | "__engine_ui_hover"
                | "__engine_ui_focusvisible"
                | "__engine_ui_pressed"
                | "__engine_ui_disabled" => {
                    let slot = match call.name {
                        "__engine_ui_hover" => 0,
                        "__engine_ui_focusvisible" => 1,
                        "__engine_ui_pressed" => 2,
                        "__engine_ui_disabled" => 3,
                        "__engine_ui_checked" => 4,
                        _ => 5,
                    };
                    let ty = g.named("ui_state");
                    let state = g.temp(ty);
                    g.clear(state);
                    init(g, state);
                    let states = g.arrow(s, "states");
                    let target = g.elem(states, g.u64(slot));
                    g.copy(target, state);
                }
                "__engine_ui_root" => set(g, "root", g.bool(true)),
                "__engine_ui_look" => {
                    let ty = g.named("ui_look");
                    let look = g.temp(ty);
                    g.clear(look);
                    init(g, look);
                    g.copy(g.arrow(s, "look"), look);
                }
                "__engine_ui_widget" => {
                    let mut items = vec![Init::V(call.scalar(g, 1, 0)), Init::V(string(g, 8, 1))];
                    items.extend((2..11).map(|i| Init::V(call.scalar(g, 1, i))));
                    let ty = g.named("ui_widget");
                    let v = g.literal(ty, &items);
                    set(g, "widget", v);
                }
                "__engine_ui_selection" | "__engine_ui_row_source" => {
                    let v = call.scalar(g, 1, 0);
                    let v = g.convert(v, U64);
                    let v = g.add(v, g.u64(1));
                    let target = if call.name == "__engine_ui_selection" {
                        "selected"
                    } else {
                        "source"
                    };
                    set(g, target, v);
                }
                "__engine_ui_explicit" => {
                    let v = call.scalar(g, 1, 0);
                    set(g, "explicit_geometry", v);
                }
                "__engine_ui_field" => {
                    set(g, "field", g.bool(true));
                    for (slot, i) in [(5, 0), (6, 1), (7, 2)] {
                        string(g, slot, i);
                    }
                }
                "__engine_ui_background" => {
                    let v = paint(g, 0);
                    set(g, "bg", v);
                    set(g, "has_background", g.bool(true));
                }
                "__engine_ui_foreground" => {
                    let inherit = call.scalar(g, 1, 1);
                    let has = g.not(inherit);
                    set(g, "has_color", has);
                    let v = paint(g, 0);
                    set(g, "fg", v);
                }
                "__engine_ui_border" | "__engine_ui_shadow" => {
                    let (key, flag, ty) = if call.name == "__engine_ui_border" {
                        ("border", "has_border", "ui_border")
                    } else {
                        ("shadow", "has_shadow", "ui_shadow")
                    };
                    let ty = g.named(ty);
                    let value = g.temp(ty);
                    g.clear(value);
                    init(g, value);
                    g.copy(g.arrow(s, key), value);
                    set(g, flag, g.bool(true));
                }
                "__engine_ui_radius" => {
                    let v = call.component(g, 1, 0, "ui_edges", 4);
                    set(g, "radius", v);
                    set(g, "has_radius", g.bool(true));
                }
                "__engine_ui_font" => {
                    let items = vec![
                        Init::V(call.scalar(g, 1, 0)),
                        Init::V(call.scalar(g, 1, 1)),
                        Init::V(call.scalar(g, 1, 2)),
                        Init::V(string(g, 1, 3)),
                        Init::V(string(g, 2, 4)),
                        Init::V(call.scalar(g, 1, 5)),
                    ];
                    let ty = g.named("ui_font");
                    let v = g.literal(ty, &items);
                    set(g, "font", v);
                }
                "__engine_ui_text" => {
                    set(g, "text", g.bool(true));
                    string(g, 0, 0);
                    let (lines, ellipsis, align) = (
                        call.scalar(g, 1, 1),
                        call.scalar(g, 1, 2),
                        call.scalar(g, 1, 3),
                    );
                    set(g, "lines", lines);
                    set(g, "ellipsis", ellipsis);
                    set(g, "align", align);
                }
                "__engine_ui_image" => {
                    let directory = std::path::Path::new(source.name())
                        .parent()
                        .and_then(|p| p.to_str())
                        .unwrap_or("");
                    set(g, "image", g.bool(true));
                    let directory = g.cstr(directory);
                    let (data, length) = g.string_parts(call.member(g, 1, 0).0);
                    g.call("ui_source", &[id, directory, data, length]);
                    let fit = call.scalar(g, 1, 1);
                    set(g, "fit", fit);
                    let tint = paint(g, 2);
                    set(g, "tint", tint);
                }
                "__engine_ui_icon" => {
                    set(g, "has_icon", g.bool(true));
                    let icon = call.scalar(g, 1, 0);
                    set(g, "icon", icon);
                }
                _ => unreachable!("engine UI function {}", call.name),
            }
        });
    }

    /// Publish one render component of an entity.
    fn scene_function(&mut self, call: &Call<'_>) {
        let module = self.module;
        match call.name {
            "__engine_local" => {
                let id = call.value(self, 0);
                let p = call.pose(self, 1);
                self.call("eng_local", &[id, p]);
            }
            "__engine_tint" => {
                let id = call.value(self, 0);
                let color = call.record(self, 1, "eng_color", 3);
                self.call("eng_restyle_color", &[id, color]);
            }
            "__engine_glow" => {
                if module.engine_effects & Engine::BLOOM == 0 {
                    return;
                }
                let id = call.value(self, 0);
                let color = call.component(self, 1, 0, "eng_color", 3);
                let intensity = call.scalar(self, 1, 1);
                let ty = self.named("eng_bloom");
                let bloom = self.literal(ty, &[Init::V(color), Init::V(intensity)]);
                self.call("eng_restyle_bloom", &[id, bloom]);
            }
            "__engine_surface" => {
                let surfaces = &call.engine.surfaces;
                let index = surfaces.iter().position(|s| s.paint == call.id).unwrap();
                let id = call.value(self, 0);
                let index = self.u32(index as u64);
                let value = V {
                    v: call.args[1].0.p,
                    t: PVOID,
                };
                self.call("eng_paint", &[id, index, value]);
            }
            "__engine_parent" => {
                let (a, b) = (call.value(self, 0), call.value(self, 1));
                self.call("eng_parent", &[a, b]);
            }
            "__engine_show" => {
                let args = [call.value(self, 0), call.value(self, 1)];
                self.call("eng_show", &args);
            }
            "__engine_canvas" => {
                let args = [
                    call.value(self, 0),
                    call.scalar(self, 1, 0),
                    call.scalar(self, 1, 1),
                    call.scalar(self, 1, 3),
                    call.component(self, 1, 4, "eng_color", 3),
                    call.scalar(self, 1, 5),
                ];
                self.call("eng_canvas", &args);
            }
            "__engine_display" => {
                let args = [
                    call.value(self, 0),
                    call.world_pose(self, 1),
                    call.value(self, 2),
                    call.scalar(self, 3, 0),
                    call.scalar(self, 3, 1),
                    call.value(self, 4),
                ];
                self.call("eng_display", &args);
            }
            "__engine_window" => {
                let (data, length) = self.string_parts(call.member(self, 1, 0).0);
                let width = call.scalar(self, 1, 1);
                let height = call.scalar(self, 1, 2);
                let clear = call.component(self, 1, 3, "eng_color", 3);
                let id = call.value(self, 0);
                let relative = call.scalar(self, 1, 5);
                let fullscreen = call.scalar(self, 1, 6);
                self.call(
                    "eng_set_window",
                    &[id, data, length, width, height, clear, relative, fullscreen],
                );
            }
            "__engine_water" | "__engine_trail" | "__engine_particles" => {
                let (flag, function, colors, fields) = if call.name == "__engine_water" {
                    (Engine::WATER, "eng_add_water", 3, 7)
                } else if call.name == "__engine_particles" {
                    (Engine::PARTICLES, "eng_add_particles", 1, 10)
                } else {
                    (Engine::TRAIL, "eng_add_trail", 1, 6)
                };
                if module.engine_effects & flag == 0 {
                    return;
                }
                let id = call.value(self, 0);
                let pose = call.world_pose(self, 1);
                let layers = call.value(self, 3);
                let mut arguments = vec![id, pose, layers];
                for i in 0..fields {
                    let v = if i < colors {
                        call.component(self, 2, i, "eng_color", 3)
                    } else {
                        call.scalar(self, 2, i)
                    };
                    arguments.push(v);
                }
                self.call(function, &arguments);
            }
            "__engine_volume" => {
                if module.engine_effects & Engine::PARTICLES == 0 {
                    return;
                }
                let mut arguments = vec![
                    call.value(self, 0),
                    call.world_pose(self, 1),
                    call.value(self, 3),
                    call.scalar(self, 2, 0),
                ];
                arguments.push(call.component(self, 2, 1, "eng_vec", 3));
                arguments.extend((2..5).map(|i| call.scalar(self, 2, i)));
                arguments.push(call.component(self, 2, 5, "eng_color", 3));
                arguments.extend((6..9).map(|i| call.scalar(self, 2, i)));
                self.call("eng_add_volume", &arguments);
            }
            "__engine_shelter" => {
                if module.engine_effects & Engine::PARTICLES == 0 {
                    return;
                }
                let arguments = [
                    call.value(self, 0),
                    call.world_pose(self, 1),
                    call.value(self, 2),
                ];
                self.call("eng_add_shelter", &arguments);
            }
            "__engine_contact" => {
                if module.engine_effects & Engine::CONTACTS == 0 {
                    return;
                }
                let arguments = [
                    call.value(self, 0),
                    call.value(self, 2),
                    call.scalar(self, 1, 0),
                    call.scalar(self, 1, 1),
                ];
                self.call("eng_add_contact", &arguments);
            }
            "__engine_fog" => {
                if module.engine_effects & Engine::FOG == 0 {
                    return;
                }
                let arguments = [
                    call.value(self, 0),
                    call.world_pose(self, 1),
                    call.value(self, 3),
                    call.component(self, 2, 0, "eng_color", 3),
                    call.scalar(self, 2, 1),
                    call.scalar(self, 2, 2),
                ];
                self.call("eng_add_fog", &arguments);
            }
            "__engine_avatar" => {
                if module.avatar_models.is_empty() {
                    return;
                }
                let args = [
                    call.value(self, 0),
                    call.world_pose(self, 1),
                    call.value(self, 3),
                    call.scalar(self, 2, 0),
                    call.value(self, 4),
                ];
                self.call("eng_add_avatar", &args);
            }
            "__engine_dynamic" | "__engine_instance" => {
                if !module.engine_dynamic {
                    return;
                }
                // An instance names its shape after its own handle.
                let instance = call.name == "__engine_instance";
                let at = usize::from(instance);
                let ty = self.named("eng_bloom");
                let bloom = if module.engine_effects & Engine::BLOOM != 0 {
                    let color = call.component(self, at + 4, 0, "eng_color", 3);
                    let intensity = call.scalar(self, at + 4, 1);
                    self.literal(ty, &[Init::V(color), Init::V(intensity)])
                } else {
                    self.literal(ty, &[])
                };
                let mut args = vec![
                    call.value(self, 0),
                    call.world_pose(self, at + 1),
                    call.record(self, at + 2, "eng_color", 3),
                    call.value(self, at + 3),
                    bloom,
                    call.value(self, at + 5),
                ];
                if instance {
                    args.push(call.value(self, 1));
                    self.call("eng_add_instance", &args);
                } else {
                    let data = self.addr(call.args[6].0);
                    args.push(self.cast(data, PVOID));
                    self.call("eng_add_dynamic", &args);
                }
            }
            "__engine_mesh_pose" => {
                if module.engine_dynamic {
                    let pose = self.addr(call.args[1].0);
                    let args = [call.value(self, 0), self.cast(pose, PVOID)];
                    self.call("eng_pose_mesh", &args);
                }
            }
            "__engine_outline" => {
                if module.engine_dynamic {
                    let args = [
                        call.value(self, 0),
                        call.component(self, 1, 0, "eng_color", 3),
                        call.scalar(self, 1, 1),
                        call.scalar(self, 1, 2),
                    ];
                    self.call("eng_outline_mesh", &args);
                }
            }
            "__engine_animate" => {
                if module.avatar_models.is_empty() {
                    return;
                }
                let mut args = vec![call.value(self, 0)];
                for field in 0..5 {
                    args.push(call.scalar(self, 1, field));
                }
                self.call("eng_animate", &args);
            }
            "__engine_mesh" | "__engine_text" => {
                let text = call.name == "__engine_text";
                if text && module.text_glyphs.is_empty() {
                    return;
                }
                let glow = if text { 4 } else { 5 };
                let ty = self.named("eng_bloom");
                let bloom = if module.engine_effects & Engine::BLOOM != 0 {
                    let color = call.component(self, glow, 0, "eng_color", 3);
                    let intensity = call.scalar(self, glow, 1);
                    self.literal(ty, &[Init::V(color), Init::V(intensity)])
                } else {
                    self.literal(ty, &[])
                };
                let id = call.value(self, 0);
                let pose = call.world_pose(self, 1);
                let pose = V {
                    v: pose.v,
                    t: PVOID,
                };
                if text {
                    let (data, length) = self.string_parts(call.member(self, 2, 0).0);
                    let arguments = [
                        id,
                        pose,
                        data,
                        length,
                        call.scalar(self, 2, 1),
                        call.scalar(self, 2, 2),
                        call.component(self, 2, 3, "eng_color", 3),
                        call.scalar(self, 2, 4),
                        call.scalar(self, 2, 5),
                        call.value(self, 3),
                        bloom,
                        call.value(self, 5),
                    ];
                    self.call("eng_add_text", &arguments);
                    return;
                }
                let color = call.record(self, 2, "eng_color", 3);
                let arguments = [
                    id,
                    pose,
                    color,
                    call.value(self, 3),
                    call.value(self, 4),
                    bloom,
                    call.value(self, 6),
                ];
                self.call("eng_add_mesh", &arguments);
            }
            "__engine_light" => {
                let id = call.value(self, 0);
                let pose = call.world_pose(self, 1);
                let color = call.component(self, 2, 0, "eng_color", 3);
                let arguments = [
                    id,
                    pose,
                    color,
                    call.scalar(self, 2, 1),
                    call.scalar(self, 2, 2),
                    call.value(self, 3),
                    call.scalar(self, 2, 3),
                    call.scalar(self, 2, 4),
                    call.scalar(self, 2, 5),
                    call.component(self, 2, 6, "eng_color", 3),
                    call.component(self, 2, 7, "eng_color", 3),
                ];
                self.call("eng_add_light", &arguments);
            }
            "__engine_point" | "__engine_spot" => {
                if module.engine_effects & Engine::LOCAL_LIGHTS == 0 {
                    return;
                }
                let spot = call.name == "__engine_spot";
                let id = call.value(self, 0);
                let pose = call.world_pose(self, 1);
                let color = call.component(self, 2, 0, "eng_color", 3);
                let (angle, shadows, volume) = if spot {
                    (
                        call.scalar(self, 2, 4),
                        call.scalar(self, 2, 5),
                        call.scalar(self, 2, 6),
                    )
                } else {
                    (self.f32(0.), self.bool(false), self.f32(0.))
                };
                let arguments = [
                    id,
                    pose,
                    color,
                    call.scalar(self, 2, 1),
                    call.scalar(self, 2, 2),
                    call.scalar(self, 2, 3),
                    call.value(self, 3),
                    angle,
                    shadows,
                    self.bool(spot),
                    volume,
                ];
                self.call("eng_add_local_light", &arguments);
            }
            "__engine_view" => {
                let (window, camera) = (call.value(self, 0), call.value(self, 1));
                let pose = call.world_pose(self, 2);
                let lens = call.record(self, 3, "eng_lens", 3);
                let viewport = call.record(self, 4, "eng_viewport", 6);
                self.call("eng_add_view", &[window, camera, pose, lens, viewport]);
            }
            name => unreachable!("engine scene function {name}"),
        }
    }

    /// Window state, input and rotation helpers.
    fn window_function(&mut self, call: &Call<'_>) {
        match call.name {
            "__engine_keep_alive" => {
                let keep = self.g("eng_keep_alive");
                self.assign(keep, self.bool(true));
            }
            "__engine_close_requested" => {
                let v = self.call("eng_close_requested", &[call.value(self, 0)]);
                self.ret(Some(v));
            }
            "pose_parent" | "__engine_shape_of" => {
                let id = call.value(self, 0);
                let relation = if call.name == "pose_parent" {
                    call.engine.parent
                } else {
                    call.engine.shape_of
                };
                let result = if let Some(parent) =
                    relation.filter(|p| self.module.relations.contains_key(&p.index()))
                {
                    let graph = self.graph(parent.index());
                    let row = self.first_pair(parent.index(), id);
                    self.ternary(self.truth(row), |g| g.pair_endpoint(graph, row, 1), |_| id)
                } else {
                    id
                };
                self.ret(Some(result));
            }
            "window_input" => {
                let input = self.call("eng_get_input", &[call.value(self, 0)]);
                let input = self.spill(input);
                let items =
                    ["focused", "x", "y", "dx", "dy"].map(|name| Init::V(field(self, input, name)));
                call.result(self, &items);
            }
            "scene_wheel" => {
                let input = self.call("eng_get_input", &[call.value(self, 0)]);
                let input = self.spill(input);
                let wheel = field(self, input, "wheel");
                self.ret(Some(wheel));
            }
            "window_size" => {
                let size = self.call("eng_get_size", &[call.value(self, 0)]);
                let size = self.spill(size);
                let items = ["width", "height", "pixel_width", "pixel_height"]
                    .map(|name| Init::V(field(self, size, name)));
                call.result(self, &items);
            }
            "rotation_euler" => {
                let (pitch, yaw, roll) = (
                    call.value(self, 0),
                    call.value(self, 1),
                    call.value(self, 2),
                );
                let rotation = self.rotation_euler(pitch, yaw, roll);
                call.result(self, &rotation.map(Init::V));
            }
            "look_at" => {
                let vector = |g: &mut Self, arg: usize| -> [V; 3] {
                    std::array::from_fn(|i| {
                        let v = call.scalar(g, arg, i);
                        g.convert(v, F32)
                    })
                };
                let (eye, target, up) = (vector(self, 0), vector(self, 1), vector(self, 2));
                let rotation = self.look_at(eye, target, up);
                let items = ["x", "y", "z", "w"].map(|name| Init::V(field(self, rotation, name)));
                call.result(self, &items);
            }
            key => {
                let event = if key.ends_with("_down") {
                    1
                } else if key.ends_with("_pressed") {
                    2
                } else {
                    4
                };
                let event = self.u8(event);
                if key.starts_with("__engine_primary_") {
                    let windows = self.get("eng_window_count");
                    let open = self.ne(windows, self.size(0));
                    let code = call.value(self, 0);
                    let v = self.and(open, |g| {
                        let first = g.get("eng_windows");
                        g.call("eng_button", &[first, code, event, g.bool(false)])
                    });
                    self.ret(Some(v));
                } else {
                    let window = self.call("eng_find_window", &[call.value(self, 0)]);
                    let some = self.truth(window);
                    let scene = key.starts_with("scene_");
                    let mut code = call.value(self, 1);
                    if scene {
                        let flag = self.int(code.t, 0x4000);
                        code = self.arith(Arith::Or, code, flag);
                    }
                    let mouse = self.bool(scene || key.starts_with("mouse_"));
                    let v = self.and(some, |g| {
                        g.call("eng_button", &[window, code, event, mouse])
                    });
                    self.ret(Some(v));
                }
            }
        }
    }
}
