//! Verify the frontend/backend boundary without rebuilding semantic analyses.
mod core;
mod facts;
mod flow;
mod schedule;
mod values;
#[cfg(feature = "native")]
pub(crate) use flow::scope_intervals;

use std::{fmt, ops::Range};

use super::*;
use crate::source::Source;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerificationError {
    pub table: &'static str,
    pub index: usize,
    pub span: Option<Span>,
    pub invariant: &'static str,
}

impl fmt::Display for VerificationError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}[{}]: {}", self.table, self.index, self.invariant)
    }
}

impl std::error::Error for VerificationError {}

type Result<T = ()> = std::result::Result<T, VerificationError>;

#[derive(Clone, Copy)]
struct Row {
    table: &'static str,
    index: usize,
    span: Option<Span>,
}

impl Row {
    fn check(self, valid: bool, invariant: &'static str) -> Result {
        if valid {
            Ok(())
        } else {
            Err(self.error(invariant))
        }
    }

    #[cold]
    fn error(self, invariant: &'static str) -> VerificationError {
        VerificationError {
            table: self.table,
            index: self.index,
            span: self.span,
            invariant,
        }
    }

    fn get<T>(self, table: &[T], index: usize) -> Result<&T> {
        table.get(index).ok_or_else(|| self.error("invalid ID"))
    }

    fn slice<'a, T>(self, table: &'a [T], range: &Range<u32>) -> Result<&'a [T]> {
        table
            .get(range.start as usize..range.end as usize)
            .ok_or_else(|| self.error("invalid table range"))
    }
}

fn row(table: &'static str, index: usize, span: impl Into<Option<Span>>) -> Row {
    Row {
        table,
        index,
        span: span.into(),
    }
}

struct Verify<'hir, 'source> {
    hir: &'hir Hir,
    source: &'source Source<'source>,
}

impl Hir {
    /// Check the typed tables against their source before handing them to a backend.
    /// Errors describe compiler defects or modifications that broke the HIR contract.
    pub fn verify(&self, source: &Source<'_>) -> Result {
        let verifier = Verify { hir: self, source };
        verifier.core()?;
        verifier.facts()
    }
}

impl Verify<'_, '_> {
    fn span(&self, at: Row, span: Span) -> Result {
        at.check(
            span.file == self.source.id() && self.source.text().get(span.range()).is_some(),
            "invalid source span",
        )
    }

    fn kind(&self, at: Row, id: DeclId) -> Result<DeclarationKind> {
        Ok(at.get(&self.hir.declaration_info, id.index())?.kind)
    }

    fn variant(&self, at: Row, id: DeclId, variant: u32) -> Result {
        at.check(
            matches!(self.kind(at, id)?, DeclarationKind::State)
                && (variant as usize) < self.hir.declarations[id.index()].variants.len(),
            "invalid state variant",
        )
    }

    fn phase(&self, at: Row, phase: Phase) -> Result {
        if let Phase::Custom(id) = phase {
            at.check(
                matches!(self.kind(at, id)?, DeclarationKind::Phase),
                "invalid custom phase",
            )?;
        }
        Ok(())
    }

    fn ty(&self, at: Row, ty: Type) -> Result {
        let valid = match ty {
            Type::Int { bits, .. } => matches!(bits, 8 | 16 | 32 | 64),
            Type::Float { bits } => matches!(bits, 32 | 64),
            Type::Simd { lanes } => matches!(lanes, 4 | 8),
            Type::Record(id) => matches!(
                self.kind(at, id)?,
                DeclarationKind::Component
                    | DeclarationKind::Tag
                    | DeclarationKind::Event
                    | DeclarationKind::Relation { .. }
                    | DeclarationKind::Projection
            ),
            Type::Enum(id) => matches!(self.kind(at, id)?, DeclarationKind::Enum),
            Type::Buffer(id) => {
                let array = at.get(&self.hir.arrays, id.index())?;
                self.ty(at, array.element)?;
                array.length == 1
                    && array.index.is_none()
                    && !matches!(array.element, Type::Unit | Type::String | Type::Buffer(_))
            }
            Type::Array(id) => {
                let array = at.get(&self.hir.arrays, id.index())?;
                self.ty(at, array.element)?;
                array.length > 0
                    && array.index.is_none_or(|index| {
                        self.hir.declarations[index.index()].variants.len() == array.length as usize
                    })
            }
            Type::Error => false,
            _ => true,
        };
        at.check(valid, "invalid type")
    }

    fn value(&self, at: Row, id: ValueId) -> Result<&Value> {
        at.get(&self.hir.values, id.index())
    }

    fn value_type(&self, at: Row, id: ValueId, expected: Type) -> Result {
        at.check(self.value(at, id)?.ty == expected, "value type mismatch")
    }
}
