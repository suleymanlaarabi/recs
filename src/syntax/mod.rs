pub mod ast;
mod lexer;
mod parser;

pub use parser::parse;

#[cfg(feature = "frontend-profile")]
pub(crate) mod profile;
