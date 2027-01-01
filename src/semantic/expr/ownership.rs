//! Which values can be read, written, moved or evaluated twice.
use super::*;

impl Checker<'_, '_> {
    pub(in super::super) fn owned(
        &mut self,
        id: ExprId,
        expected: Option<Type>,
        explicit_copy: bool,
    ) -> ValueId {
        let result = self.typed(id, expected);
        self.check_owned(result);
        if explicit_copy {
            return self.pass_value(result);
        }
        result
    }

    pub(in super::super) fn check_owned(&mut self, result: ValueId) {
        let value = self.get(result);
        if matches!(value.ty, Type::Buffer(_)) {
            self.error("E306", value.span, "a buffer cannot be copied or moved");
            return;
        }
        if self.initial != Initial::Const
            && matches!(value.ty, Type::Array(_))
            && self.owns_storage(value.ty)
        {
            self.error(
                "E306",
                value.span,
                "a table of text cannot be copied: read one of its items",
            );
            return;
        }
        match value.place {
            Place::Reference { .. } => self.error(
                "E306",
                value.span,
                "a reference cannot be stored or returned",
            ),
            Place::Optional { .. } => {
                self.error("E306", value.span, "use if let to access an optional value")
            }
            _ => {}
        }
    }

    pub(in super::super) fn readable(&mut self, id: ValueId) {
        let value = self.get(id);
        if matches!(
            value.place,
            Place::Optional { .. } | Place::Reference { .. }
        ) {
            self.diagnostics.push(
                Diagnostic::new("E306", value.span, "expected a present value")
                    .help("the entity may lack it: `if let x = id[Comp] { x.field = ...; }` to write, `id[Comp].field ?? 0` to read"),
            );
        }
    }

    /// Reading a buffer needs an owner that lives through the read.
    pub(super) fn stored_buffer(&mut self, id: ValueId) -> bool {
        let value = self.get(id);
        let stored = value.place != Place::Owned;
        if !stored {
            self.error(
                "E306",
                value.span,
                "this value ends before its buffer is read: bind it with let first",
            );
        }
        stored
    }

    /// A value held by a local that the body of the parallel loop declares:
    /// each iteration has its own, so its buffers change freely.
    pub(in super::super) fn of_iteration(&self, mut id: ValueId) -> bool {
        loop {
            match self.hir.values[id.index()].operation {
                Operation::Field(base, _) | Operation::Index { base, .. } => id = base,
                Operation::Local(local) => return self.own_local(local),
                _ => return false,
            }
        }
    }

    /// Declared since the parallel loop began, and not a view of something else.
    pub(in super::super) fn own_local(&self, local: LocalId) -> bool {
        let slot = &self.hir.locals[local.index()];
        local.index() >= self.parallel_local_floor
            && matches!(slot.origin, Origin::Owned)
            && !matches!(slot.place, Place::Addressable { alias: true, .. })
    }

    pub(in super::super) fn writable(&mut self, id: ValueId) {
        let value = self.get(id);
        if value.ty != Type::Error
            && (matches!(value.ty, Type::Buffer(_))
                || !matches!(value.place, Place::Addressable { mutable: true, .. }))
        {
            self.error("E306", value.span, "expected a mutable place");
            return;
        }
        if self.parallel_depth > 0 && value.ty != Type::Error {
            let span = value.span;
            let mut cur = id;
            let mut indexed_buffer = false;
            let mut own_element = false;
            loop {
                match self.hir.values[cur.index()].operation {
                    Operation::Field(base, _) => cur = base,
                    Operation::Index { base, index, .. } => {
                        if matches!(self.hir.values[base.index()].ty, Type::Buffer(_)) {
                            indexed_buffer = true;
                            own_element = matches!(self.hir.values[index.index()].operation,
                                Operation::Local(local) if Some(local) == self.parallel_index);
                        }
                        cur = base;
                    }
                    Operation::Local(local) => {
                        if local.index() < self.parallel_local_floor && !own_element {
                            self.error(
                                "E315",
                                span,
                                if indexed_buffer {
                                    "a parallel for loop writes a component buffer only at its own index"
                                } else {
                                    "cannot mutate an outer local variable inside a parallel for loop"
                                },
                            );
                        }
                        break;
                    }
                    Operation::Global(_) => {
                        if !indexed_buffer {
                            self.error(
                                "E315",
                                span,
                                "cannot mutate a non-indexed global inside a parallel for loop",
                            );
                        }
                        break;
                    }
                    _ => {
                        self.error(
                            "E315",
                            span,
                            "cannot mutate this place inside a parallel for loop",
                        );
                        break;
                    }
                }
            }
        }
    }

