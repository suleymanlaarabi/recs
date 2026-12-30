//! Rejects valid programs that native code does not support yet.
use crate::ir::{AccessRoot, DeclarationKind as Decl, Hir, Operation};
use crate::source::{Diagnostic, Diagnostics};
use crate::syntax::ast::DeclId;

pub(super) fn check(hir: &Hir) -> Result<(), Vec<Diagnostic>> {
    let mut errors = Diagnostics::default();
    let mut subscriptions = hir.analysis.subscriptions.iter().peekable();
    for (index, decl) in hir.declarations.iter().enumerate() {
        let id = DeclId::from_index(index);
        while subscriptions.peek().is_some_and(|sub| sub.consumer == id) {
            let sub = subscriptions.next().unwrap();
            let path = &hir.analysis.accesses[sub.access.index()];
            if decl.query.is_some() {
                let mut source = sub.site;
                while let Operation::Field(base, _) = hir.values[source.index()].operation {
                    source = base;
                }
                if !matches!(
                    hir.values[source.index()].operation,
                    Operation::Local(_) | Operation::Global(_)
                ) {
                    errors.push(Diagnostic::new(
                        "N002",
                        hir.values[sub.site.index()].span,
                        "native row reactions require bound change sources",
                    ));
                }
            } else if !matches!(path.root, AccessRoot::Global(source)
                if matches!(hir.declaration_info[source.index()].kind, Decl::Global { .. } | Decl::Derive | Decl::Entity))
            {
                errors.push(Diagnostic::new(
                    "N014",
                    hir.values[sub.site.index()].span,
                    "native reactions require global or derived change sources",
                ));
            }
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
