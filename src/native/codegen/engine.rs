use super::c::{C, c_type};
use crate::ir::{Engine, Type};
use crate::native::low::{Function, Storage};
use crate::syntax::ast::DeclId;
use std::fmt::Write as _;

pub(super) struct EngineUnit {
    /// Configuration and declarations shared with the program.
    pub interface: String,
    /// The engine source inside the program text.
    pub body: std::ops::Range<usize>,
}

impl C<'_, '_> {
    /// Emit the program side of the engine boundary and return the engine's
    /// own source. The engine depends only on its configuration.
    pub(super) fn engine_runtime(&mut self) -> Option<EngineUnit> {
        let engine = self.module.engine?;
        let uses_math = engine.functions.iter().any(|(id, name)| {
            matches!(*name, "rotation_euler" | "look_at")
                && self.module.functions[id.index()].is_some()
        });
        if !self.module.engine_graphics {
            if uses_math {
                self.services.math = true;
                self.out.push_str(include_str!("../runtime/engine_math.c"));
            }
            return None;
        }
        self.services.math = true;
        self.services.failure = true;
        let mutable = self
            .module
            .commands
            .commands
            .iter()
            .any(|cmd| self.engine_command_mask(cmd) & 32 != 0);
        let tree = (!mutable)
            .then(|| {
                super::engine_tree::initial_tree(self.module, &mut self.mesh_runs, &mut self.images)
            })
            .flatten();
        let compact = tree.as_ref().is_some_and(|(_, compact)| *compact);
        let anchors = self
            .module
            .engine_cells
            .sets
            .iter()
            .any(|set| !set.anchors.is_empty());
        // A tree has no amortization opportunity for a small population
        // whose entire mesh storage can be rewritten every publication.
        let indexed = anchors
            || !self.module.engine_cells.trees.is_empty()
            || self.module.world.entities.len() >= 512
            || self
                .module
                .world
                .tables
                .iter()
                .enumerate()
                .any(|(i, table)| {
                    table.entities.len() >= 128
                        && engine
                            .meshes
                            .iter()
                            .flatten()
                            .any(|&mesh| table.contains(mesh))
                        && self
                            .module
                            .pose_tables
                            .as_ref()
                            .is_some_and(|(_, written)| !written[i])
                });
        let ui = engine.host_work[Engine::UI].is_some();
        let mut interface = format!(
            "#define ENG_COMPACT {}\n#define ENG_ANCHORS {}\n#define ENG_SCENE_INDEX {}\n#define ENG_INPUT {}\n#define ENG_HIERARCHY {}\n#define ENG_EFFECTS {}\n{}{}",
            u8::from(compact),
            u8::from(anchors),
            u8::from(indexed),
            self.module.engine_input | if ui { 8 } else { 0 },
            u8::from(engine.hierarchy()),
            self.module.engine_effects,
            include_str!("../runtime/engine_math.c"),
            include_str!("../runtime/engine_api.c"),
        );
        if ui {
            self.ui_interface(engine, &mut interface);
        }
        self.out.push_str(&interface);
        let start = self.out.len();
        self.out
            .push_str("#include <SDL3/SDL.h>\n#include <float.h>\n");
        let effects = self.module.engine_effects;
        let persistent = compact
            && effects & (Engine::SHADOWS | Engine::BLOOM) == (Engine::SHADOWS | Engine::BLOOM);
        for section in include_str!("../runtime/engine_shaders.inc")
            .split("/* shader ")
            .skip(1)
        {
            let (flags, code) = section.split_once(" */\n").unwrap();
            let (required, stride) = flags.split_once(' ').unwrap();
            let required: u8 = required.parse().unwrap();
            let (stride, scope) = stride.split_once(' ').unwrap_or((stride, ""));
            if (scope == "cache" && !persistent) || (scope == "patch" && !engine.hierarchy()) {
                continue;
            }
            let stride: u8 = stride.parse().unwrap();
            if effects & required == required
                && (stride == 2 || u8::from(effects & Engine::BLOOM != 0) == stride)
            {
                self.out.push_str(code);
            }
        }
        let (before, after) = include_str!("../runtime/engine.c")
            .split_once("/* Engine lighting and bloom implementation. */")
            .unwrap();
        self.out.push_str(before);
        if effects != 0 {
            let (lighting, bloom) = include_str!("../runtime/engine_effects.c")
                .split_once("/* Surface rendering. */")
                .unwrap();
            let (before, after) = lighting.split_once("/* Persistent geometry. */").unwrap();
            self.out.push_str(before);
            if persistent {
                self.out.push_str(include_str!("../runtime/engine_cache.c"));
            }
            self.out.push_str(after);
            if effects & (Engine::WATER | Engine::TRAIL | Engine::PARTICLES) != 0 {
                self.out
                    .push_str(include_str!("../runtime/engine_surfaces.c"));
            }
            self.out.push_str(bloom);
        }
        let (scene, present) = after.split_once("/* UI overlay */").unwrap();
        self.out.push_str(scene);
        if ui {
            self.out.push_str(include_str!("../runtime/ui.c"));
            let [enter, leave] = engine.ui_hover_events.map(|event| {
                u8::from(event.is_some_and(|id| self.module.host.events.contains_key(&id.index())))
            });
            writeln!(
                self.out,
                "#define UI_HOVER_ENTER {enter}\n#define UI_HOVER_LEAVE {leave}"
            )
            .unwrap();
            self.out.push_str(include_str!("../runtime/ui_input.c"));
            self.out.push_str(include_str!("../runtime/ui_widgets.c"));
            self.out.push_str(include_str!("../runtime/ui_editor.c"));
            self.out.push_str(include_str!("../runtime/ui_rows.c"));
            self.out.push_str(include_str!("../runtime/ui_access.c"));
            self.out.push_str(include_str!("../runtime/ui_shaders.inc"));
            self.ui_icons();
            self.out.push_str(include_str!("../runtime/ui_gpu.c"));
        }
        self.out.push_str(present);
        let end = self.out.len();
        let (vertex_bytes, index_bytes) =
            super::engine_meshes::emit(&mut self.out, &mut self.images, self.module.engine_meshes);
        super::engine_cells::emit(&mut self.out, &mut self.images, self.module, indexed);
        let cells = &self.module.engine_cells.sets;
        let leaves: usize = self
            .module
            .engine_cells
            .templates
            .iter()
            .map(Vec::len)
            .sum();
        if let Some((code, _)) = &tree {
            self.out.push_str(code);
        }
        self.line(format_args!("ENG_API const eng_program eng_scene = {{"));
        self.indent += 1;
        self.line(format_args!(
            ".vertices = eng_vertices, .indices = eng_indices, .meshes = eng_mesh_ranges,"
        ));
        self.line(format_args!(
            ".vertex_bytes = {vertex_bytes}, .index_bytes = {index_bytes},"
        ));
        let routes: usize = cells.iter().map(|c| c.anchors.len()).sum();
        if routes != 0 {
            self.line(format_args!(
                ".anchor_slots = eng_anchors, .routes = eng_routes, .route_count = {routes},"
            ));
        }
        if !cells.is_empty() {
            if self.module.engine_effects & Engine::LOCAL_LIGHTS != 0 {
                self.line(format_args!(".light_leaves = eng_light_leaves,"));
            }
            self.line(format_args!(
                ".leaves = eng_leaves, .groups = eng_groups, .sets = eng_sets,"
            ));
            self.line(format_args!(
                ".leaf_count = {leaves}, .set_count = {},",
                cells.len()
            ));
        }
        if tree.is_some() {
            if compact {
                self.line(format_args!(".locals = eng_fixed_locals,"));
            }
            self.fixed_parent = engine.parent.map(DeclId::index);
            self.line(format_args!(
                ".boxes = eng_box_edits, .box_count = ENG_BOX_COUNT, .nodes = eng_fixed_nodes, .motion = eng_fixed_motion, .node_count = {},",
                self.module.world.entities.len()
            ));
        }
        self.line(format_args!(".stop = &recs_stop"));
        self.indent -= 1;
        self.line(format_args!("}};"));
        Some(EngineUnit {
            interface,
            body: start..end,
        })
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

    // Structural effects are conditional. Emit the mask at publication so a
    // system with an untaken spawn/reparent branch leaves the cache intact.
    pub(super) fn engine_command_mask(&self, command: &crate::native::commands::Command) -> u16 {
        use crate::native::commands::{Action, Payload, SpawnPair};
        let Some(engine) = self.module.engine.filter(|_| self.module.engine_graphics) else {
            return 0;
        };
        let mask = |id: &DeclId| engine.resources.get(id).copied().unwrap_or(0);
        let flags = match &command.action {
            Action::Spawn { table, pairs, .. } => {
                let components = self.module.world.tables[*table].signature.iter().map(mask);
                let relations = pairs.iter().map(|pair| match pair {
                    SpawnPair::Prepared(id, ..) | SpawnPair::Override(id, ..) => mask(id),
                });
                components.chain(relations).fold(0, |a, b| a | b)
            }
            Action::Mutate { component, .. } => mask(component),
            Action::Pair { relation, .. } => mask(relation),
            Action::Replace { .. } => command.fields.iter().fold(0, |bits, field| {
                if let Payload::Component(id) = field.key {
                    bits | mask(&DeclId::from_index(id))
                } else {
                    bits
                }
            }),
            Action::Despawn { .. } => {
                if engine.hierarchy() {
                    Engine::TREE | 1
                } else {
                    15 | Engine::SURFACES_DIRTY
                }
            }
            Action::MutationNoop => 0,
        };
        let ui_topology = match &command.action {
            Action::Spawn { table, .. } | Action::Despawn { table: Some(table) } => {
                let table = &self.module.world.tables[*table];
                [engine.ui_node, engine.window]
                    .into_iter()
                    .flatten()
                    .any(|id| table.contains(id))
            }
            Action::Despawn { table: None } => true,
            Action::Pair { relation, .. } => engine.parent == Some(*relation),
            _ => false,
        };
        if engine.host_work[Engine::UI].is_some() && ui_topology {
            flags | Engine::UI_DIRTY
        } else {
            flags
        }
    }

    /// The renderer state a store into `place` invalidates.
    pub(super) fn store_dirty(&self, place: crate::native::low::PlaceId) -> u16 {
        use crate::native::low::{Address, Storage};
        let Some(engine) = self.module.engine.filter(|_| self.module.engine_graphics) else {
            return 0;
        };
        let mut id = place;
        let local = loop {
            match self.module.places[id.0].address {
                Address::Field(parent, _) | Address::Index(parent, _) => id = parent,
                Address::Local(local) => break local,
                Address::Global(_) => return 0,
            }
        };
        if self.module.storage[local.index()] == Storage::Value {
            return 0;
        }
        let Type::Record(component) = self.module.local_types[local.index()] else {
            return 0;
        };
        if engine.hierarchy()
            && engine.host_work[Engine::RESTYLE].is_some()
            && (Some(component) == engine.color || Some(component) == engine.bloom)
        {
            return Engine::STYLE;
        }
        match engine.resources.get(&component).copied().unwrap_or(0) {
            Engine::TREE => Engine::LOCAL,
            mask => mask,
        }
    }

    fn refresh_local_poses(&mut self) {
        let engine = self.module.engine.unwrap();
        let transform = engine.transform.unwrap();
        let id = transform.index();
        let Some(sources) = self
            .module
            .engine_pose_sources
            .as_ref()
            .filter(|_| matches!(self.module.world_use.routes.get(id), Some(Some((_, true)))))
        else {
            self.engine_invoke(Engine::TRANSFORMS);
            return;
        };
        let local = engine
            .functions
            .iter()
            .find(|(_, name)| **name == "__engine_local")
            .unwrap()
            .0
            .index();
        let ty = c_type(Type::Record(transform));
        let outputs = if self.module.commands.migrates()
            && self.module.host.point_version_components.contains(&id)
        {
            ", NULL, NULL"
        } else {
            ""
        };
        self.line(format_args!(
            "if (!eng_scene.node_count && (eng_dirty & 32u)) {{"
        ));
        self.indent += 1;
        self.engine_invoke(Engine::TRANSFORMS);
        self.indent -= 1;
        self.line(format_args!("}} else {{"));
        self.indent += 1;
        for &source in sources {
            let handle = self.module.world.location(source).handle();
            self.line(format_args!(
                "const {ty} *local_{handle} = recs_find_{id}(UINT64_C({handle}){outputs});"
            ));
            self.line(format_args!(
                "if (local_{handle}) f{local}(UINT64_C({handle}), local_{handle});"
            ));
        }
        self.indent -= 1;
        self.line(format_args!("}}"));
    }

    pub(super) fn engine_draw(&mut self) {
        self.line(format_args!("if (eng_window_count) {{"));
        self.indent += 1;
        if self.module.engine.unwrap().hierarchy() {
            self.line(format_args!(
                "if (!eng_scene.node_count && (eng_dirty & 32u)) {{"
            ));
            self.indent += 1;
            self.line(format_args!("eng_reset_tree();"));
            self.engine_invoke(Engine::TOPOLOGY);
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!("if (eng_dirty & 16u) {{"));
            self.indent += 1;
            self.refresh_local_poses();
            self.line(format_args!("eng_propagate();"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
        if self
            .module
            .engine_cells
            .sets
            .iter()
            .any(|set| !set.anchors.is_empty())
        {
            self.line(format_args!("eng_bind_anchors();"));
        }
        for (flag, work, reset, finish) in [
            (
                2,
                Engine::MESHES,
                "eng_begin_meshes()",
                "eng_finish_meshes()",
            ),
            (
                4,
                Engine::LIGHTS,
                "eng_begin_lights()",
                "eng_finish_lights()",
            ),
            (8, Engine::VIEWS, "eng_view_count = 0", "eng_finish_views()"),
        ] {
            if flag == 2
                && self.module.engine_effects & (Engine::WATER | Engine::TRAIL | Engine::PARTICLES)
                    != 0
            {
                // Surfaces follow both their own changes and a full mesh
                // pass, which flat programs use for every transform write.
                self.line(format_args!("if (eng_dirty & 258u) {{"));
                self.indent += 1;
                self.line(format_args!("eng_reset_surfaces();"));
                self.engine_invoke(Engine::SURFACES);
                self.indent -= 1;
                self.line(format_args!("}}"));
            }
            if flag == 2 && self.module.engine.unwrap().hierarchy() {
                if self.module.engine.unwrap().host_work[Engine::RESTYLE].is_some() {
                    self.line(format_args!("if ((eng_dirty & 130u) == 128u) {{"));
                    self.indent += 1;
                    self.engine_invoke(Engine::RESTYLE);
                    self.indent -= 1;
                    self.line(format_args!("}}"));
                }
                self.line(format_args!(
                    "if ((eng_dirty & 2u) || !eng_patch_meshes()) {{"
                ));
            } else {
                self.line(format_args!("if (eng_dirty & {flag}u) {{"));
            }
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
        self.line(format_args!("eng_dirty &= ~446u;"));
        if self.module.engine_effects & (Engine::WATER | Engine::TRAIL | Engine::PARTICLES) != 0 {
            self.line(format_args!("eng_sample_surfaces(simulation);"));
        }
        if self.module.engine.unwrap().host_work[Engine::UI].is_some() {
            self.line(format_args!("if ((eng_dirty & 1536u) || ui_poll()) {{"));
            self.indent += 1;
            self.line(format_args!("if (eng_dirty & 512u) {{"));
            self.indent += 1;
            self.line(format_args!("ui_begin();"));
            self.engine_invoke(Engine::UI);
            self.ui_ranges();
            self.indent -= 1;
            self.line(format_args!("}}"));
            self.line(format_args!("ui_finish(false);"));
            if self.ui_results_used() {
                self.engine_invoke(Engine::UI_RESULTS);
            }
            self.line(format_args!("eng_dirty &= ~1536u;"));
            self.indent -= 1;
            self.line(format_args!("}}"));
        }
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
        let world_pose = |id: usize, transform: usize, mask: u8| {
            if self.module.engine.unwrap().hierarchy() {
                format!("eng_world_pose({}, {mask})", args[id].0)
            } else {
                pose(transform)
            }
        };
        let call = match name {
            "despawn_tree" => {
                // Use the deferred queue as the traversal frontier. Reverse just
                // this suffix so every child is published before its parent.
                let Some(command) = self.module.commands.commands.iter().position(|c| {
                    matches!(
                        c.action,
                        crate::native::commands::Action::Despawn { table: None }
                    )
                }) else {
                    return false;
                };
                let parent = self.module.engine.unwrap().parent.unwrap().index();
                let root = &args[0].0;
                format!(
                    r#"const size_t start = recs_command_count;
    recs_append({command}, {root}, 0, "despawn_tree");
    for (size_t i = start; i < recs_command_count; ++i) {{
        uint64_t target = recs_commands[i].entity;
        for (uint32_t row = recs_pair_first(&r{parent}, 1, target); row;
             row = recs_pair_next(&r{parent}, 1, target, r{parent}.rows[row - 1].link[1].next))
            recs_append({command}, r{parent}.rows[row - 1].endpoint[0], 0, "despawn_tree");
    }}
    for (size_t i = start, j = recs_command_count - 1; i < j; ++i, --j) {{
        recs_command swap = recs_commands[i];
        recs_commands[i] = recs_commands[j];
        recs_commands[j] = swap;
    }}"#
                )
            }
            "reorder" => format!("ui_move({},{});", args[0].0, args[1].0),
            "__engine_table_extent" => format!("return ui_table_extent({});", args[0].0),
            "__engine_rows_begin" => {
                let field = |i| member(2, i).0;
                format!(
                    "return ui_rows_begin({},{},{},{},{4}.data,{4}.length,{5},{6},{7});",
                    args[0].0,
                    args[1].0,
                    field(0),
                    field(1),
                    field(2),
                    field(3),
                    args[3].0,
                    args[4].0
                )
            }
            "__engine_rows_add" => {
                let access = if args[2].2 { "->" } else { "." };
                format!(
                    "ui_rows_add({},{},{2}{access}data,{2}{access}length,0);",
                    args[0].0, args[1].0, args[2].0
                )
            }
            "__engine_rows_number" => format!(
                "ui_rows_add({},{},NULL,0,{});",
                args[0].0, args[1].0, args[2].0
            ),
            "__engine_rows_next" => format!(
                "ui_row_task t=ui_rows_next(); return ({}){{t.done,t.remove,t.row,t.source,t.target,t.refresh}};",
                c_type(function.result)
            ),
            "__engine_rows_attach" => format!("ui_rows_attach({});", args[0].0),
            "__engine_ui_default" => "return ui_default();".into(),
            "__engine_ui_edit" => {
                self.services.join = true;
                self.services.failure = true;
                r#"const char *s=ui_edit_value(); recs_piece text={s,strlen(s)};
                return recs_join(&text,1,"UI edit");"#
                    .into()
            }
            "__engine_ui_prevent" => "ui_prevent();".into(),
            "__engine_ui_step" => {
                self.services.join = true;
                self.services.failure = true;
                format!(
                    r#"ui_action a=ui_current(); ui_step step=ui_route_step({});
                    recs_piece text={{a.text?a.text:"",a.text?strlen(a.text):0}};
                    return ({}){{a.target,step.current,step.stage,a.kind,{{step.x,step.y}},a.device,a.code,{{a.dx,a.dy}},recs_join(&text,1,"UI input")}};"#,
                    args[1].0,
                    c_type(function.result)
                )
            }
            "__engine_ui_action" => format!(
                "ui_action a=ui_current(); return ({}){{a.target,a.click,a.activate,{{a.x,a.y}},a.button,a.value,a.steps,a.request,a.hover,a.drop!=0,a.drop?a.drop-1:a.target}};",
                c_type(function.result)
            ),
            "__engine_ui_full" => "return ui_full();".into(),
            "__engine_ui_delta_parent" => format!("return ui_delta_parent({});", args[0].0),
            "__engine_ui_delta" | "__engine_ui_next_result" => {
                let queue = if name == "__engine_ui_delta" {
                    "ui_delta"
                } else {
                    "ui_next_result"
                };
                format!(
                    "uint64_t item={queue}(); return ({}){{!item,item?item-1:0}};",
                    c_type(function.result)
                )
            }
            "__engine_ui_widget_request" => format!(
                "ui_widget_request r=ui_widget_current(); return ({}){{r.kind,r.target,r.source,r.index}};",
                c_type(function.result)
            ),
            "__engine_ui_layout" => format!(
                "ui_layout v=ui_result({}); return ({}){{v.x,v.y,v.w,v.h,v.cx,v.cy,v.cw,v.ch,v.baseline,v.ew,v.eh}};",
                args[0].0,
                c_type(function.result)
            ),
            "__engine_ui_clip" => format!(
                "return ({}){{ui_result({}).clip}};",
                c_type(function.result),
                args[0].0
            ),
            "__engine_ui_node" => {
                let mut init = vec![];
                for (i, key) in ["dim", "space", "flex", "item", "pos", "appearance"]
                    .iter()
                    .enumerate()
                {
                    let (expr, ty, indirect) = &args[i + 2];
                    init.push(format!(".{key}={}", self.ui_init(*ty, expr, *indirect)));
                }
                format!(
                    "*ui_add({}, {})=(ui_style){{{}}};",
                    args[0].0,
                    args[1].0,
                    init.join(",")
                )
            }
            "__engine_ui_theme_default" | "__engine_ui_theme" => {
                let default = name == "__engine_ui_theme_default";
                let (_, ty, indirect) = &args[usize::from(!default)];
                let (expr, _, _) = &args[usize::from(!default)];
                let (typography, ty_font) = self.engine_member(*ty, expr, *indirect, 1);
                let family = self.engine_member(ty_font, &typography, false, 0).0;
                let values = [0, 1, 2, 3].map(|index| {
                    let (field, ty) = self.engine_member(*ty, expr, *indirect, index);
                    if index != 1 {
                        return self.ui_init(ty, &field, false);
                    }
                    let fields = (1..13)
                        .map(|field| self.engine_member(ty, &typography, false, field).0)
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("{{{fields}}}")
                });
                let id = if default {
                    "0".into()
                } else {
                    args[0].0.clone()
                };
                format!(
                    "ui_set_theme({id},{default},&(ui_theme){{{}}},{family}.data,{family}.length);",
                    values.join(","),
                    default = u8::from(default),
                )
            }
            n if n.starts_with("__engine_ui_") => {
                let id = &args[0].0;
                let scalar = |i| member(1, i).0;
                let paint = |i| component(1, i, "ui_paint", 4);
                let string =
                    |slot, i| format!("ui_string({id},{slot},{0}.data,{0}.length)", scalar(i));
                let set = match n {
                    "__engine_ui_focus_left" => format!("s->neighbors[0]={}+1;", scalar(0)),
                    "__engine_ui_focus_right" => format!("s->neighbors[1]={}+1;", scalar(0)),
                    "__engine_ui_focus_up" => format!("s->neighbors[2]={}+1;", scalar(0)),
                    "__engine_ui_focus_down" => format!("s->neighbors[3]={}+1;", scalar(0)),
                    "__engine_ui_site" => {
                        let sites = &self.module.engine.unwrap().ui_sites;
                        let locations = sites
                            .iter()
                            .map(|&span| super::c::location(self.source, &self.lines, span))
                            .collect::<Vec<_>>();
                        format!(
                            "static const char *const paths[]={{NULL,{}}}; if({}<{}) s->site=paths[1+{}];",
                            locations.join(","),
                            scalar(0),
                            sites.len(),
                            scalar(0)
                        )
                    }
                    "__engine_ui_scroll" => format!(
                        "s->scroll=(ui_scroll){{true,{{{},{}}},{{{},{}}}}};",
                        scalar(0),
                        scalar(1),
                        scalar(2),
                        scalar(3)
                    ),
                    "__engine_ui_control" => format!(
                        "s->control=(ui_control){{{},{},{},{},{},{},{},{},{},{},{},{},{}}};",
                        scalar(0),
                        scalar(1),
                        scalar(2),
                        scalar(3),
                        scalar(4),
                        scalar(5),
                        scalar(6),
                        scalar(7),
                        string(3, 8),
                        scalar(9),
                        scalar(10),
                        scalar(11),
                        paint(12)
                    ),
                    "__engine_ui_checked"
                    | "__engine_ui_invalid"
                    | "__engine_ui_hover"
                    | "__engine_ui_focusvisible"
                    | "__engine_ui_pressed"
                    | "__engine_ui_disabled" => {
                        let slot = match n {
                            "__engine_ui_hover" => 0,
                            "__engine_ui_focusvisible" => 1,
                            "__engine_ui_pressed" => 2,
                            "__engine_ui_disabled" => 3,
                            "__engine_ui_checked" => 4,
                            _ => 5,
                        };
                        format!(
                            "s->states[{slot}]=(ui_state){};",
                            self.ui_init(args[1].1, &args[1].0, args[1].2)
                        )
                    }
                    "__engine_ui_root" => "s->root=true;".into(),
                    "__engine_ui_look" => format!(
                        "s->look=(ui_look){};",
                        self.ui_init(args[1].1, &args[1].0, args[1].2)
                    ),
                    "__engine_ui_widget" => format!(
                        "s->widget=(ui_widget){{{},{},{},{},{},{},{},{},{}}};",
                        scalar(0),
                        string(8, 1),
                        scalar(2),
                        scalar(3),
                        scalar(4),
                        scalar(5),
                        scalar(6),
                        scalar(7),
                        scalar(8)
                    ),
                    "__engine_ui_selection" => format!("s->selected={}+1;", scalar(0)),
                    "__engine_ui_row_source" => format!("s->source={}+1;", scalar(0)),
                    "__engine_ui_explicit" => format!("s->explicit_geometry={};", scalar(0)),
                    "__engine_ui_field" => format!(
                        "s->field=true; {}; {}; {};",
                        string(5, 0),
                        string(6, 1),
                        string(7, 2)
                    ),
                    "__engine_ui_background" => {
                        format!("s->bg={}; s->has_background=true;", paint(0))
                    }
                    "__engine_ui_foreground" => {
                        format!("s->has_color=!{}; s->fg={};", scalar(1), paint(0))
                    }
                    "__engine_ui_border" => format!(
                        "s->border=(ui_border){}; s->has_border=true;",
                        self.ui_init(args[1].1, &args[1].0, args[1].2)
                    ),
                    "__engine_ui_shadow" => format!(
                        "s->shadow=(ui_shadow){}; s->has_shadow=true;",
                        self.ui_init(args[1].1, &args[1].0, args[1].2)
                    ),
                    "__engine_ui_radius" => {
                        format!(
                            "s->radius={}; s->has_radius=true;",
                            component(1, 0, "ui_edges", 4)
                        )
                    }
                    "__engine_ui_font" => format!(
                        "s->font=(ui_font){{{},{},{},{},{},{}}};",
                        scalar(0),
                        scalar(1),
                        scalar(2),
                        string(1, 3),
                        string(2, 4),
                        scalar(5)
                    ),
                    "__engine_ui_text" => format!(
                        "s->text=true; {}; s->lines={}; s->ellipsis={}; s->align={};",
                        string(0, 0),
                        scalar(1),
                        scalar(2),
                        scalar(3)
                    ),
                    "__engine_ui_image" => {
                        let directory = std::path::Path::new(self.source.name())
                            .parent()
                            .and_then(|p| p.to_str())
                            .unwrap_or("");
                        let source = scalar(0);
                        format!(
                            "s->image=true; ui_source({id},{},{source}.data,{source}.length); s->fit={}; s->tint={};",
                            super::c::bytes(directory),
                            scalar(1),
                            paint(2)
                        )
                    }
                    "__engine_ui_icon" => {
                        if self.module.ui_icons.is_none() {
                            return true;
                        }
                        format!("s->has_icon=true; s->icon={};", scalar(0))
                    }
                    _ => unreachable!(),
                };
                format!("ui_style *s=ui_get({id}); if(s){{{set}}}")
            }
            "__engine_local" => format!("eng_local({}, {});", args[0].0, pose(1)),
            "__engine_tint" => format!(
                "eng_restyle_color({}, {});",
                args[0].0,
                record(1, "eng_color", 3)
            ),
            "__engine_glow" => {
                if self.module.engine_effects & Engine::BLOOM == 0 {
                    return true;
                }
                let color = component(1, 0, "eng_color", 3);
                let (intensity, _) = member(1, 1);
                format!(
                    "eng_restyle_bloom({}, (eng_bloom){{{color}, {intensity}}});",
                    args[0].0
                )
            }
            "__engine_parent" => format!("eng_parent({}, {});", args[0].0, args[1].0),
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
            "__engine_water" | "__engine_trail" | "__engine_particles" => {
                let (flag, function, colors, fields) = if name == "__engine_water" {
                    (Engine::WATER, "eng_add_water", 3, 7)
                } else if name == "__engine_particles" {
                    (Engine::PARTICLES, "eng_add_particles", 1, 10)
                } else {
                    (Engine::TRAIL, "eng_add_trail", 1, 6)
                };
                if self.module.engine_effects & flag == 0 {
                    return true;
                }
                let values = (0..fields)
                    .map(|i| {
                        if i < colors {
                            component(2, i, "eng_color", 3)
                        } else {
                            member(2, i).0
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{function}({}, {}, {}, {values});",
                    args[0].0,
                    // Consumer 1 marks the surfaces pass.
                    world_pose(0, 1, 1),
                    args[3].0
                )
            }
            "__engine_mesh" => {
                let bloom = if self.module.engine_effects & Engine::BLOOM != 0 {
                    let color = component(5, 0, "eng_color", 3);
                    let (intensity, _) = member(5, 1);
                    format!("(eng_bloom){{{color}, {intensity}}}")
                } else {
                    "(eng_bloom){0}".into()
                };
                // With a hierarchy, propagation patches moved instances
                // without a full mesh pass.
                let consumer = if self.module.engine.unwrap().hierarchy() {
                    128
                } else {
                    2
                };
                format!(
                    "eng_add_mesh({}, {}, {}, {}, {}, {bloom}, {});",
                    args[0].0,
                    world_pose(0, 1, consumer),
                    record(2, "eng_color", 3),
                    args[3].0,
                    args[4].0,
                    args[6].0,
                )
            }
            "__engine_light" => {
                let color = component(2, 0, "eng_color", 3);
                let (intensity, _) = member(2, 1);
                let (priority, _) = member(2, 2);
                let (shadows, _) = member(2, 3);
                let (ambient, _) = member(2, 4);
                let (shadow_distance, _) = member(2, 5);
                format!(
                    "eng_add_light({}, {}, {color}, {intensity}, {priority}, {}, {shadows}, {ambient}, {shadow_distance});",
                    args[0].0,
                    world_pose(0, 1, 4),
                    args[3].0
                )
            }
            "__engine_point" | "__engine_spot" => {
                if self.module.engine_effects & Engine::LOCAL_LIGHTS == 0 {
                    return true;
                }
                let color = component(2, 0, "eng_color", 3);
                let (intensity, _) = member(2, 1);
                let (range, _) = member(2, 2);
                let (priority, _) = member(2, 3);
                let (angle, shadows, volume) = if name == "__engine_spot" {
                    (member(2, 4).0, member(2, 5).0, member(2, 6).0)
                } else {
                    ("0".into(), "false".into(), "0".into())
                };
                format!(
                    "eng_add_local_light({}, {}, {color}, {intensity}, {range}, {priority}, {}, {angle}, {shadows}, {}, {volume});",
                    args[0].0,
                    world_pose(0, 1, 4),
                    args[3].0,
                    name == "__engine_spot",
                )
            }
            "__engine_view" => format!(
                "eng_add_view({}, {}, {}, {}, {});",
                args[0].0,
                args[1].0,
                world_pose(1, 2, 8),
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

    fn ui_results_used(&self) -> bool {
        self.module.engine.unwrap().host_work[Engine::UI_RESULTS]
            .is_some_and(|id| self.module.functions[id.index()].is_some())
    }

    fn ui_interface(&self, engine: &Engine, interface: &mut String) {
        use crate::ir::Constant;
        use crate::native::commands::Action;
        use std::fmt::Write;

        let commands = &self.module.commands.commands;
        let tables = &self.module.world.tables;
        let used = |component: Option<DeclId>| {
            component.is_some_and(|id| {
                tables.iter().any(|table| table.contains(id))
                    || commands.iter().any(|cmd| {
                        matches!(cmd.action, Action::Mutate { component, add: true } if component == id)
                    })
            })
        };
        // Immutable enum columns determine which layout paths can run.
        // Keep all paths when a reachable write can change the selection.
        let mutable = commands.iter().any(|cmd| {
            matches!(
                cmd.action,
                Action::Spawn { .. } | Action::Mutate { add: true, .. } | Action::Replace { .. }
            ) && self.engine_command_mask(cmd) & Engine::UI_DIRTY != 0
        }) || self
            .module
            .engine_changes
            .iter()
            .any(|mask| mask & Engine::UI_DIRTY != 0);
        let variant = |component: Option<DeclId>, field: usize, tag: i128| {
            let Some(id) = component else { return false };
            mutable
                || tables
                    .iter()
                    .filter_map(|table| table.column(id))
                    .flat_map(|column| &column.values)
                    .any(|value| {
                        let Constant::Record { fields, .. } = &self.module.constants[value.index()]
                        else {
                            return true;
                        };
                        let key = self.module.constant_fields[fields.start as usize + field];
                        matches!(self.module.constants[key.index()], Constant::Int(v) if v == tag)
                    })
        };
        interface.push_str("#define ENG_UI 1\n");
        for (name, enabled) in [
            ("CONTROL", used(engine.ui_control) || used(engine.ui_scroll)),
            ("WIDGETS", used(engine.ui_widget)),
            ("RESULTS", self.ui_results_used()),
            (
                "ROWS",
                engine.functions.iter().any(|(id, name)| {
                    *name == "__engine_rows_begin" && self.module.functions[id.index()].is_some()
                }),
            ),
            (
                "EDIT",
                used(engine.ui_text) && variant(engine.ui_control, 0, 4),
            ),
            ("ATK", cfg!(target_os = "linux") && used(engine.ui_control)),
            ("TEXT", used(engine.ui_text)),
            ("IMAGE", used(engine.ui_image)),
            ("ICON", self.module.ui_icons.is_some()),
            ("STACK", variant(engine.ui_flex, 0, 2)),
            (
                "WRAP",
                variant(engine.ui_flex, 1, 1) || variant(engine.ui_flex, 1, 2),
            ),
            ("ABSOLUTE", variant(engine.ui_position, 0, 1)),
        ] {
            writeln!(interface, "#define UI_{name} {}", u8::from(enabled)).unwrap();
        }
        interface.push_str(include_str!("../runtime/ui_api.c"));
    }

    fn ui_icons(&mut self) {
        let Some((names, used)) = &self.module.ui_icons else {
            return;
        };
        let variants = self.module.enum_variants[names.index()].clone();
        let variants = &self.module.variant_names[variants.start as usize..variants.end as usize];
        let license = super::c::bytes(include_str!("../runtime/lucide.LICENSE"));
        writeln!(
            self.out,
            "static const char ui_lucide_license[] __attribute__((used,retain))={license};"
        )
        .unwrap();
        self.out.push_str(
            "static void ui_icon_path(cairo_t *cr, uint8_t name) {\n    switch (name) {\n",
        );
        for icon in include_str!("../runtime/ui_icons.inc")
            .split("/* icon ")
            .skip(1)
        {
            let (name, path) = icon.split_once(" */\n").unwrap();
            let tag = variants
                .iter()
                .position(|variant| variant.as_ref() == name)
                .expect("catalog icon must have an IconName");
            if used[tag] {
                writeln!(self.out, "    case {tag}: /* {name} */").unwrap();
                self.out.push_str(path);
                self.out.push_str("        break;\n");
            }
        }
        self.out.push_str("    }\n}\n");
    }

    // Bake packed child ranges when publication cannot change the tree.
    fn ui_ranges(&mut self) {
        use crate::ir::StaticKey;
        let engine = self.module.engine.unwrap();
        let world = &self.module.world;
        let node = engine.ui_node.unwrap();
        if self.module.commands.commands.iter().any(|cmd| {
            use crate::native::commands::Action;
            let affects_nodes = match cmd.action {
                Action::Spawn { table, .. } | Action::Despawn { table: Some(table) } => {
                    let table = &world.tables[table];
                    table.contains(node)
                        || engine.window.is_some_and(|window| table.contains(window))
                }
                Action::Despawn { table: None } => true,
                Action::Mutate { component, .. } => {
                    Some(component) == engine.ui_root || component == node
                }
                Action::Pair { relation, .. } => Some(relation) == engine.parent,
                _ => false,
            };
            affects_nodes
        }) || engine
            .functions
            .iter()
            .any(|(id, name)| *name == "reorder" && self.module.functions[id.index()].is_some())
        {
            return;
        }
        let Some(rel) = engine
            .parent
            .and_then(|id| self.module.relations.get(&id.index()))
        else {
            return;
        };
        let mut children = std::collections::BTreeMap::<u32, Vec<u32>>::new();
        for &(src, entry) in &rel.initial {
            let StaticKey::Pair(_, target) = entry.key else {
                continue;
            };
            let child = world.location(src);
            let parent = world.location(target);
            if world.tables[child.table].contains(node) && world.tables[parent.table].contains(node)
            {
                children.entry(parent.index).or_default().push(child.index);
            }
        }
        let mut slots = Vec::new();
        let mut ranges = Vec::new();
        for (parent, mut list) in children {
            list.sort_unstable();
            ranges.extend([parent, slots.len() as u32, list.len() as u32]);
            slots.extend(list);
        }
        if slots.is_empty() {
            return;
        }
        let (nr, ns) = (ranges.len() / 3, slots.len());
        let bytes = |data: Vec<u32>| data.into_iter().flat_map(u32::to_le_bytes).collect();
        self.images.table(
            &mut self.out,
            "const ",
            "ui_range",
            "ui_fixed_ranges",
            nr,
            bytes(ranges),
        );
        self.images.table(
            &mut self.out,
            "const ",
            "uint32_t",
            "ui_fixed_slots",
            ns,
            bytes(slots),
        );
        self.line(format_args!(
            "ui_ranges(ui_fixed_ranges,{nr},ui_fixed_slots,{ns});"
        ));
    }

    fn ui_init(&self, ty: Type, expr: &str, indirect: bool) -> String {
        let Type::Record(owner) = ty else {
            return expr.to_owned();
        };
        let fields = (0..self.module.records[owner.index()].len())
            .map(|i| {
                let (field, ty) = self.engine_member(ty, expr, indirect, i);
                self.ui_init(ty, &field, false)
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("{{{fields}}}")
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
