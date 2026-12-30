//! The RECS compiler: source to AST, AST to typed HIR, HIR to native code.
//! `docs/architecture.md` follows a program through these stages.
mod geometry;
mod hash;
pub mod source;
pub mod syntax;

pub use syntax::{parse, parse_compact, parse_partial};

pub mod inspect;
pub mod ir;
#[cfg(feature = "native")]
pub mod native;
pub mod semantic;
mod surface;

pub use semantic::{analyze, analyze_recovering, check};

/// Parse and lower a source into the typed frontend representation.
pub fn lower(source: &source::Source<'_>) -> Result<ir::Hir, Vec<source::Diagnostic>> {
    analyze(source, &parse(source)?)
}

/// Lower a source without unrolling its root scene loops. Programs whose
/// instances cannot share one template are expanded as by `lower`.
pub fn lower_compact(source: &source::Source<'_>) -> Result<ir::Hir, Vec<source::Diagnostic>> {
    lower_selected(source, &mut Vec::new())
}

fn lower_selected(
    source: &source::Source<'_>,
    expanded: &mut Vec<source::Span>,
) -> Result<ir::Hir, Vec<source::Diagnostic>> {
    loop {
        let ast = syntax::parse_selected(source, expanded)?;
        let mut hir = analyze(source, &ast)?;
        if !hir.needs_expansion {
            return Ok(hir);
        }
        expanded.append(&mut hir.expansion_ranges);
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
