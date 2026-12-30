//! The `.ecs` files built into the compiler.
use crate::source::{FileId, Source, Span};

pub(super) const BASE: &str = include_str!("engine.ecs");
pub(super) const TREE: &str = concat!(include_str!("engine.ecs"), include_str!("engine_tree.ecs"));

pub(super) const TWEEN: &str = include_str!("tween.ecs");
pub(super) const PERSIST: &str = include_str!("persist.ecs");
pub(super) const PERSIST_SPAWN: &str = include_str!("persist_spawn.ecs");
pub(super) const MACHINE: &str = include_str!("machine.ecs");
pub(super) const ORDER: &str = include_str!("order.ecs");
pub(super) const TRACK: &str = include_str!("track.ecs");
pub(super) const SCOPE: &str = include_str!("scope.ecs");
pub(super) const SURFACE: &str = include_str!("surface.ecs");
pub(super) const UI: &str = concat!(
    include_str!("engine.ecs"),
    include_str!("engine_tree.ecs"),
    include_str!("ui.ecs")
);

pub(super) const SOURCE: &str = concat!(
    include_str!("engine.ecs"),
    include_str!("engine_tree.ecs"),
    include_str!("ui.ecs"),
    include_str!("surface.ecs"),
    include_str!("machine.ecs"),
    include_str!("order.ecs"),
    include_str!("track.ecs"),
    include_str!("scope.ecs"),
    include_str!("persist_spawn.ecs"),
    include_str!("persist.ecs"),
    include_str!("tween.ecs")
);

pub(super) fn file(source: FileId) -> FileId {
    FileId(source.0 ^ (1 << 31))
}

pub(crate) fn literal_text<'a>(source: &Source<'a>, span: Span) -> Option<&'a str> {
    if span.file == source.id() {
        source.text().get(span.range())
    } else if span.file == file(source.id()) {
        SOURCE.get(span.range())
    } else {
        None
    }
}

pub(crate) fn native_function(name: &str) -> Option<&'static str> {
    [
        "__engine_rows_begin",
        "__engine_table_extent",
        "__engine_rows_add",
        "__engine_rows_number",
        "__engine_rows_next",
        "__engine_rows_attach",
        "__engine_ui_site",
        "__engine_ui_full",
        "__engine_ui_delta",
        "__engine_ui_delta_parent",
        "__engine_ui_next_result",
        "__engine_ui_widget",
        "__engine_ui_widget_request",
        "__engine_ui_selection",
        "__engine_ui_row_source",
        "__engine_ui_theme_default",
        "__engine_ui_theme",
        "__engine_ui_look",
        "__engine_ui_explicit",
        "__engine_ui_field",
        "__engine_ui_default",
        "__engine_ui_edit",
        "__engine_ui_number",
        "__engine_ui_index",
        "__engine_ui_match",
        "__engine_ui_blur",
        "__engine_ui_offset",
        "__engine_ui_inspect",
        "__engine_ui_aim",
        "__engine_ui_aimed",
        "__engine_ui_command",
        "__engine_ui_scroll",
        "__engine_ui_prevent",
        "__engine_ui_step",
        "__engine_ui_action",
        "__engine_ui_focus_left",
        "__engine_ui_focus_right",
        "__engine_ui_focus_up",
        "__engine_ui_focus_down",
        "__engine_ui_control",
        "__engine_ui_checked",
        "__engine_ui_invalid",
        "__engine_ui_hover",
        "__engine_ui_focusvisible",
        "__engine_ui_pressed",
        "__engine_ui_disabled",
        "__engine_ui_background",
        "__engine_ui_foreground",
        "__engine_ui_border",
        "__engine_ui_radius",
        "__engine_ui_shadow",
        "__engine_ui_font",
        "__engine_ui_text",
        "__engine_ui_image",
        "__engine_ui_icon",
        "__engine_ui_node",
        "__engine_ui_root",
        "__engine_ui_layout",
        "__engine_ui_clip",
        "reorder",
        "despawn_tree",
        "__engine_canvas",
        "__engine_display",
        "pose_parent",
        "__engine_window",
        "__engine_water",
        "__engine_particles",
        "__engine_volume",
        "__engine_shelter",
        "__engine_trail",
        "__engine_avatar",
        "__engine_animate",
        "__engine_dynamic",
        "__engine_instance",
        "__engine_mesh_pose",
        "__engine_outline",
        "__engine_mesh_load",
        "__engine_mesh_bone",
        "__engine_shape_of",
        "__engine_mesh",
        "__engine_mesh_hit",
        "__engine_mesh_near",
        "__engine_mesh_box",
        "mesh_cut",
        "mesh_refine",
        "__engine_mesh_rims",
        "mesh_relax",
        "mesh_append",
        "mesh_tube",
        "__engine_mesh_point",
        "__engine_mesh_at",
        "__engine_mesh_bake",
        "__engine_texel",
        "__engine_text",
        "__engine_parent",
        "__engine_local",
        "__engine_show",
        "__engine_tint",
        "__engine_glow",
        "__engine_surface",
        "__engine_light",
        "__engine_fog",
        "__engine_contact",
        "__engine_point",
        "__engine_spot",
        "__engine_view",
        "__engine_keep_alive",
        "__engine_close_requested",
        "key_down",
        "key_pressed",
        "key_released",
        "__engine_primary_key_down",
        "__engine_primary_key_pressed",
        "__engine_primary_key_released",
        "mouse_down",
        "mouse_pressed",
        "mouse_released",
        "scene_down",
        "scene_pressed",
        "scene_released",
        "scene_wheel",
        "window_input",
        "window_size",
        "rotation_euler",
        "look_at",
    ]
    .into_iter()
    .find(|&function| function == name)
}

