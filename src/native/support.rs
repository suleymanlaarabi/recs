use crate::ir::{DeclarationKind as Decl, Flow, Hir, Operation, Phase};
use crate::source::{Diagnostic, Diagnostics};
use crate::syntax::ast::Filter;

pub(super) fn check(hir: &Hir) -> Result<(), Vec<Diagnostic>> {
    let mut errors = Diagnostics::default();
    for (info, decl) in hir.declaration_info.iter().zip(&hir.declarations) {
        let unsupported = match info.kind {
            Decl::Component
            | Decl::Global { .. }
            | Decl::Function
            | Decl::Entity
            | Decl::Prefab
            | Decl::Tag
            | Decl::Query => None,
            Decl::System
                if decl.phase == Some(Phase::Startup)
                    && decl.period.is_none()
                    && decl.condition.is_none()
                    && decl.trigger.is_none()
                    && decl.query.is_none() =>
            {
                None
            }
            Decl::System => Some(("N002", "system requires the native host or query execution")),
            Decl::Event
            | Decl::Handler
            | Decl::Relation { .. }
            | Decl::Projection
            | Decl::Derive
            | Decl::State
            | Decl::Phase => Some((
                "N004",
                "declaration requires a later native implementation phase",
            )),
        };
        if let Some((code, message)) = unsupported {
            errors.push(Diagnostic::new(code, info.span, message));
        }
        if errors.is_saturated() {
            break;
        }
    }
    for term in &hir.terms {
        if errors.is_saturated() {
            break;
        }
        if term.filter == Filter::Changed {
            errors.push(Diagnostic::new(
                "N006",
                term.span,
                "changed query terms require native publication",
            ));
        }
    }
    for node in &hir.flows {
        if errors.is_saturated() {
            break;
        }
        let feature = match node.kind {
            Flow::Emit(..) | Flow::Transition(..) | Flow::Stop(..) => Some((
                "N007",
                "statement requires the native publication or host runtime",
            )),
            Flow::Despawn(..) => Some((
                "N008",
                "structural commands are unsupported by the native backend",
            )),
            _ => None,
        };
        if let Some((code, message)) = feature {
            errors.push(Diagnostic::new(code, node.span, message));
        }
    }
    for value in &hir.values {
        if errors.is_saturated() {
            break;
        }
        let feature = match value.operation {
            Operation::Spawn(..) | Operation::Add(..) | Operation::Remove(..) => Some((
                "N008",
                "structural commands are unsupported by the native backend",
            )),
            Operation::Time { .. } | Operation::Variant { .. } | Operation::Changed(..) => Some((
                "N007",
                "expression requires the native publication or host runtime",
            )),
            _ => None,
        };
        if let Some((code, message)) = feature {
            errors.push(Diagnostic::new(code, value.span, message));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.finish())
    }
}
