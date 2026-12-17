pub mod ast;
pub(crate) mod engine;
mod lexer;
mod parser;

pub(crate) use lexer::imports;
pub use lexer::{Kind as TokenKind, Token, tokens};
pub(crate) use parser::parse_selected;
pub use parser::{Scene, SceneItem, SceneIteration, Scenes, parse, parse_compact, parse_partial};

/// Source for the public built-in engine declarations.
pub const ENGINE_SOURCE: &str = engine::BASE;
pub use engine::{TRANSFORM_PROPERTIES, scene_properties};

#[cfg(feature = "frontend-profile")]
pub(crate) mod profile;