/// The parts that are not themselves meshes, with their own properties. The first seven
/// are also entities.
pub const MESH_PARTS: [(&str, &[&str]); 12] = [
    ("Spatial", &[]),
    ("Cube", &["bevel"]),
    ("Cylinder", &["facets", "smooth"]),
    ("Sphere", &["facets", "smooth"]),
    ("Cone", &["facets", "smooth"]),
    ("Torus", &["facets", "smooth"]),
    ("TriangularPrism", &[]),
    ("Lathe", &["profile", "curve", "facets", "smooth"]),
    ("Extrude", &["outline", "depth", "bevel", "curve", "smooth"]),
    (
        "Sweep",
        &[
            "path", "radius", "outline", "closed", "curve", "facets", "smooth",
        ],
    ),
    ("Surface", &["at"]),
    ("Polygons", &["points", "faces", "colors", "smooth"]),
];

/// Properties of every part of a mesh.
pub const PART_PROPERTIES: [&str; 6] = [
    "position",
    "rotation",
    "scale",
    "look_at",
    "color",
    "occlusion",
];

/// Components whose fields are available directly on engine scene instances.
pub fn scene_properties(mut is: impl FnMut(&str) -> bool) -> &'static [&'static str] {
    if is("Window") {
        &[
            "title",
            "size",
            "width",
            "height",
            "clear",
            "close_on_request",
            "relative_mouse",
            "fullscreen",
        ]
    } else if is("Water") {
        &[
            "shallow_color",
            "deep_color",
            "foam_color",
            "wave_height",
            "wave_length",
            "wave_speed",
            "foam_width",
        ]
    } else if is("ParticleEmitter") {
        &[
            "color", "lifetime", "rise", "drift_x", "drift_z", "spread", "size", "end_size",
            "opacity", "duty",
        ]
    } else if is("ParticleVolume") {
        &[
            "count",
            "velocity",
            "turbulence",
            "size",
            "stretch",
            "color",
            "opacity",
            "glow",
            "follow_view",
        ]
    } else if is("Fog") {
        &["color", "density", "height"]
    } else if is("Text3d") {
        &["value", "size", "depth", "color", "align", "spacing"]
    } else if is("Trail") {
        &["color", "lifetime", "spacing", "width", "end_width", "foam"]
    } else if is("Camera3d") {
        &["fov_y_degrees", "near", "far"]
    } else if is("DirectionalLight") {
        &[
            "color",
            "intensity",
            "priority",
            "shadows",
            "ambient",
            "shadow_distance",
            "ambient_sky",
            "ambient_ground",
        ]
    } else if is("PointLight") {
        &["color", "intensity", "range", "priority"]
    } else if is("SpotLight") {
        &[
            "color",
            "intensity",
            "range",
            "priority",
            "outer_angle_degrees",
            "shadows",
            "volumetric",
        ]
    } else {
        &[]
    }
}

pub const TRANSFORM_PROPERTIES: &[&str] = &["position", "rotation", "scale", "look_at"];
