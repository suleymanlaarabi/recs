use crate::ir::{AccessRoot, DeclarationKind as Decl, Hir};
use crate::source::{Diagnostic, Diagnostics};
use crate::syntax::ast::DeclId;

pub(super) fn check(hir: &Hir) -> Result<(), Vec<Diagnostic>> {
    let mut errors = Diagnostics::default();
    let mut subscriptions = hir.analysis.subscriptions.iter().peekable();
    for (index, (info, decl)) in hir
        .declaration_info
        .iter()
        .zip(&hir.declarations)
        .enumerate()
    {
        let id = DeclId::from_index(index);
        while subscriptions.peek().is_some_and(|sub| sub.consumer == id) {
            let sub = subscriptions.next().unwrap();
            let path = &hir.analysis.accesses[sub.access.index()];
            if decl.query.is_some() {
                errors.push(Diagnostic::new(
                    "N002",
                    hir.values[sub.site.index()].span,
                    "native per-entity reactions are unsupported",
                ));
            } else if !matches!(path.root, AccessRoot::Global(source)
                if matches!(hir.declaration_info[source.index()].kind, Decl::Global { .. } | Decl::Derive))
            {
                errors.push(Diagnostic::new(
                    "N014",
                    hir.values[sub.site.index()].span,
                    "native reactions require global or derived change sources",
                ));
            }
        }
        let unsupported = match info.kind {
            Decl::Projection => Some((
                "N004",
                "declaration requires a later native implementation phase",
            )),
            _ => None,
        };
        if let Some((code, message)) = unsupported {
            errors.push(Diagnostic::new(code, info.span, message));
        }
        if errors.is_saturated() {
            break;
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.finish())
    }
}
