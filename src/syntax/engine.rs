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

pub(crate) const SOURCE: &str = concat!(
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
