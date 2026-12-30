//! Virtual components, computed from a query.
use super::*;

impl Checker<'_, '_> {
    // Query signatures are independent of the computed field types.
    pub(super) fn collect_projections(&mut self) {
        for (id, node) in self.ast.declarations() {
            if let Decl::Projection { query, .. } = node.kind {
                let (query, names) = self.query_with_names(self.ast.terms(query), true);
                self.scope.enter();
                let (locals, _) = self.bind_query(query, names.iter().copied());
                self.scope.leave();
                self.hir.declarations[id.index()].query = Some(query);
                self.hir.declarations[id.index()].row_locals = locals;
                self.projection_names.insert(id, names);
            }
        }
    }

    pub(super) fn install_projection(&mut self, id: DeclId) {
        self.projection = Some(id);
        let range = self.hir.declarations[id.index()].row_locals.clone();
        for (index, slot) in range.enumerate() {
            let local = self.hir.local_lists[slot as usize];
            self.install(self.projection_names[&id][index], local);
        }
    }

    pub(super) fn resolve_projection_field(&mut self, field: FieldId) {
        if self.hir.fields[field.index()].projection_value.is_some() {
            return;
        }
        let descriptor = &self.hir.fields[field.index()];
        let Some(expr) = self.projection_exprs[field.index()] else {
            return;
        };
        let owner = descriptor.owner;
        if self.projection_stack.contains(&field) {
            let mut diagnostic =
                Diagnostic::new("E312", descriptor.span, "cyclic projection field type");
            for &parent in self.projection_stack.iter().rev().take(8) {
                diagnostic = diagnostic.note(
                    self.hir.fields[parent.index()].span,
                    "type depends on this field",
                );
                if parent == field {
                    break;
                }
            }
            self.diagnostics.push(diagnostic);
            return;
        }
        if self.active.len() + self.projection_stack.len() >= 64 {
            self.error(
                "E315",
                descriptor.span,
                "type dependency nesting limit exceeded",
            );
            return;
        }
        self.projection_stack.push(field);
        let value = if self.projection == Some(owner) {
            self.owned(expr, None, true)
        } else {
            self.in_declaration_scope(|checker| {
                checker.install_projection(owner);
                checker.owned(expr, None, true)
            })
        };
        self.projection_stack.pop();
        let ty = self.get(value).ty;
        let descriptor = &mut self.hir.fields[field.index()];
        descriptor.ty = ty;
        descriptor.projection_value = Some(value);
    }
}
