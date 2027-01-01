//! Record values, their defaults and `..rest`.
use super::*;

impl Checker<'_, '_> {
    /// The empty value of a type.
    pub(super) fn zero(&mut self, span: Span, ty: Type) -> ValueId {
        let operation = match ty {
            Type::Bool => Operation::Literal(Constant::Bool(false)),
            Type::Float { bits: 32 } => Operation::Literal(Constant::F32(0.0)),
            Type::Float { .. } => Operation::Literal(Constant::F64(0.0)),
            Type::Duration => Operation::Literal(Constant::Duration(0)),
            Type::Int { .. } | Type::Enum(_) | Type::Entity => Operation::Literal(Constant::Int(0)),
            Type::Record(owner) => {
                let fields = self.hir.declarations[owner.index()].fields.clone();
                let values: Vec<_> = fields
                    .map(|index| {
                        let ty = self.hir.fields[index as usize].ty;
                        (FieldId(index), self.zero(span, ty))
                    })
                    .collect();
                let start = self.hir.record_fields.len() as u32;
                self.hir.record_fields.extend(values);
                Operation::Record(start..self.hir.record_fields.len() as u32)
            }
            Type::Array(id) => {
                let element = self.hir.arrays[id.index()].element;
                Operation::Repeat(self.zero(span, element))
            }
            _ => {
                let label = self.type_label(ty).into_owned();
                self.error("E304", span, format!("a variant cannot hold {label}"));
                return self.bad(span);
            }
        };
        self.value(span, ty, Place::Owned, operation)
    }

    pub(in super::super) fn record(
        &mut self,
        span: Span,
        owner: DeclId,
        fields: &[ValueField],
    ) -> ValueId {
        if matches!(self.ast.declaration(owner).kind, Decl::Projection { .. }) {
            self.error(
                "E305",
                span,
                "projection values cannot be constructed directly",
            );
            return self.bad(span);
        }
        let values = self.record_values(span, owner, fields);
        let start = self.hir.record_fields.len() as u32;
        self.hir.record_fields.extend(values);
        let op = Operation::Record(start..self.hir.record_fields.len() as u32);
        self.value(span, Type::Record(owner), Place::Owned, op)
    }

    /// The value of each field, those that are written first.
    pub(in super::super) fn record_values(
        &mut self,
        span: Span,
        owner: DeclId,
        fields: &[ValueField],
    ) -> Vec<(FieldId, ValueId)> {
        let range = self.hir.declarations[owner.index()].fields.clone();
        let mut initialized = vec![false; range.len()];
        let mut values = Vec::with_capacity(range.len());
        let (rest, fields) = match fields.split_first() {
            Some((first, others)) if first.name.is_some_and(|name| self.spelling(name) == "..") => {
                (self.rest_of(owner, first.value), others)
            }
            _ => (None, fields),
        };
        let named = fields.first().is_some_and(|field| field.name.is_some());
        for (position, field) in fields.iter().enumerate() {
            let field_span = self.ast.expression(field.value).span;
            if named != field.name.is_some() {
                self.error("E313", field_span, "cannot mix positional and named fields");
                continue;
            }
            let index = if let Some(name) = field.name {
                self.members.get(&(owner, name.symbol)).copied()
            } else {
                range.clone().nth(position)
            };
            let Some(index) = index else {
                self.error(
                    "E308",
                    field.name.map_or(field_span, |name| name.span),
                    "unknown or excess initializer field",
                );
                continue;
            };
            let slot = &mut initialized[(index - range.start) as usize];
            if std::mem::replace(slot, true) {
                let previous = values
                    .iter()
                    .find(|&&(id, _)| id == FieldId(index))
                    .unwrap()
                    .1;
                self.duplicate(
                    field.name.map_or(field_span, |name| name.span),
                    self.get(previous).span,
                );
                continue;
            }
            let value = self.owned(field.value, Some(self.hir.fields[index as usize].ty), true);
            values.push((FieldId(index), value));
        }
        for (index, supplied) in range.zip(initialized) {
            if supplied {
                continue;
            }
            if let Some((source, copied)) = rest {
                let value = self.rest_field(span, source, copied, FieldId(index));
                values.push((FieldId(index), value));
                continue;
            }
            // The same value fills both fields, computed once.
            if let Some(&from) = self.mirrors.get(&index)
                && self.plain_buffer_element(self.hir.fields[index as usize].ty)
                && let Some(&(_, value)) = values.iter().find(|&&(id, _)| id == FieldId(from))
                && !matches!(self.get(value).operation, Operation::Default(_))
            {
                values.push((FieldId(index), value));
                continue;
            }
            if let Some(&from) = self.mirrors.get(&index)
                && let Some(given) = self.given(owner, from, named, fields)
            {
                if !self.repeats(given) {
                    self.diagnostics.push(
                        Diagnostic::new(
                            "E313",
                            self.ast.expression(given).span,
                            "another field takes this value too, and a call runs once",
                        )
                        .help("name the result with let first, or write both fields"),
                    );
                    continue;
                }
                let value = self.owned(given, Some(self.hir.fields[index as usize].ty), true);
                values.push((FieldId(index), value));
                continue;
            }
            let field = &self.hir.fields[index as usize];
            if !field.has_default {
                // The field that it follows is the one to write.
                if self.mirrors.contains_key(&index) {
                    continue;
                }
                self.diagnostics.push(
                    Diagnostic::new("E313", span, "missing initializer field")
                        .note(field.span, "field declared here"),
                );
                continue;
            }
            if matches!(
                self.initial,
                Initial::Runtime | Initial::Function | Initial::Surface
            ) {
                self.runtime_defaults.push(FieldId(index));
            }
            let value = self.value(
                span,
                field.ty,
                Place::Owned,
                Operation::Default(FieldId(index)),
            );
            values.push((FieldId(index), value));
        }
        values
    }