    pub(in super::super) fn owns_storage(&self, ty: Type) -> bool {
        match ty {
            Type::String | Type::Buffer(_) => true,
            Type::Array(id) => self.owns_storage(self.hir.arrays[id.index()].element),
            Type::Record(owner) => self.hir.declarations[owner.index()]
                .fields
                .clone()
                .any(|field| self.owns_storage(self.hir.fields[field as usize].ty)),
            _ => false,
        }
    }

    /// The type of a path of variables, fields and elements, without effects.
    /// `remove` is a command on an entity and a method of a buffer.
    pub(in super::super) fn place_type(&self, id: ExprId) -> Option<Type> {
        match self.ast.expression(id).kind {
            Expr::Group(inner) => self.place_type(inner),
            Expr::Name(name) => match self.scope.get(name.symbol) {
                Some(local) => match self.scope.elements.get(&local) {
                    Some(&(base, _)) => match self.get(base).ty {
                        Type::Buffer(id) | Type::Array(id) => {
                            Some(self.hir.arrays[id.index()].element)
                        }
                        _ => None,
                    },
                    None => Some(self.hir.locals[local.index()].ty),
                },
                None => self
                    .find(name)
                    .filter(|&id| matches!(self.ast.declaration(id).kind, Decl::Global { .. }))
                    .and_then(|id| self.hir.declarations[id.index()].result),
            },
            Expr::Member { base, field } => {
                let Some(Type::Record(owner)) = self.place_type(base) else {
                    return None;
                };
                let &index = self.members.get(&(owner, field.symbol))?;
                Some(self.hir.fields[index as usize].ty)
            }
            Expr::Index { base, .. } => match self.place_type(base)? {
                Type::Buffer(id) | Type::Array(id) => Some(self.hir.arrays[id.index()].element),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether a loop can name this place again for each of its elements:
    /// nothing in its path can change meanwhile.
    pub(in super::super) fn repeatable(&self, id: ValueId) -> bool {
        match self.get(id).operation {
            Operation::Global(_) | Operation::Local(_) => true,
            Operation::Field(base, _) => self.repeatable(base),
            Operation::Index { base, index, .. } => {
                self.repeatable(base)
                    && match self.get(index).operation {
                        Operation::Literal(_) => true,
                        Operation::Local(local) => matches!(
                            self.hir.locals[local.index()].place,
                            Place::Addressable { mutable: false, .. }
                        ),
                        _ => false,
                    }
            }
            _ => false,
        }
    }

    /// The same place in a new expression.
    pub(in super::super) fn repeated(&mut self, id: ValueId) -> ValueId {
        let mut value = self.get(id).clone();
        value.operation = match value.operation {
            Operation::Field(base, field) => Operation::Field(self.repeated(base), field),
            Operation::Index {
                base,
                index,
                checked,
            } => Operation::Index {
                base: self.repeated(base),
                index: self.repeated(index),
                checked,
            },
            other => other,
        };
        let id = ValueId(self.hir.values.len() as u32);
        self.hir.values.push(value);
        id
    }

    pub(super) fn same_place(&self, a: ValueId, b: ValueId) -> bool {
        match (&self.get(a).operation, &self.get(b).operation) {
            (Operation::Global(a), Operation::Global(b)) => a == b,
            (Operation::Local(a), Operation::Local(b)) => a == b,
            (&Operation::Field(a, f), &Operation::Field(b, g)) => f == g && self.same_place(a, b),
            (
                &Operation::Index {
                    base: a, index: i, ..
                },
                &Operation::Index {
                    base: b, index: j, ..
                },
            ) => self.same_place(a, b) && self.same_place(i, j),
            _ => false,
        }
    }
}
