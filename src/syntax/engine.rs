use crate::source::{FileId, Source, Span};

pub(super) const BASE: &str = include_str!("engine.ecs");
pub(super) const SOURCE: &str =
    concat!(include_str!("engine.ecs"), include_str!("engine_tree.ecs"));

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
        "__engine_window",
        "__engine_mesh",
        "__engine_parent",
        "__engine_local",
        "__engine_light",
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
        "window_input",
        "window_size",
        "rotation_euler",
        "look_at",
    ]
    .into_iter()
    .find(|&function| function == name)
}
