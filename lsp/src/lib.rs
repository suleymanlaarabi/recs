//! RECS language server: editor features built on the compiler frontend.
//!
//! The compiler parses and checks the source (`recs::parse_partial`,
//! `recs::check`); `index` turns its AST and HIR into an editor index that
//! every feature reads.

pub mod actions;
mod colors;
pub mod complete;
pub mod diagnostics;
pub mod docs;
pub mod hints;
pub mod hover;
pub mod index;
pub mod model;
pub mod nav;
pub mod server;
pub mod text;
pub mod tokens;
