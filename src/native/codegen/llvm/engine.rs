//! The program side of the engine boundary. The engine is a precompiled
//! archive variant; the program defines `eng_scene`, its data and its
//! runtime configuration, and calls the engine API.
pub(super) mod audio;
pub(super) mod calls;
pub(super) mod cells;
pub(super) mod meshes;
pub(super) mod theme;
pub(super) mod tree;

use super::cg::*;
use super::{Gen, Value};
use crate::ir::{Engine, EngineFunction, Known, Type, Work, engine::Table};
use crate::native::low::{PlaceId, Storage};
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

// eng_scene.ui bits, matching engine/unit.h.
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
                ("wheel", F32),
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
        self.struct_ty(
            "eng_range",
            &[("first", U32), ("count", U32), ("vertex", U32)],
        );
        let run = self.struct_ty(
            "eng_mesh_run",
            &[
                ("first", U32),
                ("count", U32),
                ("mesh", U16),
                ("casts", BOOL),
                ("sent", BOOL),
                ("instance", SIZE),
                ("caster", SIZE),
                ("rows", PVOID),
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
                ("shapes", PVOID),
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
                ("effects", U16),
                ("input", U8),
                ("hierarchy", BOOL),
                ("anchors", BOOL),
                ("scene_index", BOOL),
                ("painted", BOOL),
                ("dynamic", BOOL),
                ("ui", U32),
                ("glyphs", PVOID),
                ("glyph_count", U32),
                ("models", PVOID),
                ("animations", PVOID),
                ("model_count", U32),
                ("animation_count", U32),
                ("mesh_count", U32),
                ("surfaces", PVOID),
                ("materials", PVOID),
                ("shaders", PVOID),
                ("shader_words", PVOID),
                ("textures", PVOID),
                ("surface_count", U32),
                ("material_stride", U32),
                ("material_count", U32),
                ("texture_count", U32),
                ("surfaces_animated", BOOL),
                ("surfaces_sheer", BOOL),
            ],
        );
        // engine/api.c asserts the same layouts.
        assert_eq!(self.size_of(program), 280, "eng_program layout");
        assert_eq!(self.size_of(set), 280, "eng_set layout");
        assert_eq!(self.size_of(run), 40, "eng_mesh_run layout");
        self.ui_types();
    }

    fn ui_types(&mut self) {
        self.ui_style_types();
        self.ui_theme_types();
        self.ui_exchange_types();
    }

    /// The groups of properties of a style.
    fn ui_style_types(&mut self) {
        let length = self.struct_ty("ui_length", &[("value", F32), ("unit", U8)]);
        let paint = self.struct_ty("ui_paint", &[("r", U8), ("g", U8), ("b", U8), ("a", U8)]);
        let four = self.array(F32, 4);
        let two = self.array(F32, 2);
        let edges = self.struct_ty("ui_edges", &[("v", four)]);
        self.struct_ty(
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
        self.struct_ty("ui_spacing", &[("margin", edges), ("padding", edges)]);
        self.struct_ty(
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
        self.struct_ty(
            "ui_item",
            &[
                ("basis", length),
                ("grow", F32),
                ("shrink", F32),
                ("align", U8),
            ],
        );
        self.struct_ty(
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
        self.struct_ty(
            "ui_appearance",
            &[("visibility", U8), ("opacity", F32), ("overflow", U8)],
        );
        self.struct_ty("ui_border", &[("width", edges), ("color", paint)]);
        let shadow = self.struct_ty(
            "ui_shadow",
            &[("x", F32), ("y", F32), ("blur", F32), ("color", paint)],
        );
        self.struct_ty(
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
        self.struct_ty(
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
        self.struct_ty(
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
    }

    /// The theme: palette, typography, metrics and recipes.
    fn ui_theme_types(&mut self) {
        let paint = self.named("ui_paint");
        let edges = self.named("ui_edges");
        let border = self.named("ui_border");
        let shadow = self.named("ui_shadow");
        let state = self.named("ui_state");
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
                ("swatch", recipe),
                ("tabs", variants),
            ],
        );
        self.struct_ty(
            "ui_theme",
            &[
                ("palette", palette),
                ("typography", typography),
                ("metrics", metrics),
                ("recipes", recipes),
            ],
        );
        self.struct_ty(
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
    }

    /// What the interface and the program exchange, then the whole style.
    fn ui_exchange_types(&mut self) {
        let paint = self.named("ui_paint");
        let two = self.array(F32, 2);
        let edges = self.named("ui_edges");
        let size = self.named("ui_size");
        let spacing = self.named("ui_spacing");
        let flex = self.named("ui_flex");
        let item = self.named("ui_item");
        let position = self.named("ui_position");
        let appearance = self.named("ui_appearance");
        let border = self.named("ui_border");
        let shadow = self.named("ui_shadow");
        let font = self.named("ui_font");
        let control = self.named("ui_control");
        let state = self.named("ui_state");
        let theme = self.named("ui_theme");
        let look = self.named("ui_look");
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
                ("variant", U8),
                ("fitted", BOOL),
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
        // ui/api.c asserts the same layouts.
        for (ty, size, name) in [
            (style, 688, "ui_style"),
            (theme, 7672, "ui_theme"),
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
        self.scene_api();
        self.ui_api();
    }

    /// The functions and the state of the engine.
    fn scene_api(&mut self) {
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
            ("eng_start", VOID, vec![BOOL, PCHAR, PCHAR]),
            ("eng_capture", VOID, vec![]),
            ("eng_shutdown", VOID, vec![]),
            ("eng_poll", VOID, vec![]),
            ("eng_present", VOID, vec![]),
            ("eng_begin_sync", VOID, vec![]),
            ("eng_end_sync", VOID, vec![]),
            (
                "eng_set_window",
                VOID,
                vec![U64, PCHAR, SIZE, U32, U32, color, BOOL, BOOL],
            ),
            ("eng_find_window", PVOID, vec![U64]),
            ("eng_close_requested", BOOL, vec![U64]),
            ("eng_button", BOOL, vec![PVOID, U16, U8, BOOL]),
            ("eng_get_input", input, vec![U64]),
            ("eng_get_size", size, vec![U64]),
            (
                "eng_burst",
                VOID,
                vec![
                    U64,
                    self.named("eng_vec"),
                    U32,
                    self.named("eng_vec"),
                    F32,
                    self.named("eng_vec"),
                    F32,
                    color,
                    F32,
                    F32,
                    F32,
                    U64,
                ],
            ),
            ("eng_canvas", VOID, vec![U64, U32, U32, U64, color, F32]),
            ("eng_display", VOID, vec![U64, pose, U64, U8, BOOL, U64]),
            ("eng_begin_section", VOID, vec![U8]),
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
                "eng_add_volume",
                VOID,
                vec![
                    U64,
                    pose,
                    U64,
                    U32,
                    self.named("eng_vec"),
                    F32,
                    F32,
                    F32,
                    color,
                    F32,
                    F32,
                    BOOL,
                ],
            ),
            ("eng_add_shelter", VOID, vec![U64, pose, U64]),
            (
                "eng_add_trail",
                VOID,
                vec![U64, pose, U64, color, F32, F32, F32, F32, BOOL],
            ),
            ("eng_add_avatar", VOID, vec![U64, pose, U64, U32, BOOL]),
            (
                "eng_add_dynamic",
                VOID,
                vec![U64, pose, color, U64, bloom, BOOL, PVOID],
            ),
            (
                "eng_add_instance",
                VOID,
                vec![U64, pose, color, U64, bloom, BOOL, U64],
            ),
            ("eng_pose_mesh", VOID, vec![U64, PVOID]),
            ("eng_outline_mesh", VOID, vec![U64, color, F32, F32]),
            ("eng_animate", VOID, vec![U64, U32, F32, F32, F32, BOOL]),
            ("eng_reuse_meshes", BOOL, vec![prun]),
            (
                "eng_add_mesh",
                VOID,
                vec![U64, PVOID, color, U64, U16, bloom, BOOL],
            ),
            (
                "eng_add_text",
                VOID,
                vec![
                    U64, PVOID, PCHAR, SIZE, F32, F32, color, U8, F32, U64, bloom, BOOL,
                ],
            ),
            ("eng_restyle_color", VOID, vec![U64, color]),
            ("eng_restyle_bloom", VOID, vec![U64, bloom]),
            ("eng_forget_paints", VOID, vec![]),
            ("eng_paint", VOID, vec![U64, U32, PVOID]),
            ("eng_world", VOID, vec![U32, U32, PVOID]),
            (
                "eng_add_light",
                VOID,
                vec![
                    U64, pose, color, F32, I32, U64, BOOL, F32, F32, color, color,
                ],
            ),
            ("eng_add_contact", VOID, vec![U64, U64, F32, F32]),
            ("eng_add_fog", VOID, vec![U64, pose, U64, color, F32, F32]),
            (
                "eng_add_local_light",
                VOID,
                vec![U64, pose, color, F32, F32, I32, U64, F32, BOOL, BOOL, F32],
            ),
            ("eng_add_view", VOID, vec![U64, U64, pose, lens, viewport, BOOL]),
            ("eng_reset_tree", VOID, vec![]),
            ("eng_parent", VOID, vec![U64, U64]),
            ("eng_local", VOID, vec![U64, pose]),
            ("eng_show", VOID, vec![U64, BOOL]),
            ("eng_begin_step", VOID, vec![U32, U64, U64]),
            ("eng_end_step", VOID, vec![]),
            ("eng_set_clock", VOID, vec![U64]),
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
    }

    /// The functions of the interface.
    fn ui_api(&mut self) {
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
            ("ui_number", F64, vec![PCHAR, SIZE]),
            ("ui_match", BOOL, vec![PCHAR, SIZE, PCHAR, SIZE]),
            ("ui_offset", F64, vec![U64]),
            ("ui_focus_on", VOID, vec![U64]),
            ("ui_inspect_input", VOID, vec![BOOL, BOOL, U8]),
            ("ui_aim", VOID, vec![U64, F32, F32]),
            ("ui_aimed", U32, vec![U32]),
            ("ui_frame", VOID, vec![U64]),
            ("ui_framed", F32, vec![U32]),
            ("ui_command", U32, vec![]),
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
        let ui = engine.work(Work::Ui).is_some();
        let compact = plan.tree.as_ref().is_some_and(|tree| tree.compact);
        self.services.engine = Some(EngineLink {
            variant: usize::from(bloom) | usize::from(compact) << 1 | usize::from(ui) << 2,
            ui,
        });
        let meshes = self.engine_meshes();
        self.engine_cells(plan.indexed, plan.tree.as_ref());
        if let Some(tree) = &plan.tree {
            self.engine_tree(tree);
        }
        if self.module.ui_icons.is_some() {
            self.check_icons();
        }
        let ui = if engine.work(Work::Ui).is_some() {
            self.ui_flags(engine)
        } else {
            0
        };
        let models = self.module.avatar_models;
        let animations = if models.is_empty() {
            &[]
        } else {
            self.module.animation_clips
        };
        for (name, files) in [("eng_models", models), ("eng_animations", animations)] {
            if !files.is_empty() {
                self.table_global(name, U32, &files.concat(), true);
            }
        }
        let surfaces = &self.module.surfaces;
        for (name, words) in [
            ("eng_surface_table", &surfaces.table),
            ("eng_surface_shaders", &surfaces.shaders),
            ("eng_materials", &surfaces.materials),
            ("eng_surface_code", &surfaces.code),
        ] {
            if !words.is_empty() {
                let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
                self.table_global(name, U32, &bytes, true);
            }
        }
        if !engine.surfaces.is_empty() {
            self.textures();
        }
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
            ("shapes", address(self, "eng_shapes")),
            ("mesh_count", self.u32(meshes.count as u64)),
            ("painted", self.bool(meshes.painted)),
            ("dynamic", self.bool(self.module.engine_dynamic)),
            ("vertex_bytes", self.u32(meshes.vertex_bytes as u64)),
            ("index_bytes", self.u32(meshes.index_bytes as u64)),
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
            ("effects", self.u16(self.module.engine_effects.into())),
            ("input", self.u8(plan.input.into())),
            ("hierarchy", self.bool(engine.hierarchy())),
            ("anchors", self.bool(plan.anchors)),
            ("scene_index", self.bool(plan.indexed)),
            ("ui", self.u32(ui.into())),
            ("glyphs", address(self, "eng_glyphs")),
            ("glyph_count", self.u32(meshes.glyphs as u64)),
            ("models", address(self, "eng_models")),
            ("animations", address(self, "eng_animations")),
            ("model_count", self.u32(models.len() as u64)),
            ("animation_count", self.u32(animations.len() as u64)),
            ("surfaces", address(self, "eng_surface_table")),
            ("shaders", address(self, "eng_surface_shaders")),
            ("shader_words", address(self, "eng_surface_code")),
            ("materials", address(self, "eng_materials")),
            ("material_count", self.u32(engine.materials.len() as u64)),
            ("surface_count", self.u32(engine.surfaces.len() as u64)),
            ("material_stride", self.u32(surfaces.stride.into())),
            ("surfaces_animated", self.bool(surfaces.animated)),
            (
                "surfaces_sheer",
                self.bool(engine.surfaces.iter().any(|surface| surface.sheer)),
            ),
            ("textures", address(self, super::engine::calls::TEXTURES)),
            ("texture_count", self.u32(self.module.textures.len() as u64)),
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
            .then(|| super::engine::tree::initial_tree(module, &mut self.mesh_runs))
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
                        .chain([&engine.id(Known::Shape)])
                        .flatten()
                        .any(|&mesh| table.contains(mesh))
                    && module
                        .pose_tables
                        .as_ref()
                        .is_some_and(|written| !written[i])
            });
        let ui = engine.work(Work::Ui).is_some();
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
        for (tag, icon) in include_str!("../../runtime/generated/ui_icons.inc")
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
        self.module
            .engine
            .unwrap()
            .work(Work::UiResults)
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
                Action::Spawn { .. } | Action::Mutate { add: true, .. }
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
        let [enter, leave] = [Known::HoverEnter, Known::HoverLeave]
            .map(|known| engine.id(known))
            .map(|event| event.is_some_and(|id| self.module.host.events.contains_key(&id.index())));
        let flags = [
            used(engine.id(Known::UiControl)) || used(engine.id(Known::UiScroll)),
            used(engine.id(Known::UiWidget)),
            self.ui_results_used(),
            self.module
                .calls_engine(EngineFunction::Table(Table::RowsBegin)),
            self.features.text && variant(engine.id(Known::UiControl), 0, 4),
            self.features.atk,
            self.features.text,
            self.features.image,
            self.features.icon,
            variant(engine.id(Known::UiFlex), 0, 2),
            variant(engine.id(Known::UiFlex), 1, 1) || variant(engine.id(Known::UiFlex), 1, 2),
            variant(engine.id(Known::UiPosition), 0, 1),
            enter,
            leave,
        ];
        debug_assert_eq!(flags.len(), UI_FLAGS.len());
        flags
            .into_iter()
            .enumerate()
            .fold(0, |bits, (i, on)| bits | (u32::from(on) << i))
    }

    pub(super) fn engine_invoke(&mut self, work: Work) {
        let id = self.module.engine.unwrap().work(work).unwrap();
        self.invocation(id);
    }

    /// `eng_dirty |= flags`
    pub(super) fn mark_dirty(&mut self, flags: u32) {
        let flags = self.u32(flags.into());
        if self.deferred_render_changes {
            let dirty = self.var("recs_render_changes");
            self.compound(Arith::Or, dirty, flags);
        } else if self.shared_render_changes {
            // Most stores find the flags already set.
            let dirty = self.get("eng_dirty");
            let set = self.band(dirty, flags);
            let missing = self.ne(set, flags);
            self.if_(missing, |g| g.mark_dirty_atomically(flags));
        } else {
            let dirty = self.g("eng_dirty");
            self.compound(Arith::Or, dirty, flags);
        }
    }

    /// `eng_dirty |= flags` while other threads may do the same.
    pub(super) fn mark_dirty_atomically(&mut self, flags: V) {
        use llvm_sys::{LLVMAtomicOrdering::*, LLVMAtomicRMWBinOp::*};
        let dirty = self.g("eng_dirty");
        unsafe {
            llvm_sys::core::LLVMBuildAtomicRMW(
                self.builder(),
                LLVMAtomicRMWBinOpOr,
                dirty.p,
                flags.v,
                LLVMAtomicOrderingMonotonic,
                0,
            );
        }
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
        self.engine_invoke(Work::Sync);
        self.call("eng_end_sync", &[]);
    }

    pub(super) fn engine_snapshots(&mut self) {
        if self.module.engine_snapshots[0] {
            self.engine_invoke(Work::Input);
        }
        if self.module.engine_snapshots[1] {
            self.engine_invoke(Work::Size);
        }
    }

    // Structural effects are conditional. Emit the mask at publication so a
    // system with an untaken spawn/reparent branch leaves the cache intact.
    pub(super) fn engine_command_mask(&self, command: &crate::native::commands::Command) -> u16 {
        use crate::native::commands::{Action, SpawnPair};
        let Some(engine) = self.module.engine.filter(|_| self.module.engine_graphics) else {
            return 0;
        };
        let mask = |id: &DeclId| {
            if Some(*id) == engine.id(Known::Visible) {
                return Engine::TREE;
            }
            self.render_mask(*id)
        };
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
            Action::Despawn => {
                if engine.hierarchy() {
                    Engine::TREE | 1
                } else {
                    15 | Engine::SURFACES_DIRTY
                }
            }
        };
        let ui_topology = match &command.action {
            Action::Spawn { table, .. } => {
                let table = &self.module.world.tables[*table];
                [engine.id(Known::UiNode), engine.id(Known::Window)]
                    .into_iter()
                    .flatten()
                    .any(|id| table.contains(id))
            }
            Action::Despawn => true,
            Action::Pair { relation, .. } => engine.parent == Some(*relation),
            _ => false,
        };
        if engine.work(Work::Ui).is_some() && ui_topology {
            flags | Engine::UI_DIRTY
        } else {
            flags
        }
    }

    /// Hand the renderer the resource fields that surfaces read.
    fn send_world(&mut self) {
        let module = self.module;
        let surfaces = module.engine.unwrap().surfaces.len();
        for (index, &(id, at)) in module.surfaces.world.iter().enumerate() {
            let value = if module.host.derives.contains_key(&id.index()) {
                let name = format!("recs_observe_{}", id.index());
                let result = self.fn_sym(&name).ret;
                if self.indirect(result) {
                    let slot = self.temp(result);
                    self.call_into(&name, &[], slot);
                    slot
                } else {
                    let value = self.call(&name, &[]);
                    let slot = self.temp(value.t);
                    self.store(slot, value);
                    slot
                }
            } else if module.host.initial_states.contains_key(&id.index()) {
                let value = self.state_index(id);
                let slot = self.temp(value.t);
                self.store(slot, value);
                slot
            } else {
                self.g(&format!("g{}", id.index()))
            };
            let value = V {
                v: value.p,
                t: PVOID,
            };
            let entry = self.u32((surfaces + index) as u64);
            let at = self.u32(at.into());
            self.call("eng_world", &[entry, at, value]);
        }
    }

    /// The passes that read a component.
    fn render_mask(&self, id: DeclId) -> u16 {
        let engine = self.module.engine.unwrap();
        let mask = engine.resources.get(&id).copied().unwrap_or(0);
        // Dynamic meshes are drawn with the surfaces and share these.
        let style = [
            engine.id(Known::Color),
            engine.id(Known::Bloom),
            engine.id(Known::NoShadowCast),
        ];
        if self.module.engine_dynamic && style.contains(&Some(id)) {
            mask | Engine::SURFACES_DIRTY
        } else {
            mask
        }
    }

    /// The component and table bits of a `MeshData` that a write into `place`
    /// changes. Values outside of the world have no renderer.
    fn mesh_tables(&self, place: PlaceId) -> Option<(PlaceId, u32)> {
        use crate::native::low::Address;
        let data = self.module.engine?.id(Known::MeshData)?;
        let mut at = place;
        let (root, field) = loop {
            match self.module.places[at.0].address {
                Address::Field(parent, field)
                    if self.module.places[parent.0].ty == Type::Record(data) =>
                {
                    break (parent, field);
                }
                Address::Field(parent, _) | Address::Index(parent, _) => at = parent,
                // A whole value brings its own bits.
                Address::Local(_) | Address::Global(_) => return None,
            }
        };
        let table = field.index() as u32 - self.module.records[data.index()].start;
        // One bit for the renderer, one for the index of `meshes/query.c`.
        (table < 9).then_some((root, 0x10001 << table))
    }

    /// Whether a write into `place` changes a `MeshPose` of the world.
    fn poses_mesh(&self, mut place: PlaceId) -> bool {
        use crate::native::low::Address;
        let Some(pose) = self
            .module
            .engine
            .and_then(|engine| engine.id(Known::MeshPose))
        else {
            return false;
        };
        loop {
            match self.module.places[place.0].address {
                Address::Field(parent, _) | Address::Index(parent, _) => place = parent,
                Address::Local(local) => {
                    return self.module.storage[local.index()] != Storage::Value
                        && self.module.local_types[local.index()] == Type::Record(pose);
                }
                Address::Global(_) => return false,
            }
        }
    }

    /// Tell the renderer which table of a `MeshData` a write into `place` changes.
    pub(super) fn mark_mesh(&mut self, place: PlaceId) {
        if self.parallel_done.is_some() {
            return;
        }
        if let Some((root, bits)) = self.mesh_tables(place) {
            let data = self.module.engine.unwrap().id(Known::MeshData).unwrap();
            let base = self.address(root);
            let (changes, _) = self.engine_member(Type::Record(data), base, 9);
            let bits = self.u32(bits.into());
            self.compound(Arith::Or, changes, bits);
        }
    }

    /// Mark the meshes that the blocks of a parallel loop write.
    pub(super) fn mark_parallel_meshes(&mut self, blocks: &[crate::native::low::BlockId]) {
        use crate::native::low::Op;
        let mut marked = std::collections::BTreeSet::new();
        let mut posed = false;
        for block in blocks {
            let steps = self.module.blocks[block.0].code.clone();
            for step in &self.module.steps[steps] {
                let place = match step.op {
                    Op::Store(place, _) => place,
                    Op::Borrow(out, place, _)
                        if self.module.references[out.0] == Storage::Exclusive =>
                    {
                        place
                    }
                    _ => continue,
                };
                if self.module.engine_graphics && self.poses_mesh(place) && !posed {
                    posed = true;
                    self.mark_dirty(Engine::SURFACES_DIRTY.into());
                }
                if let Some((root, bits)) = self.mesh_tables(place)
                    && marked.insert((root.0, bits))
                {
                    if self.module.engine_graphics {
                        self.mark_dirty(Engine::SURFACES_DIRTY.into());
                    }
                    self.mark_mesh(place);
                }
            }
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
        // A parallel loop marks its meshes and poses before it starts.
        if [engine.id(Known::MeshData), engine.id(Known::MeshPose)].contains(&Some(component))
            && self.parallel_done.is_some()
        {
            return 0;
        }
        if engine.hierarchy()
            && engine.work(Work::Restyle).is_some()
            && (Some(component) == engine.id(Known::Color)
                || Some(component) == engine.id(Known::Bloom))
        {
            return Engine::STYLE | self.render_mask(component) & Engine::SURFACES_DIRTY;
        }
        // The entity keeps its row: only its material changes.
        if engine.hierarchy() && engine.surface(component).is_some() {
            return Engine::PAINT;
        }
        match self.render_mask(component) {
            Engine::TREE => Engine::LOCAL,
            mask => mask,
        }
    }

    /// The scan's retained mesh runs, one sentinel after each table.
    pub(super) fn mesh_run_locals(&mut self, id: usize) {
        let runs = &self.mesh_runs[&id];
        let mut rows: Vec<(u32, u32, u16, bool)> = Vec::new();
        for (i, run) in runs.iter().enumerate() {
            if i > 0 && runs[i - 1].table != run.table {
                rows.push((u32::MAX, 0, 0, false));
            }
            rows.push((
                run.first as u32,
                run.count as u32,
                run.mesh as u16,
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
                    ("mesh", self.int(U16, mesh.into())),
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

    /// Record the poses written since the last call. Those of one step of a
    /// cadence carry its number, deadline and period: the renderer shows the
    /// motion between two steps.
    pub(super) fn engine_flush_poses(&mut self, step: Option<(V, V, V)>) {
        let windows = self.get("eng_window_count");
        let open = self.ne(windows, self.size(0));
        self.if_(open, |g| {
            if let Some((cadence, deadline, period)) = step {
                g.call("eng_begin_step", &[cadence, deadline, period]);
            }
            let moved = g.dirty_any(Engine::LOCAL.into());
            g.if_(moved, |g| {
                g.engine_invoke(Work::Transforms);
                g.clear_dirty(Engine::LOCAL.into());
            });
            if step.is_some() {
                g.call("eng_end_step", &[]);
            }
        });
    }

    /// Record what changed since the last frame, then hand it to the renderer.
    pub(super) fn engine_draw(&mut self, simulation: V) {
        let engine = self.module.engine.unwrap();
        let surfaces = self.module.engine_effects
            & (Engine::WATER | Engine::TRAIL | Engine::PARTICLES | Engine::CANVAS)
            != 0
            || !self.module.avatar_models.is_empty()
            || self.module.engine_dynamic;
        let windows = self.get("eng_window_count");
        let open = self.ne(windows, self.size(0));
        self.if_(open, |g| {
            if engine.hierarchy() || !engine.surfaces.is_empty() {
                g.call("eng_set_clock", &[simulation]);
            }
            if engine.hierarchy() {
                let scene = g.g("eng_scene");
                let nodes = g.load(g.member(scene, "node_count"));
                let unbaked = g.eq(nodes, g.u32(0));
                let relink = g.and(unbaked, |g| g.dirty_any(32));
                g.if_(relink, |g| {
                    g.call("eng_reset_tree", &[]);
                    g.engine_invoke(Work::Topology);
                    // The new tree has no poses yet. Visit every row again.
                    let work = engine.work(Work::Transforms).unwrap().index();
                    for query in &g.module.host.works[work].change_queries {
                        let window = g.g(&format!("recs_window_{work}_{query}"));
                        g.store(g.member(window, "seen"), g.bool(false));
                    }
                });
                if g.module.engine_effects & Engine::VISIBLE != 0 {
                    // Relinking resets the flags.
                    let toggled = g.dirty_any(32 | u32::from(Engine::VISIBLE_DIRTY));
                    g.if_(toggled, |g| g.engine_invoke(Work::Visibility));
                }
                // A step may have recorded every write before the tree was reset.
                let moved = g.or(relink, |g| g.dirty_any(16));
                g.if_(moved, |g| g.engine_invoke(Work::Transforms));
                if engine.work(Work::Restyle).is_some() {
                    // A full mesh pass reads every style itself.
                    let dirty = g.get("eng_dirty");
                    let bits = g.band(dirty, g.u32(130));
                    let restyle = g.eq(bits, g.u32(128));
                    g.if_(restyle, |g| g.engine_invoke(Work::Restyle));
                }
            }
            g.send_world();
            if !engine.surfaces.is_empty() {
                // Mesh rows look up the material of their entity.
                let painted = g.dirty_any(Engine::PAINT.into());
                g.if_(painted, |g| {
                    let full = g.dirty_any(2);
                    g.if_else(
                        full,
                        |g| {
                            g.call("eng_forget_paints", &[]);
                            for surface in &engine.surfaces {
                                g.invocation(surface.works[0]);
                            }
                        },
                        |g| {
                            for surface in &engine.surfaces {
                                g.invocation(surface.works[1]);
                            }
                        },
                    );
                    g.clear_dirty(Engine::PAINT.into());
                });
            }
            // The section numbers of engine/packet.c. Surfaces follow both
            // their own changes and a full mesh pass, which flat programs use
            // for every transform write.
            for (flags, work, section) in [
                (2, Work::Meshes, 3),
                (258, Work::Surfaces, 4),
                (4, Work::Lights, 5),
                (8, Work::Views, 6),
            ] {
                if work == Work::Surfaces && !surfaces {
                    continue;
                }
                let changed = g.dirty_any(flags);
                g.if_(changed, |g| {
                    g.call("eng_begin_section", &[g.u8(section)]);
                    g.engine_invoke(work);
                });
            }
            g.clear_dirty(446 | u32::from(Engine::VISIBLE_DIRTY));
            if surfaces {
                g.call("eng_sample_surfaces", &[simulation]);
            }
            if engine.work(Work::Ui).is_some() {
                let changed = g.dirty_any(1536);
                let refresh = g.or(changed, |g| g.call("ui_poll", &[]));
                g.if_(refresh, |g| {
                    let rebuild = g.dirty_any(512);
                    g.if_(rebuild, |g| {
                        g.call("ui_begin", &[]);
                        g.engine_invoke(Work::Ui);
                        g.ui_ranges();
                    });
                    g.call("ui_finish", &[g.bool(false)]);
                    if g.ui_results_used() {
                        g.engine_invoke(Work::UiResults);
                    }
                    g.clear_dirty(1536);
                });
            }
        });
        self.call("eng_present", &[]);
    }

    // Bake packed child ranges when publication cannot change the tree.
    fn ui_ranges(&mut self) {
        use crate::ir::StaticKey;
        use crate::native::commands::Action;
        let engine = self.module.engine.unwrap();
        let world = &self.module.world;
        let node = engine.id(Known::UiNode).unwrap();
        if self
            .module
            .commands
            .commands
            .iter()
            .any(|cmd| match cmd.action {
                Action::Spawn { table, .. } => {
                    let table = &world.tables[table];
                    table.contains(node)
                        || engine
                            .id(Known::Window)
                            .is_some_and(|window| table.contains(window))
                }
                Action::Despawn => true,
                Action::Mutate { component, .. } => {
                    Some(component) == engine.id(Known::UiRoot) || component == node
                }
                Action::Pair { relation, .. } => Some(relation) == engine.parent,
            })
            || self
                .module
                .calls_engine(EngineFunction::Table(Table::Reorder))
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
    pub(super) fn engine_record(&mut self, ty: Type, place: L, name: &str, count: usize) -> V {
        let items: Vec<Init> = (0..count)
            .map(|i| Init::V(self.load(self.engine_member(ty, place, i).0)))
            .collect();
        let target = self.named(name);
        self.literal(target, &items)
    }

    /// A RECS value as a nested brace list.
    pub(super) fn ui_init(&self, ty: Type, place: L) -> Init {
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
    pub(super) fn fill(&mut self, place: L, items: &[Init]) {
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

    pub(super) fn string_parts(&mut self, place: L) -> (V, V) {
        let data = self.load(self.member(place, "data"));
        let length = self.load(self.member(place, "length"));
        (data, length)
    }

    /// `recs_join` of one C string.
    pub(super) fn join_text(&mut self, text: V, length: V, site: &str) -> V {
        let piece = self.named("recs_piece");
        let value = self.record(piece, &[("data", text), ("length", length)]);
        let place = self.spill(value);
        let pointer = self.addr(place);
        let site = self.cstr(site);
        self.call("recs_join", &[pointer, self.size(1), site])
    }

    pub(super) fn rotation_euler(&mut self, pitch: V, yaw: V, roll: V) -> [V; 4] {
        let half = |g: &mut Self, v: V| {
            let v = g.convert(v, F32);
            let h = g.mul(v, g.f32(0.5));
            (g.sine(h), g.cosine(h))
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

    pub(super) fn look_at(&mut self, eye: [V; 3], target: [V; 3], up: [V; 3]) -> L {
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
}

struct EnginePlan {
    tree: Option<super::engine::tree::Tree>,
    anchors: bool,
    indexed: bool,
    input: u8,
}
