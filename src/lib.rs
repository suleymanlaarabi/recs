#[cfg(feature = "frontend-profile")]
pub mod profile;

pub mod source;
pub mod syntax;

pub use syntax::{parse, parse_compact, parse_partial};

pub mod ir;
pub mod native;
pub mod semantic;

pub use semantic::{analyze, analyze_recovering, check};

/// Parse and lower a source into the typed frontend representation.
pub fn lower(source: &source::Source<'_>) -> Result<ir::Hir, Vec<source::Diagnostic>> {
    analyze(source, &parse(source)?)
}

/// Lower a source without unrolling its root scene loops. Programs whose
/// instances cannot share one template are expanded as by `lower`.
pub fn lower_compact(source: &source::Source<'_>) -> Result<ir::Hir, Vec<source::Diagnostic>> {
    let ast = parse_compact(source)?;
    let hir = analyze(source, &ast)?;
    if hir.needs_expansion {
        lower(source)
    } else {
        Ok(hir)
    }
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
