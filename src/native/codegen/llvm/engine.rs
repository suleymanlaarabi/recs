//! The program side of the engine boundary. The engine is a precompiled
//! archive variant; the program defines `eng_scene`, its data and its
//! runtime configuration, and calls the engine API.
use super::cg::*;
use super::{Gen, Value};
use crate::ir::{Engine, Type};
use crate::native::low::{Function, PlaceId, Storage};
use crate::syntax::ast::DeclId;

/// A positional initializer, as in a C brace list.
pub(super) enum Init {
    V(V),
    G(Vec<Init>),
}

/// The engine archive a graphics program links: bit 0 selects the bloom
/// item layout, bit 1 the compact motion layout and bit 2 the UI.
pub(super) struct EngineLink {
    pub variant: usize,
    pub ui: bool,
}

// eng_scene.ui bits, matching engine_unit.h.
const UI_FLAGS: [&str; 14] = [
    "CONTROL",
    "WIDGETS",
    "RESULTS",
    "ROWS",
    "EDIT",
    "ATK",
    "TEXT",
    "IMAGE",
    "ICON",
    "STACK",
    "WRAP",
    "ABSOLUTE",
    "HOVER_ENTER",
    "HOVER_LEAVE",
];

impl Gen<'_> {
    fn engine_types(&mut self) {
        if self.has_struct("eng_pose") {
            return;
        }
        let vec = self.struct_ty("eng_vec", &[("x", F32), ("y", F32), ("z", F32)]);
        let quat = self.struct_ty(
            "eng_quat",
            &[("x", F32), ("y", F32), ("z", F32), ("w", F32)],
        );
        self.struct_ty(
            "eng_pose",
            &[("position", vec), ("rotation", quat), ("scale", vec)],
        );
        if !self.module.engine_graphics {
            return;
        }
        let pose = self.named("eng_pose");
        let color = self.struct_ty("eng_color", &[("r", U8), ("g", U8), ("b", U8)]);
        self.struct_ty("eng_bloom", &[("color", color), ("intensity", F32)]);
        self.struct_ty("eng_lens", &[("fov", F32), ("near", F32), ("far", F32)]);
        self.struct_ty(
            "eng_viewport",
            &[
                ("x", F32),
                ("y", F32),
                ("width", F32),
                ("height", F32),
                ("order", I32),
                ("layers", U64),
            ],
        );
        self.struct_ty(
            "eng_input",
            &[
                ("focused", BOOL),
                ("x", F32),
                ("y", F32),
                ("dx", F32),
                ("dy", F32),
            ],
        );
        self.struct_ty(
            "eng_size",
            &[
                ("width", U32),
                ("height", U32),
                ("pixel_width", U32),
                ("pixel_height", U32),
            ],
        );
        self.struct_ty("eng_range", &[("first", U32), ("count", U32)]);
        let run = self.struct_ty(
            "eng_mesh_run",
            &[
                ("first", U32),
                ("count", U32),
                ("mesh", U8),
                ("casts", BOOL),
                ("ready", BOOL),
                ("instance", SIZE),
                ("caster", SIZE),
            ],
        );
        let columns = self.array(PVOID, 10);
        let set = self.struct_ty(
            "eng_set",
            &[
                ("count", U32),
                ("first_group", U32),
                ("last_group", U32),
                ("radius", F32),
                ("mirrored", BOOL),
                ("root", pose),
                ("columns", columns),
                ("anchors", PVOID),
                ("first_anchor", U32),
                ("layers", U64),
                ("caster_layers", U64),
                ("tree", PVOID),
                ("ordinals", PVOID),
                ("base", U32),
                ("dynamic", PVOID),
                ("dirty", PVOID),
                ("dimensions", U8),
                ("domain", PVOID),
                ("pose", PVOID),
                ("bounds", PVOID),
                ("max_scale", F32),
                ("first_light", U32),
                ("last_light", U32),
                ("light_radius", F32),
                ("light_range", F32),
                ("light_layers", U64),
            ],
        );
        let program = self.struct_ty(
            "eng_program",
            &[
                ("vertices", PVOID),
                ("indices", PVOID),
                ("vertex_bytes", U32),
                ("index_bytes", U32),
                ("meshes", PVOID),
                ("leaves", PVOID),
                ("groups", PVOID),
                ("light_leaves", PVOID),
                ("sets", PVOID),
                ("leaf_count", U32),
                ("set_count", U32),
                ("boxes", PVOID),
                ("box_count", U32),
                ("node_count", U32),
                ("nodes", PVOID),
                ("motion", PVOID),
                ("locals", PVOID),
                ("anchor_slots", PVOID),
                ("routes", PVOID),
                ("route_count", U32),
                ("stop", PVOID),
                ("effects", U8),
                ("input", U8),
                ("hierarchy", BOOL),
                ("anchors", BOOL),
                ("scene_index", BOOL),
                ("ui", U32),
            ],
        );
        // engine_api.c asserts the same layouts.
        assert_eq!(self.size_of(program), 160, "eng_program layout");
        assert_eq!(self.size_of(set), 280, "eng_set layout");
        assert_eq!(self.size_of(run), 32, "eng_mesh_run layout");
        self.ui_types();
    }

    fn ui_types(&mut self) {
        let length = self.struct_ty("ui_length", &[("value", F32), ("unit", U8)]);
        let paint = self.struct_ty("ui_paint", &[("r", U8), ("g", U8), ("b", U8), ("a", U8)]);
        let four = self.array(F32, 4);
        let two = self.array(F32, 2);
        let edges = self.struct_ty("ui_edges", &[("v", four)]);
        let size = self.struct_ty(
            "ui_size",
            &[
                ("width", length),
                ("height", length),
                ("min_width", length),
                ("min_height", length),
                ("max_width", length),
                ("max_height", length),
                ("ratio", F32),
            ],
        );
        let spacing = self.struct_ty("ui_spacing", &[("margin", edges), ("padding", edges)]);
        let flex = self.struct_ty(
            "ui_flex",
            &[
                ("axis", U8),
                ("wrap", U8),
                ("gap", two),
                ("justify", U8),
                ("align", U8),
                ("content", U8),
            ],
        );
        let item = self.struct_ty(
            "ui_item",
            &[
                ("basis", length),
                ("grow", F32),
                ("shrink", F32),
                ("align", U8),
            ],
        );
        let position = self.struct_ty(
            "ui_position",
            &[
                ("absolute", U8),
                ("top", length),
                ("right", length),
                ("bottom", length),
                ("left", length),
                ("z", I32),
            ],
        );
        let appearance = self.struct_ty(
            "ui_appearance",
            &[("visibility", U8), ("opacity", F32), ("overflow", U8)],
        );
        let border = self.struct_ty("ui_border", &[("width", edges), ("color", paint)]);
        let shadow = self.struct_ty(
            "ui_shadow",
            &[("x", F32), ("y", F32), ("blur", F32), ("color", paint)],
        );
        let font = self.struct_ty(
            "ui_font",
            &[
                ("size", F32),
                ("weight", F32),
                ("height", F32),
                ("family", PCHAR),
                ("language", PCHAR),
                ("direction", U8),
            ],
        );
        let control = self.struct_ty(
            "ui_control",
            &[
                ("role", U8),
                ("disabled", BOOL),
                ("checked", BOOL),
                ("value", F32),
                ("min", F32),
                ("max", F32),
                ("step", F32),
                ("hit", U8),
                ("name", PCHAR),
                ("modal", BOOL),
                ("overlay", BOOL),
                ("check_style", U8),
                ("accent", paint),
            ],
        );
        let state = self.struct_ty(
            "ui_state",
            &[
                ("background", paint),
                ("color", paint),
                ("opacity", F32),
                ("outline", paint),
                ("mask", U32),
                ("shadow", shadow),
            ],
        );
        let colors = [
            "canvas",
            "surface",
            "raised",
            "border",
            "text",
            "muted",
            "accent",
            "on_accent",
            "focus",
            "success",
            "on_success",
            "warning",
            "on_warning",
            "danger",
            "on_danger",
        ];
        let fields: Vec<_> = colors.iter().map(|&name| (name, paint)).collect();
        let palette = self.struct_ty("ui_palette", &fields);
        let typography = self.struct_ty(
            "ui_typography",
            &[
                ("caption_size", F32),
                ("body_size", F32),
                ("section_size", F32),
                ("title_size", F32),
                ("caption_weight", U16),
                ("body_weight", U16),
                ("section_weight", U16),
                ("title_weight", U16),
                ("caption_line_height", F32),
                ("body_line_height", F32),
                ("section_line_height", F32),
                ("title_line_height", F32),
                ("family", PCHAR),
            ],
        );
        let metrics = self.struct_ty(
            "ui_metrics",
            &[
                ("control_height", F32),
                ("compact_height", F32),
                ("icon_size", F32),
                ("border_width", F32),
                ("focus_width", F32),
                ("focus_offset", F32),
                ("panel_radius", F32),
                ("control_radius", F32),
                ("panel_padding", F32),
                ("control_padding", F32),
                ("gap", F32),
                ("overlay_shadow", shadow),
            ],
        );
        let recipe_font = self.struct_ty(
            "ui_recipe_font",
            &[("size", F32), ("weight", U16), ("line_height", F32)],
        );
        let base = self.struct_ty(
            "ui_recipe_base",
            &[
                ("background", paint),
                ("color", paint),
                ("border", border),
                ("shadow", shadow),
                ("radius", F32),
                ("padding", edges),
                ("gap", F32),
                ("height", F32),
                ("font", recipe_font),
            ],
        );
        let recipe = self.struct_ty(
            "ui_recipe",
            &[
                ("base", base),
                ("hover", state),
                ("focus_visible", state),
                ("pressed", state),
                ("disabled", state),
                ("checked", state),
                ("invalid", state),
            ],
        );
        let variants = self.array(recipe, 4);
        let recipes = self.struct_ty(
            "ui_recipes",
            &[
                ("panel", recipe),
                ("button", variants),
                ("input", recipe),
                ("checkbox", recipe),
                ("toggle", recipe),
                ("slider", recipe),
                ("badge", variants),
                ("progress", recipe),
                ("separator", recipe),
                ("modal", recipe),
                ("menu", recipe),
                ("tooltip", recipe),
                ("divider", recipe),
                ("row", recipe),
            ],
        );
        let theme = self.struct_ty(
            "ui_theme",
            &[
                ("palette", palette),
                ("typography", typography),
                ("metrics", metrics),
                ("recipes", recipes),
            ],
        );
        let look = self.struct_ty(
            "ui_look",
            &[
                ("kind", U8),
                ("variant", U8),
                ("density", U8),
                ("level", U8),
                ("tone", U8),
                ("status", U8),
            ],
        );
        let widget = self.struct_ty(
            "ui_widget",
            &[
                ("kind", U8),
                ("label", PCHAR),
                ("index", U32),
                ("open", BOOL),
                ("expanded", BOOL),
                ("initial_split", F32),
                ("min_first", F32),
                ("min_second", F32),
                ("axis", U8),
            ],
        );
        let request = self.struct_ty(
            "ui_widget_request",
            &[
                ("kind", U8),
                ("target", U64),
                ("source", U64),
                ("index", U32),
            ],
        );
        let action = self.struct_ty(
            "ui_action",
            &[
                ("target", U64),
                ("click", BOOL),
                ("activate", BOOL),
                ("x", F32),
                ("y", F32),
                ("button", U16),
                ("value", F32),
                ("steps", U32),
                ("request", BOOL),
                ("kind", U32),
                ("code", U32),
                ("hover", U32),
                ("device", U64),
                ("dx", F32),
                ("dy", F32),
                ("text", PCHAR),
                ("modifiers", U32),
                ("keycode", U32),
                ("preedit_start", I32),
                ("flipped", BOOL),
                ("outside_popup", BOOL),
                ("drop", U64),
                ("pointer_captured", BOOL),
                ("grab_offset", F32),
            ],
        );
        let step = self.struct_ty(
            "ui_step",
            &[("current", U64), ("stage", U32), ("x", F32), ("y", F32)],
        );
        let task = self.struct_ty(
            "ui_row_task",
            &[
                ("done", BOOL),
                ("remove", BOOL),
                ("refresh", BOOL),
                ("row", U64),
                ("source", U64),
                ("target", U64),
            ],
        );
        let enabled = self.array(BOOL, 2);
        let scroll = self.struct_ty(
            "ui_scroll",
            &[("active", BOOL), ("requested", two), ("enabled", enabled)],
        );
        let neighbors = self.array(U64, 4);
        let states = self.array(state, 6);
        let style = self.struct_ty(
            "ui_style",
            &[
                ("site", PCHAR),
                ("scroll", scroll),
                ("neighbors", neighbors),
                ("control", control),
                ("states", states),
                ("dim", size),
                ("space", spacing),
                ("flex", flex),
                ("item", item),
                ("pos", position),
                ("appearance", appearance),
                ("root", BOOL),
                ("has_color", BOOL),
                ("text", BOOL),
                ("image", BOOL),
                ("theme", BOOL),
                ("field", BOOL),
                ("has_background", BOOL),
                ("has_border", BOOL),
                ("has_shadow", BOOL),
                ("has_radius", BOOL),
                ("look", look),
                ("widget", widget),
                ("selected", U64),
                ("source", U64),
                ("explicit_geometry", U32),
                ("bg", paint),
                ("fg", paint),
                ("tint", paint),
                ("radius", edges),
                ("border", border),
                ("shadow", shadow),
                ("font", font),
                ("has_icon", BOOL),
                ("icon", U8),
                ("icon_size", F32),
                ("lines", U32),
                ("ellipsis", BOOL),
                ("align", U8),
                ("fit", U8),
            ],
        );
        let layout = self.struct_ty(
            "ui_layout",
            &[
                ("x", F32),
                ("y", F32),
                ("w", F32),
                ("h", F32),
                ("cx", F32),
                ("cy", F32),
                ("cw", F32),
                ("ch", F32),
                ("baseline", F32),
                ("ew", F32),
                ("eh", F32),
                ("clip", U32),
            ],
        );
        self.struct_ty("ui_range", &[("slot", U32), ("first", U32), ("count", U32)]);
        // ui_api.c asserts the same layouts.
        for (ty, size, name) in [
            (style, 688, "ui_style"),
            (theme, 6176, "ui_theme"),
            (action, 104, "ui_action"),
            (layout, 48, "ui_layout"),
            (task, 32, "ui_row_task"),
            (step, 24, "ui_step"),
            (request, 32, "ui_widget_request"),
        ] {
            assert_eq!(self.size_of(ty), size, "{name} layout");
        }
    }

    /// Declare the engine API of the archive.
    fn engine_api(&mut self) {
        let pose = self.named("eng_pose");
        let color = self.named("eng_color");
        let bloom = self.named("eng_bloom");
        let lens = self.named("eng_lens");
        let viewport = self.named("eng_viewport");
        let input = self.named("eng_input");
        let size = self.named("eng_size");
        let run = self.named("eng_mesh_run");
        let prun = self.ptr(run);
        let declarations: Vec<(&str, Ty, Vec<Ty>)> = vec![
            ("eng_start", VOID, vec![BOOL]),
            ("eng_shutdown", VOID, vec![]),
            ("eng_poll", VOID, vec![]),
            ("eng_present", VOID, vec![]),
            ("eng_begin_sync", VOID, vec![]),
            ("eng_end_sync", VOID, vec![]),
            (
                "eng_set_window",
                VOID,
                vec![U64, PCHAR, SIZE, U32, U32, color],
            ),
            ("eng_find_window", PVOID, vec![U64]),
            ("eng_close_requested", BOOL, vec![U64]),
            ("eng_button", BOOL, vec![PVOID, U16, U8, BOOL]),
            ("eng_get_input", input, vec![U64]),
            ("eng_get_size", size, vec![U64]),
            ("eng_reset_surfaces", VOID, vec![]),
            ("eng_sample_surfaces", VOID, vec![U64]),
            (
                "eng_add_water",
                VOID,
                vec![U64, pose, U64, color, color, color, F32, F32, F32, F32],
            ),
            (
                "eng_add_particles",
                VOID,
                vec![
                    U64, pose, U64, color, F32, F32, F32, F32, F32, F32, F32, F32, F32,
                ],
            ),
            (
                "eng_add_trail",
                VOID,
                vec![U64, pose, U64, color, F32, F32, F32, F32, BOOL],
            ),
            ("eng_reuse_meshes", BOOL, vec![prun]),
            ("eng_begin_meshes", VOID, vec![]),
            (
                "eng_add_mesh",
                VOID,
                vec![U64, PVOID, color, U64, U8, bloom, BOOL],
            ),
            ("eng_patch_meshes", BOOL, vec![]),
            ("eng_tween_color", BOOL, vec![U64, color, color, F64]),
            ("eng_restyle_color", VOID, vec![U64, color]),
            ("eng_restyle_bloom", VOID, vec![U64, bloom]),
            ("eng_bind_anchors", VOID, vec![]),
            ("eng_finish_meshes", VOID, vec![]),
            (
                "eng_add_light",
                VOID,
                vec![U64, pose, color, F32, I32, U64, BOOL, F32, F32],
            ),
            ("eng_begin_lights", VOID, vec![]),
            ("eng_finish_lights", VOID, vec![]),
            (
                "eng_add_local_light",
                VOID,
                vec![U64, pose, color, F32, F32, I32, U64, F32, BOOL, BOOL, F32],
            ),
            ("eng_add_view", VOID, vec![U64, U64, pose, lens, viewport]),
            ("eng_finish_views", VOID, vec![]),
            ("eng_update_lighting", VOID, vec![]),
            ("eng_reset_tree", VOID, vec![]),
            ("eng_parent", VOID, vec![U64, U64]),
            ("eng_local", VOID, vec![U64, pose]),
            ("eng_propagate", VOID, vec![]),
            ("eng_world_pose", PVOID, vec![U64, U8]),
            ("strlen", SIZE, vec![PCHAR]),
        ];
        for (name, ret, params) in declarations {
            self.runtime(name, ret, &params);
        }
        self.extern_global("eng_dirty", U32);
        self.extern_global("eng_any_close", BOOL);
        self.extern_global("eng_keep_alive", BOOL);
        self.extern_global("eng_windows", PVOID);
        self.extern_global("eng_window_count", SIZE);
        self.extern_global("eng_view_count", SIZE);
        let request = self.named("ui_widget_request");
        let step = self.named("ui_step");
        let task = self.named("ui_row_task");
        let action = self.named("ui_action");
        let style = self.named("ui_style");
        let pstyle = self.ptr(style);
        let layout = self.named("ui_layout");
        let typography = self.named("ui_typography");
        let ptypography = self.ptr(typography);
        let declarations: Vec<(&str, Ty, Vec<Ty>)> = vec![
            (
                "ui_set_theme",
                VOID,
                vec![U64, BOOL, PVOID, ptypography, PVOID, PVOID, PCHAR, SIZE],
            ),
            ("ui_widget_current", request, vec![]),
            ("ui_route_step", step, vec![U32]),
            ("ui_rows_touch", VOID, vec![U64]),
            ("ui_table_extent", F32, vec![U64]),
            (
                "ui_rows_begin",
                BOOL,
                vec![U64, U32, F32, U32, PCHAR, SIZE, BOOL, BOOL, U32],
            ),
            ("ui_rows_add", VOID, vec![U64, U64, PCHAR, SIZE, F64]),
            ("ui_rows_next", task, vec![]),
            ("ui_rows_attach", VOID, vec![U64]),
            ("ui_default", BOOL, vec![]),
            ("ui_edit_value", PCHAR, vec![]),
            ("ui_prevent", VOID, vec![]),
            ("ui_next", BOOL, vec![]),
            ("ui_current", action, vec![]),
            ("ui_begin", VOID, vec![]),
            ("ui_full", BOOL, vec![]),
            ("ui_mark_structure", VOID, vec![]),
            ("ui_contains", BOOL, vec![U64]),
            ("ui_mark_delta", VOID, vec![U64]),
            ("ui_delta", U64, vec![]),
            ("ui_delta_parent", U64, vec![U64]),
            ("ui_next_result", U64, vec![]),
            ("ui_move", VOID, vec![U64, U32]),
            ("ui_ranges", VOID, vec![PVOID, SIZE, PVOID, SIZE]),
            ("ui_add", pstyle, vec![U64, U64]),
            ("ui_get", pstyle, vec![U64]),
            ("ui_string", PCHAR, vec![U64, U32, PCHAR, SIZE]),
            ("ui_source", VOID, vec![U64, PCHAR, PCHAR, SIZE]),
            ("ui_finish", VOID, vec![BOOL]),
            ("ui_result", layout, vec![U64]),
            ("ui_poll", BOOL, vec![]),
        ];
        for (name, ret, params) in declarations {
            self.runtime(name, ret, &params);
        }
    }

    /// Emit the program side of the engine boundary.
    pub(super) fn engine_runtime(&mut self) {
        let Some(engine) = self.module.engine else {
            return;
        };
        self.engine_types();
        self.runtime("hypotf", F32, &[F32, F32]);
        if !self.module.engine_graphics {
            return;
        }
        self.engine_api();

        let plan = self.engine_plan();
        let bloom = self.module.engine_effects & Engine::BLOOM != 0;
        let ui = engine.host_work[Engine::UI].is_some();
        let compact = plan.tree.as_ref().is_some_and(|tree| tree.compact);
        self.services.engine = Some(EngineLink {
            variant: usize::from(bloom) | usize::from(compact) << 1 | usize::from(ui) << 2,
            ui,
        });
        let (vertex_bytes, index_bytes) = self.engine_meshes();
        self.engine_cells(plan.indexed, plan.tree.as_ref());
        if let Some(tree) = &plan.tree {
            self.engine_tree(tree);
        }
        if self.module.ui_icons.is_some() {
            self.check_icons();
        }
        let ui = if engine.host_work[Engine::UI].is_some() {
            self.ui_flags(engine)
        } else {
            0
        };
        let address = |g: &Self, name: &str| {
            if g.has_global(name) {
                V {
                    v: g.g(name).p,
                    t: PVOID,
                }
            } else {
                g.null(PVOID)
            }
        };
        let cells = &self.module.engine_cells;
        let leaves: usize = cells.templates.iter().map(Vec::len).sum();
        let routes: usize = cells.sets.iter().map(|c| c.anchors.len()).sum();
        let stop = self.extern_global("recs_stop", I32);
        let mut fields = vec![
            ("vertices", address(self, "eng_vertices")),
            ("indices", address(self, "eng_indices")),
            ("meshes", address(self, "eng_mesh_ranges")),
            ("vertex_bytes", self.u32(vertex_bytes as u64)),
            ("index_bytes", self.u32(index_bytes as u64)),
            ("anchor_slots", address(self, "eng_anchors")),
            ("routes", address(self, "eng_routes")),
            ("route_count", self.u32(routes as u64)),
            ("light_leaves", address(self, "eng_light_leaves")),
            ("leaves", address(self, "eng_leaves")),
            ("groups", address(self, "eng_groups")),
            ("sets", address(self, "eng_sets")),
            (
                "stop",
                V {
                    v: stop.p,
                    t: PVOID,
                },
            ),
            ("effects", self.u8(self.module.engine_effects.into())),
            ("input", self.u8(plan.input.into())),
            ("hierarchy", self.bool(engine.hierarchy())),
            ("anchors", self.bool(plan.anchors)),
            ("scene_index", self.bool(plan.indexed)),
            ("ui", self.u32(ui.into())),
        ];
        if !cells.sets.is_empty() {
            fields.push(("leaf_count", self.u32(leaves as u64)));
            fields.push(("set_count", self.u32(cells.sets.len() as u64)));
        }
        if let Some(tree) = &plan.tree {
            self.fixed_parent = engine.parent.map(DeclId::index);
            let boxes = (tree.boxes.len() / 28) as u64;
            fields.push(("locals", address(self, "eng_fixed_locals")));
            fields.push(("boxes", address(self, "eng_box_edits")));
            fields.push(("box_count", self.u32(boxes)));
            fields.push(("nodes", address(self, "eng_fixed_nodes")));
            fields.push(("motion", address(self, "eng_fixed_motion")));
            fields.push((
                "node_count",
                self.u32(self.module.world.entities.len() as u64),
            ));
        }
        let program = self.named("eng_program");
        let init = self.const_fields(program, &fields);
        let scene = self.global("eng_scene", program, Some(init));
        self.constant(scene);
        self.export(scene);
    }

    /// The compile-time engine configuration.
    fn engine_plan(&mut self) -> EnginePlan {
        let module = self.module;
        let engine = module.engine.unwrap();
        let mutable = module
            .commands
            .commands
            .iter()
            .any(|cmd| self.engine_command_mask(cmd) & 32 != 0);
        let tree = (!mutable)
            .then(|| super::engine_tree::initial_tree(module, &mut self.mesh_runs))
            .flatten();
        let anchors = module
            .engine_cells
            .sets
            .iter()
            .any(|set| !set.anchors.is_empty());
        // A tree has no amortization opportunity for a small population
        // whose entire mesh storage can be rewritten every publication.
        let indexed = anchors
            || !module.engine_cells.trees.is_empty()
            || module.world.entities.len() >= 512
            || module.world.tables.iter().enumerate().any(|(i, table)| {
                table.entities.len() >= 128
                    && engine
                        .meshes
                        .iter()
                        .flatten()
                        .any(|&mesh| table.contains(mesh))
                    && module
                        .pose_tables
                        .as_ref()
                        .is_some_and(|(_, written)| !written[i])
            });
        let ui = engine.host_work[Engine::UI].is_some();
        EnginePlan {
            tree,
            anchors,
            indexed,
            input: module.engine_input | if ui { 8 } else { 0 },
        }
    }

    /// The catalog of the archive follows `IconName` from its second tag.
    fn check_icons(&self) {
        let Some((names, _)) = &self.module.ui_icons else {
            return;
        };
        let variants = self.module.enum_variants[names.index()].clone();
        let variants = &self.module.variant_names[variants.start as usize..variants.end as usize];
        for (tag, icon) in include_str!("../../runtime/ui_icons.inc")
            .split("/* icon ")
            .skip(1)
            .enumerate()
        {
            let (name, _) = icon.split_once(" */\n").unwrap();
            assert_eq!(
                variants.get(tag + 1).map(AsRef::as_ref),
                Some(name),
                "IconName follows the icon catalog"
            );
        }
    }

    fn ui_results_used(&self) -> bool {
        self.module.engine.unwrap().host_work[Engine::UI_RESULTS]
            .is_some_and(|id| self.module.functions[id.index()].is_some())
    }

    /// The `eng_scene.ui` bits.
    fn ui_flags(&self, engine: &Engine) -> u32 {
        use crate::ir::Constant;
        use crate::native::commands::Action;

        let commands = &self.module.commands.commands;
        let tables = &self.module.world.tables;
        let used = |component| super::super::features::used(self.module, component);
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
        let [enter, leave] = engine
            .ui_hover_events
            .map(|event| event.is_some_and(|id| self.module.host.events.contains_key(&id.index())));
        let flags = [
            used(engine.ui_control) || used(engine.ui_scroll),
            used(engine.ui_widget),
            self.ui_results_used(),
            engine.functions.iter().any(|(id, name)| {
                *name == "__engine_rows_begin" && self.module.functions[id.index()].is_some()
            }),
            self.features.text && variant(engine.ui_control, 0, 4),
            self.features.atk,
            self.features.text,
            self.features.image,
            self.features.icon,
            variant(engine.ui_flex, 0, 2),
            variant(engine.ui_flex, 1, 1) || variant(engine.ui_flex, 1, 2),
            variant(engine.ui_position, 0, 1),
            enter,
            leave,
        ];
        debug_assert_eq!(flags.len(), UI_FLAGS.len());
        flags
            .into_iter()
            .enumerate()
            .fold(0, |bits, (i, on)| bits | (u32::from(on) << i))
    }

    pub(super) fn engine_invoke(&mut self, work: usize) {
        let id = self.module.engine.unwrap().host_work[work].unwrap();
        self.invocation(id);
    }

    /// `eng_dirty |= flags`
    pub(super) fn mark_dirty(&mut self, flags: u32) {
        let flags = self.u32(flags.into());
        if self.deferred_render_changes {
            let dirty = self.var("recs_render_changes");
            self.compound(Arith::Or, dirty, flags);
        } else {
            let dirty = self.g("eng_dirty");
            self.compound(Arith::Or, dirty, flags);
        }
    }

    pub(super) fn merge_render_changes(&mut self, flags: V) {
        let changed = self.ne(flags, self.u32(0));
        self.if_(changed, |g| {
            let dirty = g.g("eng_dirty");
            g.compound(Arith::Or, dirty, flags);
        });
    }

    fn clear_dirty(&mut self, flags: u32) {
        let dirty = self.g("eng_dirty");
        let mask = self.u32((!flags).into());
        self.compound(Arith::And, dirty, mask);
    }

    fn dirty_any(&mut self, flags: u32) -> V {
        let dirty = self.get("eng_dirty");
        let bits = self.band(dirty, self.u32(flags.into()));
        self.ne(bits, self.u32(0))
    }

    pub(super) fn engine_sync(&mut self) {
        self.clear_dirty(1);
        self.call("eng_begin_sync", &[]);
        self.engine_invoke(Engine::SYNC);
        self.call("eng_end_sync", &[]);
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
    pub(super) fn store_dirty(&self, place: PlaceId) -> u16 {
        use crate::native::low::Address;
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

    /// The scan's retained mesh runs, one sentinel after each table.
    pub(super) fn mesh_run_locals(&mut self, id: usize) {
        let runs = &self.mesh_runs[&id];
        let mut rows: Vec<(u32, u32, u8, bool)> = Vec::new();
        for (i, run) in runs.iter().enumerate() {
            if i > 0 && runs[i - 1].table != run.table {
                rows.push((u32::MAX, 0, 0, false));
            }
            rows.push((
                run.first as u32,
                run.count as u32,
                run.mesh as u8,
                run.casts,
            ));
        }
        rows.push((u32::MAX, 0, 0, false));
        let ty = self.named("eng_mesh_run");
        let mut values: Vec<Value> = rows
            .into_iter()
            .map(|(first, count, mesh, casts)| {
                let fields = [
                    ("first", self.u32(first.into())),
                    ("count", self.u32(count.into())),
                    ("mesh", self.u8(mesh.into())),
                    ("casts", self.bool(casts)),
                ];
                self.const_fields(ty, &fields)
            })
            .collect();
        let count = values.len() as u64;
        let init = self.const_array(ty, &mut values);
        let array = self.array(ty, count);
        if !self.has_global(&format!("q{id}_runs")) {
            self.global(&format!("q{id}_runs"), array, Some(init));
        }
        let pointer = self.ptr(ty);
        self.local(&format!("q{id}_run"), pointer);
    }

    /// Point the scan at the runs of the table `table` (a storage id), or
    /// at the final sentinel. Call when the scan enters a table.
    pub(super) fn select_mesh_run(&mut self, id: usize, table: V) {
        let runs = &self.mesh_runs[&id];
        let mut cases = Vec::new();
        let mut offset = 0u64;
        for (i, run) in runs.iter().enumerate() {
            if i == 0 || run.table != runs[i - 1].table {
                offset += u64::from(i != 0);
                cases.push((run.table, offset));
            }
            offset += 1;
        }
        let global = self.g(&format!("q{id}_runs"));
        let place = self.var(&format!("q{id}_run"));
        let at = |g: &mut Self, index: u64| {
            let row = g.elem(global, g.u64(index));
            let address = g.addr(row);
            g.assign(place, address);
        };
        let switch = self.switch(table);
        for (table, offset) in cases {
            self.case(&switch, table as i128);
            at(self, offset);
            self.brk();
        }
        self.default(&switch);
        at(self, offset);
        self.end_switch(switch);
    }

    /// Skip a retained run whose instances the engine reuses.
    pub(super) fn skip_mesh_runs(&mut self, id: usize) {
        let run = self.var(&format!("q{id}_run"));
        let row = self.var(&format!("q{id}_row"));
        let current = self.load(run);
        let first = self.load(self.arrow(current, "first"));
        let at = self.eq(first, self.load(row));
        let reuse = self.and(at, |g| {
            let current = g.load(run);
            let next = g.add(current, g.i64(1));
            g.store(run, next);
            g.call("eng_reuse_meshes", &[current])
        });
        self.if_(reuse, |g| {
            let next = g.load(run);
            let previous = g.sub(next, g.i64(1));
            let count = g.load(g.arrow(previous, "count"));
            g.compound(Arith::Add, row, count);
            let total = g.get(&format!("q{id}_count"));
            let done = g.eq(g.load(row), total);
            g.goto_if(done, &format!("q{id}_advance"));
        });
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
        let scene = self.g("eng_scene");
        let nodes = self.load(self.member(scene, "node_count"));
        let unbaked = self.eq(nodes, self.u32(0));
        let rebuild = self.and(unbaked, |g| g.dirty_any(32));
        let module = self.module;
        self.if_else(
            rebuild,
            |g| g.engine_invoke(Engine::TRANSFORMS),
            |g| {
                for &source in sources {
                    let handle = g.u64(module.world.location(source).handle());
                    let find = format!("recs_find_{id}");
                    let extra = g.fn_sym(&find).params.len() - 1;
                    let mut args = vec![handle];
                    args.extend((0..extra).map(|_| g.null(PVOID)));
                    let found = g.call(&find, &args);
                    let some = g.truth(found);
                    g.if_(some, |g| {
                        g.call(&format!("f{local}"), &[handle, found]);
                    });
                }
            },
        );
    }

    pub(super) fn engine_draw(&mut self) {
        let engine = self.module.engine.unwrap();
        let surfaces =
            self.module.engine_effects & (Engine::WATER | Engine::TRAIL | Engine::PARTICLES) != 0;
        let windows = self.get("eng_window_count");
        let open = self.ne(windows, self.size(0));
        self.if_(open, |g| {
            if engine.hierarchy() {
                let scene = g.g("eng_scene");
                let nodes = g.load(g.member(scene, "node_count"));
                let unbaked = g.eq(nodes, g.u32(0));
                let relink = g.and(unbaked, |g| g.dirty_any(32));
                g.if_(relink, |g| {
                    g.call("eng_reset_tree", &[]);
                    g.engine_invoke(Engine::TOPOLOGY);
                });
                let moved = g.dirty_any(16);
                g.if_(moved, |g| {
                    g.refresh_local_poses();
                    g.call("eng_propagate", &[]);
                });
            }
            if g.module
                .engine_cells
                .sets
                .iter()
                .any(|set| !set.anchors.is_empty())
            {
                g.call("eng_bind_anchors", &[]);
            }
            for (flag, work, reset, finish) in [
                (2, Engine::MESHES, "eng_begin_meshes", "eng_finish_meshes"),
                (4, Engine::LIGHTS, "eng_begin_lights", "eng_finish_lights"),
                (8, Engine::VIEWS, "", "eng_finish_views"),
            ] {
                if flag == 2 && surfaces {
                    // Surfaces follow both their own changes and a full mesh
                    // pass, which flat programs use for every transform write.
                    let changed = g.dirty_any(258);
                    g.if_(changed, |g| {
                        g.call("eng_reset_surfaces", &[]);
                        g.engine_invoke(Engine::SURFACES);
                    });
                }
                let run = if flag == 2 && engine.hierarchy() {
                    if engine.host_work[Engine::RESTYLE].is_some() {
                        let dirty = g.get("eng_dirty");
                        let bits = g.band(dirty, g.u32(130));
                        let restyle = g.eq(bits, g.u32(128));
                        g.if_(restyle, |g| g.engine_invoke(Engine::RESTYLE));
                    }
                    let full = g.dirty_any(2);
                    g.or(full, |g| {
                        let patched = g.call("eng_patch_meshes", &[]);
                        g.not(patched)
                    })
                } else {
                    g.dirty_any(flag)
                };
                g.if_(run, |g| {
                    if reset.is_empty() {
                        let views = g.g("eng_view_count");
                        g.assign(views, g.size(0));
                    } else {
                        g.call(reset, &[]);
                    }
                    g.engine_invoke(work);
                    g.call(finish, &[]);
                });
            }
            let lighting = g.dirty_any(12);
            g.if_(lighting, |g| {
                g.call("eng_update_lighting", &[]);
            });
            g.clear_dirty(446);
            if surfaces {
                let simulation = g.get("simulation");
                g.call("eng_sample_surfaces", &[simulation]);
            }
            if engine.host_work[Engine::UI].is_some() {
                let changed = g.dirty_any(1536);
                let refresh = g.or(changed, |g| g.call("ui_poll", &[]));
                g.if_(refresh, |g| {
                    let rebuild = g.dirty_any(512);
                    g.if_(rebuild, |g| {
                        g.call("ui_begin", &[]);
                        g.engine_invoke(Engine::UI);
                        g.ui_ranges();
                    });
                    g.call("ui_finish", &[g.bool(false)]);
                    if g.ui_results_used() {
                        g.engine_invoke(Engine::UI_RESULTS);
                    }
                    g.clear_dirty(1536);
                });
            }
            g.call("eng_present", &[]);
        });
    }

    // Bake packed child ranges when publication cannot change the tree.
    fn ui_ranges(&mut self) {
        use crate::ir::StaticKey;
        use crate::native::commands::Action;
        let engine = self.module.engine.unwrap();
        let world = &self.module.world;
        let node = engine.ui_node.unwrap();
        if self
            .module
            .commands
            .commands
            .iter()
            .any(|cmd| match cmd.action {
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
            })
            || engine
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
        let bytes =
            |data: Vec<u32>| -> Vec<u8> { data.into_iter().flat_map(u32::to_le_bytes).collect() };
        let ranges = self.table_global("ui_fixed_ranges", U32, &bytes(ranges), true);
        let slots = self.table_global("ui_fixed_slots", U32, &bytes(slots), true);
        let args = [
            V {
                v: ranges.p,
                t: PVOID,
            },
            self.size(nr as u64),
            V {
                v: slots.p,
                t: PVOID,
            },
            self.size(ns as u64),
        ];
        self.call("ui_ranges", &args);
    }

    /// A member of a RECS record by position.
    pub(super) fn engine_member(&self, ty: Type, place: L, index: usize) -> (L, Type) {
        let Type::Record(owner) = ty else {
            unreachable!("engine record")
        };
        let field = self.module.records[owner.index()].start as usize + index;
        (
            self.member(place, &format!("m{field}")),
            self.module.field_types[field],
        )
    }

    /// The first `count` members of a RECS record as an engine struct.
    fn engine_record(&mut self, ty: Type, place: L, name: &str, count: usize) -> V {
        let items: Vec<Init> = (0..count)
            .map(|i| Init::V(self.load(self.engine_member(ty, place, i).0)))
            .collect();
        let target = self.named(name);
        self.literal(target, &items)
    }

    /// A RECS value as a nested brace list.
    fn ui_init(&self, ty: Type, place: L) -> Init {
        let Type::Record(owner) = ty else {
            return Init::V(self.load(place));
        };
        Init::G(
            (0..self.module.records[owner.index()].len())
                .map(|i| {
                    let (field, ty) = self.engine_member(ty, place, i);
                    self.ui_init(ty, field)
                })
                .collect(),
        )
    }

    /// A compound literal: zero, then the positional initializers.
    pub(super) fn literal(&mut self, ty: Ty, items: &[Init]) -> V {
        let place = self.temp(ty);
        self.clear(place);
        self.fill(place, items);
        self.load(place)
    }

    fn slot_count(&self, ty: Ty) -> usize {
        match self.kind(ty) {
            Kind::Struct(id) => self.ir.structs[*id as usize].fields.len(),
            Kind::Array(_, n) => *n as usize,
            _ => 1,
        }
    }

    fn init_slot(&self, place: L, index: usize) -> L {
        match self.kind(place.t) {
            Kind::Array(..) => self.elem(place, self.u64(index as u64)),
            _ => self.field_at(place, index),
        }
    }

    fn aggregate(&self, ty: Ty) -> bool {
        matches!(self.kind(ty), Kind::Struct(_) | Kind::Array(..))
    }

    /// The scalar members of a place in declaration order.
    fn scalar_places(&self, place: L, out: &mut Vec<L>) {
        if !self.aggregate(place.t) {
            out.push(place);
            return;
        }
        for i in 0..self.slot_count(place.t) {
            self.scalar_places(self.init_slot(place, i), out);
        }
    }

    /// Positional initialization of a zeroed place, with C brace elision.
    fn fill(&mut self, place: L, items: &[Init]) {
        let mut slot = 0;
        let mut elided: Vec<L> = Vec::new();
        let mut next = 0;
        for item in items {
            match item {
                Init::G(items) => {
                    let target = self.init_slot(place, slot);
                    self.fill(target, items);
                    slot += 1;
                }
                Init::V(value) => {
                    if elided.is_empty() {
                        let target = self.init_slot(place, slot);
                        if !self.aggregate(target.t) || target.t == value.t {
                            self.assign(target, *value);
                            slot += 1;
                            continue;
                        }
                        self.scalar_places(target, &mut elided);
                        next = 0;
                    }
                    self.assign(elided[next], *value);
                    next += 1;
                    if next == elided.len() {
                        elided.clear();
                        slot += 1;
                    }
                }
            }
        }
    }

    fn string_parts(&mut self, place: L) -> (V, V) {
        let data = self.load(self.member(place, "data"));
        let length = self.load(self.member(place, "length"));
        (data, length)
    }

    /// `recs_join` of one C string.
    fn join_text(&mut self, text: V, length: V, site: &str) -> V {
        let piece = self.named("recs_piece");
        let value = self.record(piece, &[("data", text), ("length", length)]);
        let place = self.spill(value);
        let pointer = self.addr(place);
        let site = self.cstr(site);
        self.call("recs_join", &[pointer, self.size(1), site])
    }

    fn rotation_euler(&mut self, pitch: V, yaw: V, roll: V) -> [V; 4] {
        let half = |g: &mut Self, v: V| {
            let v = g.convert(v, F32);
            let h = g.mul(v, g.f32(0.5));
            (g.intrinsic(c"llvm.sin", h), g.intrinsic(c"llvm.cos", h))
        };
        let (sx, cx) = half(self, pitch);
        let (sy, cy) = half(self, yaw);
        let (sz, cz) = half(self, roll);
        let product = |g: &mut Self, a: V, b: V, c: V| {
            let ab = g.mul(a, b);
            g.mul(ab, c)
        };
        let x = {
            let a = product(self, cy, sx, cz);
            let b = product(self, sy, cx, sz);
            self.add(a, b)
        };
        let y = {
            let a = product(self, sy, cx, cz);
            let b = product(self, cy, sx, sz);
            self.sub(a, b)
        };
        let z = {
            let a = product(self, cy, cx, sz);
            let b = product(self, sy, sx, cz);
            self.sub(a, b)
        };
        let w = {
            let a = product(self, cy, cx, cz);
            let b = product(self, sy, sx, sz);
            self.add(a, b)
        };
        [x, y, z, w]
    }

    fn cross(&mut self, a: [V; 3], b: [V; 3]) -> [V; 3] {
        let term = |g: &mut Self, i: usize, j: usize| {
            let l = g.mul(a[i], b[j]);
            let r = g.mul(a[j], b[i]);
            g.sub(l, r)
        };
        [term(self, 1, 2), term(self, 2, 0), term(self, 0, 1)]
    }

    /// Normalize in place; false for a zero or non-finite length.
    fn normalize(&mut self, v: [L; 3]) -> V {
        let [x, y, z] = v.map(|p| self.load(p));
        let xy = self.call("hypotf", &[x, y]);
        let length = self.call("hypotf", &[xy, z]);
        let positive = self.gt(length, self.f32(0.));
        let finite = {
            let d = self.sub(length, length);
            self.eq(d, self.f32(0.))
        };
        let ok = self.and(positive, |_| finite);
        self.if_(ok, |g| {
            for p in v {
                let value = g.load(p);
                let scaled = g.div(value, length);
                g.store(p, scaled);
            }
        });
        ok
    }

    fn look_at(&mut self, eye: [V; 3], target: [V; 3], up: [V; 3]) -> L {
        let quat = self.named("eng_quat");
        let out = self.temp(quat);
        let z: [V; 3] = std::array::from_fn(|i| self.sub(eye[i], target[i]));
        let x = self.cross(up, z);
        let z = z.map(|v| self.spill(v));
        let x = x.map(|v| self.spill(v));
        let set = |g: &mut Self, values: [V; 4]| {
            for (field, value) in ["x", "y", "z", "w"].into_iter().zip(values) {
                g.assign(g.member(out, field), value);
            }
        };
        let z_ok = self.normalize(z);
        let ok = self.and(z_ok, |g| g.normalize(x));
        self.if_else(
            ok,
            |g| {
                let z = z.map(|p| g.load(p));
                let x = x.map(|p| g.load(p));
                let y = g.cross(z, x);
                let s = |g: &mut Self, terms: V| {
                    let r = g.intrinsic(c"llvm.sqrt", terms);
                    g.mul(r, g.f32(2.))
                };
                let quarter = |g: &mut Self, s: V| g.mul(s, g.f32(0.25));
                let ratio = |g: &mut Self, a: V, b: V, s: V, add: bool| {
                    let n = if add { g.add(a, b) } else { g.sub(a, b) };
                    g.div(n, s)
                };
                let trace = {
                    let t = g.add(x[0], y[1]);
                    g.add(t, z[2])
                };
                let one = g.f32(1.);
                let positive = g.gt(trace, g.f32(0.));
                g.if_else(
                    positive,
                    |g| {
                        let t = g.add(trace, one);
                        let s = s(g, t);
                        let values = [
                            ratio(g, y[2], z[1], s, false),
                            ratio(g, z[0], x[2], s, false),
                            ratio(g, x[1], y[0], s, false),
                            quarter(g, s),
                        ];
                        set(g, values);
                    },
                    |g| {
                        let a = g.gt(x[0], y[1]);
                        let first = g.and(a, |g| g.gt(x[0], z[2]));
                        g.if_else(
                            first,
                            |g| {
                                let t = g.add(one, x[0]);
                                let t = g.sub(t, y[1]);
                                let t = g.sub(t, z[2]);
                                let s = s(g, t);
                                let values = [
                                    quarter(g, s),
                                    ratio(g, y[0], x[1], s, true),
                                    ratio(g, z[0], x[2], s, true),
                                    ratio(g, y[2], z[1], s, false),
                                ];
                                set(g, values);
                            },
                            |g| {
                                let second = g.gt(y[1], z[2]);
                                g.if_else(
                                    second,
                                    |g| {
                                        let t = g.add(one, y[1]);
                                        let t = g.sub(t, x[0]);
                                        let t = g.sub(t, z[2]);
                                        let s = s(g, t);
                                        let values = [
                                            ratio(g, y[0], x[1], s, true),
                                            quarter(g, s),
                                            ratio(g, z[1], y[2], s, true),
                                            ratio(g, z[0], x[2], s, false),
                                        ];
                                        set(g, values);
                                    },
                                    |g| {
                                        let t = g.add(one, z[2]);
                                        let t = g.sub(t, x[0]);
                                        let t = g.sub(t, y[1]);
                                        let s = s(g, t);
                                        let values = [
                                            ratio(g, z[0], x[2], s, true),
                                            ratio(g, z[1], y[2], s, true),
                                            quarter(g, s),
                                            ratio(g, x[1], y[0], s, false),
                                        ];
                                        set(g, values);
                                    },
                                );
                            },
                        );
                    },
                );
            },
            |g| {
                let values = [g.f32(0.), g.f32(0.), g.f32(0.), g.f32(1.)];
                set(g, values);
            },
        );
        out
    }

    /// The body of a built-in engine function. False when the function is
    /// ordinary code.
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
        let module = self.module;
        let engine = module.engine.unwrap();
        // Each argument: its place, its RECS type and its value.
        let args: Vec<(L, Type)> = function
            .parameters
            .clone()
            .map(|local| {
                let ty = module.local_types[local as usize];
                let place = self.lp(local as usize);
                let place = if matches!(module.storage[local as usize], Storage::Value) {
                    place
                } else {
                    let pointer = self.load(place);
                    self.deref(pointer)
                };
                (place, ty)
            })
            .collect();
        let value = |g: &Self, arg: usize| g.load(args[arg].0);
        let member =
            |g: &Self, arg: usize, field: usize| g.engine_member(args[arg].1, args[arg].0, field);
        let scalar = |g: &Self, arg: usize, field: usize| g.load(member(g, arg, field).0);
        let component = |g: &mut Self, arg: usize, field: usize, name: &str, count: usize| {
            let (place, ty) = member(g, arg, field);
            g.engine_record(ty, place, name, count)
        };
        let record = |g: &mut Self, arg: usize, name: &str, count: usize| {
            let (place, ty) = args[arg];
            g.engine_record(ty, place, name, count)
        };
        let pose = |g: &mut Self, arg: usize| {
            let position = component(g, arg, 0, "eng_vec", 3);
            let rotation = component(g, arg, 1, "eng_quat", 4);
            let scale = component(g, arg, 2, "eng_vec", 3);
            let ty = g.named("eng_pose");
            g.literal(ty, &[Init::V(position), Init::V(rotation), Init::V(scale)])
        };
        let world_pose = |g: &mut Self, id: usize, transform: usize, mask: u64| {
            if engine.hierarchy() {
                let id = value(g, id);
                let p = g.call("eng_world_pose", &[id, g.u8(mask)]);
                V {
                    v: p.v,
                    t: g.named("eng_pose"),
                }
            } else {
                pose(g, transform)
            }
        };
        let result = |g: &mut Self, items: &[Init]| {
            let ty = g.rty(function.result);
            let v = g.literal(ty, items);
            g.ret(Some(v));
        };
        let field = |g: &Self, place: L, name: &str| g.load(g.member(place, name));
        match name {
            "despawn_tree" => {
                // Use the deferred queue as the traversal frontier. Reverse just
                // this suffix so every child is published before its parent.
                let Some(command) = module.commands.commands.iter().position(|c| {
                    matches!(
                        c.action,
                        crate::native::commands::Action::Despawn { table: None }
                    )
                }) else {
                    return false;
                };
                let parent = engine.parent.unwrap().index();
                let root = value(self, 0);
                let site = self.cstr("despawn_tree");
                let kind = self.u32(command as u64);
                let count = self.g("recs_command_count");
                let commands = self.g("recs_commands");
                let graph = self.g(&format!("r{parent}"));
                let graph = self.addr(graph);
                let start = self.let_("start", self.load(count));
                self.call("recs_append", &[kind, root, self.size(0), site]);
                // The frontier grows while it is walked: re-read the count.
                let i = self.let_("frontier", self.load(start));
                self.while_(
                    |g| {
                        let n = g.load(count);
                        g.lt(g.load(i), n)
                    },
                    |g| {
                        let list = g.load(commands);
                        let target = g.load(g.member(g.index(list, g.load(i)), "entity"));
                        let first = g.call("recs_pair_first", &[graph, g.u32(1), target]);
                        let row = g.let_("row", first);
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
                                let next =
                                    g.call("recs_pair_next", &[graph, g.u32(1), target, next]);
                                g.store(row, next);
                            },
                        );
                        g.inc(i);
                    },
                );
                let low = self.let_("low", self.load(start));
                let high = self.load(count);
                let high = self.sub(high, self.size(1));
                let high = self.let_("high", high);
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
            }
            "reorder" => {
                let (a, b) = (value(self, 0), value(self, 1));
                self.call("ui_move", &[a, b]);
            }
            "__engine_table_extent" => {
                let v = self.call("ui_table_extent", &[value(self, 0)]);
                self.ret(Some(v));
            }
            "__engine_rows_begin" => {
                let (text, length) = self.string_parts(member(self, 2, 2).0);
                let args = [
                    value(self, 0),
                    value(self, 1),
                    scalar(self, 2, 0),
                    scalar(self, 2, 1),
                    text,
                    length,
                    scalar(self, 2, 3),
                    value(self, 3),
                    value(self, 4),
                ];
                let v = self.call("ui_rows_begin", &args);
                self.ret(Some(v));
            }
            "__engine_rows_add" => {
                let (text, length) = self.string_parts(args[2].0);
                let args = [value(self, 0), value(self, 1), text, length, self.f64(0.)];
                self.call("ui_rows_add", &args);
            }
            "__engine_rows_number" => {
                let args = [
                    value(self, 0),
                    value(self, 1),
                    self.null(PCHAR),
                    self.size(0),
                    value(self, 2),
                ];
                self.call("ui_rows_add", &args);
            }
            "__engine_rows_next" => {
                let t = self.call("ui_rows_next", &[]);
                let t = self.spill(t);
                let items = ["done", "remove", "row", "source", "target", "refresh"]
                    .map(|name| Init::V(field(self, t, name)));
                result(self, &items);
            }
            "__engine_rows_attach" => {
                self.call("ui_rows_attach", &[value(self, 0)]);
            }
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
            "__engine_ui_prevent" => {
                self.call("ui_prevent", &[]);
            }
            "__engine_ui_step" => {
                let a = self.call("ui_current", &[]);
                let a = self.spill(a);
                let step = self.call("ui_route_step", &[value(self, 1)]);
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
                result(self, &items);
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
                result(self, &items);
            }
            "__engine_ui_full" => {
                let v = self.call("ui_full", &[]);
                self.ret(Some(v));
            }
            "__engine_ui_delta_parent" => {
                let v = self.call("ui_delta_parent", &[value(self, 0)]);
                self.ret(Some(v));
            }
            "__engine_ui_delta" | "__engine_ui_next_result" => {
                let queue = if name == "__engine_ui_delta" {
                    "ui_delta"
                } else {
                    "ui_next_result"
                };
                let item = self.call(queue, &[]);
                let empty = self.eq(item, self.u64(0));
                let entity = self.sub(item, self.u64(1));
                let entity = self.select(empty, self.u64(0), entity);
                result(self, &[Init::V(empty), Init::V(entity)]);
            }
            "__engine_ui_widget_request" => {
                let r = self.call("ui_widget_current", &[]);
                let r = self.spill(r);
                let items =
                    ["kind", "target", "source", "index"].map(|name| Init::V(field(self, r, name)));
                result(self, &items);
            }
            "__engine_ui_layout" => {
                let v = self.call("ui_result", &[value(self, 0)]);
                let v = self.spill(v);
                let items = [
                    "x", "y", "w", "h", "cx", "cy", "cw", "ch", "baseline", "ew", "eh",
                ]
                .map(|name| Init::V(field(self, v, name)));
                result(self, &items);
            }
            "__engine_ui_clip" => {
                let v = self.call("ui_result", &[value(self, 0)]);
                let v = self.spill(v);
                let clip = field(self, v, "clip");
                result(self, &[Init::V(clip)]);
            }
            "__engine_ui_node" => {
                let slot = self.call("ui_add", &[value(self, 0), value(self, 1)]);
                let node = self.deref(slot);
                for (i, key) in ["dim", "space", "flex", "item", "pos", "appearance"]
                    .into_iter()
                    .enumerate()
                {
                    let (place, ty) = args[i + 2];
                    let target = self.member(node, key);
                    match self.ui_init(ty, place) {
                        Init::G(items) => self.fill(target, &items),
                        Init::V(v) => self.assign(target, v),
                    }
                }
            }
            "__engine_ui_theme_default" | "__engine_ui_theme" => {
                let default = name == "__engine_ui_theme_default";
                let (place, ty) = args[usize::from(!default)];
                let id = if default { self.u64(0) } else { value(self, 0) };
                self.theme_call(ty, place, id, default);
            }
            n if n.starts_with("__engine_ui_") => {
                if n == "__engine_ui_icon" && module.ui_icons.is_none() {
                    return true;
                }
                let id = value(self, 0);
                let s = self.call("ui_get", &[id]);
                let present = self.truth(s);
                let source = self.source;
                let sites = &engine.ui_sites;
                self.if_(present, |g| {
                    let set = |g: &Self, name: &str, v: V| g.assign(g.arrow(s, name), v);
                    let paint = |g: &mut Self, i: usize| component(g, 1, i, "ui_paint", 4);
                    let string = |g: &mut Self, slot: u64, i: usize| {
                        let (data, length) = g.string_parts(member(g, 1, i).0);
                        g.call("ui_string", &[id, g.u32(slot), data, length])
                    };
                    let init = |g: &mut Self, target: L| {
                        let (place, ty) = args[1];
                        match g.ui_init(ty, place) {
                            Init::G(items) => g.fill(target, &items),
                            Init::V(v) => g.assign(target, v),
                        }
                    };
                    let next = |g: &mut Self, i: u64| {
                        let v = scalar(g, 1, 0);
                        let v = g.convert(v, U64);
                        let v = g.add(v, g.u64(1));
                        let neighbors = g.arrow(s, "neighbors");
                        g.assign(g.elem(neighbors, g.u64(i)), v);
                    };
                    match n {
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
                            let index = scalar(g, 1, 0);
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
                                Init::G(vec![Init::V(scalar(g, 1, 0)), Init::V(scalar(g, 1, 1))]),
                                Init::G(vec![Init::V(scalar(g, 1, 2)), Init::V(scalar(g, 1, 3))]),
                            ];
                            let ty = g.named("ui_scroll");
                            let v = g.literal(ty, &items);
                            set(g, "scroll", v);
                        }
                        "__engine_ui_control" => {
                            let mut items: Vec<Init> =
                                (0..8).map(|i| Init::V(scalar(g, 1, i))).collect();
                            items.push(Init::V(string(g, 3, 8)));
                            items.extend((9..12).map(|i| Init::V(scalar(g, 1, i))));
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
                            let slot = match n {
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
                            let mut items =
                                vec![Init::V(scalar(g, 1, 0)), Init::V(string(g, 8, 1))];
                            items.extend((2..9).map(|i| Init::V(scalar(g, 1, i))));
                            let ty = g.named("ui_widget");
                            let v = g.literal(ty, &items);
                            set(g, "widget", v);
                        }
                        "__engine_ui_selection" | "__engine_ui_row_source" => {
                            let v = scalar(g, 1, 0);
                            let v = g.convert(v, U64);
                            let v = g.add(v, g.u64(1));
                            let target = if n == "__engine_ui_selection" {
                                "selected"
                            } else {
                                "source"
                            };
                            set(g, target, v);
                        }
                        "__engine_ui_explicit" => {
                            let v = scalar(g, 1, 0);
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
                            let inherit = scalar(g, 1, 1);
                            let has = g.not(inherit);
                            set(g, "has_color", has);
                            let v = paint(g, 0);
                            set(g, "fg", v);
                        }
                        "__engine_ui_border" | "__engine_ui_shadow" => {
                            let (key, flag, ty) = if n == "__engine_ui_border" {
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
                            let v = component(g, 1, 0, "ui_edges", 4);
                            set(g, "radius", v);
                            set(g, "has_radius", g.bool(true));
                        }
                        "__engine_ui_font" => {
                            let items = vec![
                                Init::V(scalar(g, 1, 0)),
                                Init::V(scalar(g, 1, 1)),
                                Init::V(scalar(g, 1, 2)),
                                Init::V(string(g, 1, 3)),
                                Init::V(string(g, 2, 4)),
                                Init::V(scalar(g, 1, 5)),
                            ];
                            let ty = g.named("ui_font");
                            let v = g.literal(ty, &items);
                            set(g, "font", v);
                        }
                        "__engine_ui_text" => {
                            set(g, "text", g.bool(true));
                            string(g, 0, 0);
                            let (lines, ellipsis, align) =
                                (scalar(g, 1, 1), scalar(g, 1, 2), scalar(g, 1, 3));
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
                            let (data, length) = g.string_parts(member(g, 1, 0).0);
                            g.call("ui_source", &[id, directory, data, length]);
                            let fit = scalar(g, 1, 1);
                            set(g, "fit", fit);
                            let tint = paint(g, 2);
                            set(g, "tint", tint);
                        }
                        "__engine_ui_icon" => {
                            set(g, "has_icon", g.bool(true));
                            let icon = scalar(g, 1, 0);
                            set(g, "icon", icon);
                        }
                        _ => unreachable!("engine UI function {n}"),
                    }
                });
            }
            "__engine_local" => {
                let id = value(self, 0);
                let p = pose(self, 1);
                self.call("eng_local", &[id, p]);
            }
            "__engine_tint" => {
                let id = value(self, 0);
                let color = record(self, 1, "eng_color", 3);
                self.call("eng_restyle_color", &[id, color]);
            }
            "__engine_glow" => {
                if module.engine_effects & Engine::BLOOM == 0 {
                    return true;
                }
                let id = value(self, 0);
                let color = component(self, 1, 0, "eng_color", 3);
                let intensity = scalar(self, 1, 1);
                let ty = self.named("eng_bloom");
                let bloom = self.literal(ty, &[Init::V(color), Init::V(intensity)]);
                self.call("eng_restyle_bloom", &[id, bloom]);
            }
            "__engine_parent" => {
                let (a, b) = (value(self, 0), value(self, 1));
                self.call("eng_parent", &[a, b]);
            }
            "__engine_window" => {
                let (data, length) = self.string_parts(member(self, 1, 0).0);
                let width = scalar(self, 1, 1);
                let height = scalar(self, 1, 2);
                let clear = component(self, 1, 3, "eng_color", 3);
                let id = value(self, 0);
                self.call("eng_set_window", &[id, data, length, width, height, clear]);
            }
            "__engine_water" | "__engine_trail" | "__engine_particles" => {
                let (flag, function, colors, fields) = if name == "__engine_water" {
                    (Engine::WATER, "eng_add_water", 3, 7)
                } else if name == "__engine_particles" {
                    (Engine::PARTICLES, "eng_add_particles", 1, 10)
                } else {
                    (Engine::TRAIL, "eng_add_trail", 1, 6)
                };
                if module.engine_effects & flag == 0 {
                    return true;
                }
                let id = value(self, 0);
                // Consumer 1 marks the surfaces pass.
                let pose = world_pose(self, 0, 1, 1);
                let layers = value(self, 3);
                let mut call = vec![id, pose, layers];
                for i in 0..fields {
                    let v = if i < colors {
                        component(self, 2, i, "eng_color", 3)
                    } else {
                        scalar(self, 2, i)
                    };
                    call.push(v);
                }
                self.call(function, &call);
            }
            "__engine_mesh" => {
                let ty = self.named("eng_bloom");
                let bloom = if module.engine_effects & Engine::BLOOM != 0 {
                    let color = component(self, 5, 0, "eng_color", 3);
                    let intensity = scalar(self, 5, 1);
                    self.literal(ty, &[Init::V(color), Init::V(intensity)])
                } else {
                    self.literal(ty, &[])
                };
                // With a hierarchy, propagation patches moved instances
                // without a full mesh pass.
                let consumer = if engine.hierarchy() { 128 } else { 2 };
                let id = value(self, 0);
                let pose = world_pose(self, 0, 1, consumer);
                let pose = V {
                    v: pose.v,
                    t: PVOID,
                };
                let color = record(self, 2, "eng_color", 3);
                let call = [
                    id,
                    pose,
                    color,
                    value(self, 3),
                    value(self, 4),
                    bloom,
                    value(self, 6),
                ];
                self.call("eng_add_mesh", &call);
            }
            "__engine_light" => {
                let id = value(self, 0);
                let pose = world_pose(self, 0, 1, 4);
                let color = component(self, 2, 0, "eng_color", 3);
                let call = [
                    id,
                    pose,
                    color,
                    scalar(self, 2, 1),
                    scalar(self, 2, 2),
                    value(self, 3),
                    scalar(self, 2, 3),
                    scalar(self, 2, 4),
                    scalar(self, 2, 5),
                ];
                self.call("eng_add_light", &call);
            }
            "__engine_point" | "__engine_spot" => {
                if module.engine_effects & Engine::LOCAL_LIGHTS == 0 {
                    return true;
                }
                let spot = name == "__engine_spot";
                let id = value(self, 0);
                let pose = world_pose(self, 0, 1, 4);
                let color = component(self, 2, 0, "eng_color", 3);
                let (angle, shadows, volume) = if spot {
                    (scalar(self, 2, 4), scalar(self, 2, 5), scalar(self, 2, 6))
                } else {
                    (self.f32(0.), self.bool(false), self.f32(0.))
                };
                let call = [
                    id,
                    pose,
                    color,
                    scalar(self, 2, 1),
                    scalar(self, 2, 2),
                    scalar(self, 2, 3),
                    value(self, 3),
                    angle,
                    shadows,
                    self.bool(spot),
                    volume,
                ];
                self.call("eng_add_local_light", &call);
            }
            "__engine_view" => {
                let (window, camera) = (value(self, 0), value(self, 1));
                let pose = world_pose(self, 1, 2, 8);
                let lens = record(self, 3, "eng_lens", 3);
                let viewport = record(self, 4, "eng_viewport", 6);
                self.call("eng_add_view", &[window, camera, pose, lens, viewport]);
            }
            "__engine_keep_alive" => {
                let keep = self.g("eng_keep_alive");
                self.assign(keep, self.bool(true));
            }
            "__engine_close_requested" => {
                let v = self.call("eng_close_requested", &[value(self, 0)]);
                self.ret(Some(v));
            }
            "window_input" => {
                let input = self.call("eng_get_input", &[value(self, 0)]);
                let input = self.spill(input);
                let items =
                    ["focused", "x", "y", "dx", "dy"].map(|name| Init::V(field(self, input, name)));
                result(self, &items);
            }
            "window_size" => {
                let size = self.call("eng_get_size", &[value(self, 0)]);
                let size = self.spill(size);
                let items = ["width", "height", "pixel_width", "pixel_height"]
                    .map(|name| Init::V(field(self, size, name)));
                result(self, &items);
            }
            "rotation_euler" => {
                let (pitch, yaw, roll) = (value(self, 0), value(self, 1), value(self, 2));
                let rotation = self.rotation_euler(pitch, yaw, roll);
                result(self, &rotation.map(Init::V));
            }
            "look_at" => {
                let vector = |g: &mut Self, arg: usize| -> [V; 3] {
                    std::array::from_fn(|i| {
                        let v = scalar(g, arg, i);
                        g.convert(v, F32)
                    })
                };
                let (eye, target, up) = (vector(self, 0), vector(self, 1), vector(self, 2));
                let rotation = self.look_at(eye, target, up);
                let items = ["x", "y", "z", "w"].map(|name| Init::V(field(self, rotation, name)));
                result(self, &items);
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
                    let code = value(self, 0);
                    let v = self.and(open, |g| {
                        let first = g.get("eng_windows");
                        g.call("eng_button", &[first, code, event, g.bool(false)])
                    });
                    self.ret(Some(v));
                } else {
                    let window = self.call("eng_find_window", &[value(self, 0)]);
                    let some = self.truth(window);
                    let code = value(self, 1);
                    let mouse = self.bool(key.starts_with("mouse_"));
                    let v = self.and(some, |g| {
                        g.call("eng_button", &[window, code, event, mouse])
                    });
                    self.ret(Some(v));
                }
            }
        }
        true
    }
}

struct EnginePlan {
    tree: Option<super::engine_tree::Tree>,
    anchors: bool,
    indexed: bool,
    input: u8,
}
