#[cfg(feature = "frontend-profile")]
pub mod profile;

pub mod source;
pub mod syntax;

pub use syntax::{parse, parse_partial};

pub mod ir;
pub mod native;
pub mod semantic;

pub use semantic::{analyze, analyze_recovering, check};

/// Parse and lower a source into the typed frontend representation.
pub fn lower(source: &source::Source<'_>) -> Result<ir::Hir, Vec<source::Diagnostic>> {
    analyze(source, &parse(source)?)
}

fn write_table(
    out: &mut impl std::io::Write,
    name: &str,
    items: impl IntoIterator<Item = impl std::fmt::Debug>,
) -> std::io::Result<()> {
    writeln!(out, "{name}")?;
    for (index, item) in items.into_iter().enumerate() {
        writeln!(out, "  {index} {item:?}")?;
    }
    Ok(())
}