    /// What a record gives to a field.
    pub(super) fn given(
        &self,
        owner: DeclId,
        mut field: u32,
        named: bool,
        fields: &[ValueField],
    ) -> Option<ExprId> {
        let first = self.hir.declarations[owner.index()].fields.start;
        loop {
            let value = if named {
                fields.iter().find(|given| {
                    given
                        .name
                        .is_some_and(|name| self.members.get(&(owner, name.symbol)) == Some(&field))
                })
            } else {
                fields.get((field - first) as usize)
            };
            match value {
                Some(value) => return Some(value.value),
                None => field = *self.mirrors.get(&field)?,
            }
        }
    }

    /// Whether reading an expression twice is the same as reading it once.
    pub(super) fn repeats(&self, id: ExprId) -> bool {
        match self.ast.expression(id).kind {
            Expr::Group(value)
            | Expr::Unary { arg: value, .. }
            | Expr::Cast { value, .. }
            | Expr::Member { base: value, .. } => self.repeats(value),
            Expr::Binary { left, right, .. }
            | Expr::Index {
                base: left,
                index: right,
            } => self.repeats(left) && self.repeats(right),
            Expr::Access { base, .. } => self.repeats(base),
            Expr::Array(items) => self.ast.args(items).iter().all(|&item| self.repeats(item)),
            Expr::Record { fields, .. } => self
                .ast
                .values(fields)
                .iter()
                .all(|field| self.repeats(field.value)),
            Expr::Call { callee, args } => {
                let pure = matches!(self.ast.expression(callee).kind, Expr::Name(name) if match self.find(name) {
                    Some(id) => matches!(self.ast.declaration(id).kind, Decl::Function { constant: true, .. }),
                    None => !matches!(self.spelling(name), "print" | "println"),
                });
                pure && self.ast.args(args).iter().all(|&item| self.repeats(item))
            }
            Expr::Name(_) | Expr::Number(_) | Expr::Bool(_) => true,
            _ => false,
        }
    }

    /// The value whose fields complete `{..value, field: x}`, and whether it is
    /// written `copy(value)`.
    fn rest_of(&mut self, owner: DeclId, value: ExprId) -> Option<(ExprId, bool)> {
        let (source, copied) = match self.ast.expression(value).kind {
            Expr::Call { callee, args }
                if matches!(self.ast.expression(callee).kind, Expr::Name(name) if self.spelling(name) == "copy")
                    && self.ast.args(args).len() == 1 =>
            {
                (self.ast.args(args)[0], true)
            }
            _ => (value, false),
        };
        let span = self.ast.expression(source).span;
        if !self.pure_place(source) {
            self.diagnostics.push(
                Diagnostic::new(
                    "E305",
                    span,
                    ".. takes a variable, a constant or one of its fields",
                )
                .help("name the value first: let base = ...;"),
            );
            return None;
        }
        let known = self.expression(source, None);
        self.readable(known);
        let ty = self.get(known).ty;
        self.require(span, ty, Type::Record(owner));
        (ty == Type::Record(owner)).then_some((source, copied))
    }

    /// Reads one field that `{..value}` completes. Only the fields that the
    /// initializer leaves out are read.
    fn rest_field(&mut self, span: Span, source: ExprId, copied: bool, field: FieldId) -> ValueId {
        let base = self.expression(source, None);
        let ty = self.hir.fields[field.0 as usize].ty;
        let place = self.get(base).place;
        let value = self.value(span, ty, place, Operation::Field(base, field));
        self.check_owned(value);
        if copied || self.constant_place(value) {
            let operands = self.operands([value]);
            return self.value(
                span,
                ty,
                Place::Owned,
                Operation::Builtin(Builtin::Copy, operands),
            );
        }
        self.pass_value(value)
    }
}
