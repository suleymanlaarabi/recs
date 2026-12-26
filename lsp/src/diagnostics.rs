//! Compiler diagnostics and unused-binding hints, computed off the main thread.

use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, DiagnosticTag, Location,
    NumberOrString, Uri,
};
use recs::source::{FileId, Source};

use crate::model::{Access, Index, Target};
use crate::text::Lines;

/// Run the compiler frontend exactly as `recs check` does.
pub fn compile(text: &str) -> Vec<recs::source::Diagnostic> {
    let source = match Source::new(FileId(0), "", text) {
        Ok(source) => source,
        Err(diagnostic) => return vec![diagnostic],
    };
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        recs::lower_compact(&source).map_or_else(|errors| errors, |hir| hir.warnings)
    }));
    run.unwrap_or_else(|_| {
        vec![recs::source::Diagnostic::new(
            "I000",
            recs::source::Span {
                file: FileId(0),
                start: 0,
                end: 0,
            },
            "internal compiler error while checking this file",
        )]
    })
}

pub fn convert(
    uri: &Uri,
    text: &str,
    lines: &Lines,
    ix: &Index,
    compiled: &[recs::source::Diagnostic],
) -> Vec<Diagnostic> {
    let mut out = Vec::with_capacity(compiled.len());
    for d in compiled {
        let span = crate::model::Span::new(d.primary.start, d.primary.end.max(d.primary.start));
        let mut message = d.message.to_string();
        if let Some(help) = d.help {
            message.push_str("\nhelp: ");
            message.push_str(help);
        }
        let related = d
            .notes
            .iter()
            .map(|note| DiagnosticRelatedInformation {
                location: Location {
                    uri: uri.clone(),
                    range: lines.range(
                        text,
                        crate::model::Span::new(note.span.start, note.span.end),
                    ),
                },
                message: note.message.to_owned(),
            })
            .collect::<Vec<_>>();
        out.push(Diagnostic {
            range: lines.range(text, span),
            severity: Some(if d.code.starts_with('W') {
                DiagnosticSeverity::WARNING
            } else {
                DiagnosticSeverity::ERROR
            }),
            code: Some(NumberOrString::String(d.code.to_owned())),
            source: Some("recs".into()),
            message,
            related_information: (!related.is_empty()).then_some(related),
            ..Diagnostic::default()
        });
    }
    // Unused locals: greyed out, never an error.
    let mut used = vec![false; ix.locals.len()];
    for reference in &ix.refs {
        if let Target::Local(id) = reference.target
            && reference.access != Access::Decl
        {
            used[id as usize] = true;
        }
    }
    for (local, used) in ix.locals.iter().zip(used) {
        if local.name.starts_with('_') || local.span.is_empty() {
            continue;
        }
        if !used {
            out.push(Diagnostic {
                range: lines.range(text, local.span),
                severity: Some(DiagnosticSeverity::HINT),
                source: Some("recs".into()),
                message: format!(
                    "`{}` is never used; prefix it with `_` to keep it",
                    local.name
                ),
                tags: Some(vec![DiagnosticTag::UNNECESSARY]),
                ..Diagnostic::default()
            });
        }
    }
    out
}
