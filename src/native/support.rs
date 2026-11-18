use crate::ir::{DeclarationKind as Decl, Flow, Hir, Operation, Phase};
use crate::source::{Diagnostic, Diagnostics};
use crate::syntax::ast::PassMode;

pub(super) fn check(hir: &Hir) -> Result<(), Vec<Diagnostic>> {
    let mut errors = Diagnostics::default();
    for (info, decl) in hir.declaration_info.iter().zip(&hir.declarations) {
        let unsupported = match info.kind {
            Decl::Component | Decl::Global { .. } | Decl::Function => None,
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
            Decl::Entity | Decl::Prefab | Decl::Tag | Decl::Query => Some((
                "N003",
                "static world and query declarations require native ECS storage",
            )),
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
        for index in decl.parameters.clone() {
            let parameter = hir.locals[index as usize];
            if matches!(
                parameter.origin,
                crate::ir::Origin::Parameter(PassMode::Shared | PassMode::Exclusive)
            ) {
                errors.push(
                    Diagnostic::new(
                        "N005",
                        parameter.span,
                        "reference parameters require native loan lowering",
                    )
                    .note(info.span, "function declared here"),
                );
            }
        }
        if errors.is_saturated() {
            break;
        }
    }
    for node in &hir.flows {
        if errors.is_saturated() {
            break;
        }
        let feature = match node.kind {
            Flow::Present { .. } | Flow::QueryStart { .. } => Some((
                "N006",
                "optional bindings and queries require native ECS storage",
            )),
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
            Operation::Access(..) => Some(("N006", "entity access requires native ECS storage")),
            Operation::Unary(
                crate::syntax::ast::Unary::Borrow | crate::syntax::ast::Unary::BorrowMut,
                _,
            ) => Some(("N005", "borrows require native loan lowering")),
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
