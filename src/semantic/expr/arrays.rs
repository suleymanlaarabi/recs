//! Array literals, comprehensions and indexing.
use super::*;

impl Checker<'_, '_> {
    /// `[a, b, c]`. The expected array type gives the element type and length.
    pub(super) fn array_literal(
        &mut self,
        span: Span,
        items: &[ExprId],
        expected: Option<Type>,
    ) -> ValueId {
        let target = match expected {
            Some(Type::Array(id)) => Some(self.hir.arrays[id.index()]),
            _ => None,
        };
        let mut element = target.map(|array| array.element);
        let mut values = Vec::with_capacity(items.len());
        for &item in items {
            let value = self.owned(item, element, true);
            element.get_or_insert(self.get(value).ty);
            values.push(value);
        }
        self.array_value(span, values, element, expected)
    }

    fn array_value(
        &mut self,
        span: Span,
        values: Vec<ValueId>,
        element: Option<Type>,
        expected: Option<Type>,
    ) -> ValueId {
        let element = element.unwrap_or(Type::Error);
        let length = values.len();
        let ty = match expected {
            Some(ty @ Type::Array(id)) => {
                let expected_length = self.hir.arrays[id.index()].length;
                if expected_length as usize != length {
                    self.error(
                        "E305",
                        span,
                        format!("expected {expected_length} items, got {length}"),
                    );
                }
                ty
            }
            _ if length > 65536 => {
                self.error("E347", span, "an array has at most 65536 items");
                Type::Error
            }
            _ => self.array_type(span, element, length as u32, None),
        };
        let operands = self.operands(values);
        self.value(span, ty, Place::Owned, Operation::Array(operands))
    }

    pub(super) fn array_comprehension(
        &mut self,
        span: Span,
        index: Name,
        start: ExprId,
        end: ExprId,
        item: ExprId,
        expected: Option<Type>,
    ) -> ValueId {
        if self.initial != Initial::Const {
            self.error(
                "E347",
                span,
                "an array comprehension requires a constant initializer",
            );
            return self.bad(span);
        }
        let Some(start) = self.array_bound(start) else {
            return self.bad(span);
        };
        let Some(end) = self.array_bound(end) else {
            return self.bad(span);
        };
        let length = end.saturating_sub(start) as usize;
        if !(1..=65536).contains(&length) || length > 1_000_000 - self.array_items {
            self.error(
                "E347",
                span,
                "array comprehension is empty or expands beyond the item limit",
            );
            return self.bad(span);
        }
        self.array_items += length;
        let mut element = match expected {
            Some(Type::Array(id)) => Some(self.hir.arrays[id.index()].element),
            _ => None,
        };
        self.scope.enter();
        let local = self.bind(index, U32, Place::Owned, Origin::Owned);
        self.scope.counters.insert(local);
        let mut values = Vec::with_capacity(length);
        for i in start..end {
            self.array_indices.push((local, i));
            let value = self.owned(item, element, true);
            self.array_indices.pop();
            element.get_or_insert(self.get(value).ty);
            values.push(value);
        }
        self.scope.leave();
        self.array_value(span, values, element, expected)
    }

    fn array_bound(&mut self, expr: ExprId) -> Option<u32> {
        let value = self.owned(expr, Some(U32), false);
        let mut evaluator = crate::semantic::eval::Evaluator::new(
            self.hir.values.len(),
            self.has_constant_functions,
        );
        let bound = evaluator.evaluate(self, value)?;
        match self.hir.constants[bound.index()] {
            Constant::Int(number) => u32::try_from(number).ok(),
            _ => None,
        }
    }

    /// `[value; count]` copies one value into every element.
    pub(super) fn array_repeat(
        &mut self,
        span: Span,
        value: ExprId,
        count: ExprId,
        expected: Option<Type>,
    ) -> ValueId {
        let element = match expected {
            Some(Type::Array(id)) => Some(self.hir.arrays[id.index()].element),
            _ => None,
        };
        let value = self.owned(value, element, true);
        let element = self.get(value).ty;
        let ty = match self.array_dim(count) {
            // `[v; 4]` fills an expected `[T; Enum]` of four variants.
            Some((length, _))
                if expected.is_some_and(|ty| {
                    matches!(ty, Type::Array(id)
                        if self.hir.arrays[id.index()].element == element
                            && self.hir.arrays[id.index()].length == length)
                }) =>
            {
                expected.unwrap()
            }
            Some((length, index)) => self.array_type(span, element, length, index),
            None => Type::Error,
        };
        self.value(span, ty, Place::Owned, Operation::Repeat(value))
    }

    /// `base[index]`. An enum index needs no check. A constant integer index
    /// is checked here, and any other integer index at run time.
    pub(super) fn index_value(
        &mut self,
        span: Span,
        base: ValueId,
        index: impl FnOnce(&mut Self, Option<Type>) -> ValueId,
    ) -> ValueId {
        self.readable(base);
        let input = self.get(base);
        if let Type::Buffer(id) = input.ty {
            let element = self.hir.arrays[id.index()].element;
            let place = input.place;
            if !self.stored_buffer(base) {
                return self.bad(span);
            }
            let index = index(self, Some(U32));
            let key = self.get(index);
            self.require(key.span, key.ty, U32);
            return self.value(
                span,
                element,
                place,
                Operation::Index {
                    base,
                    index,
                    checked: true,
                },
            );
        }
        if let Type::Simd { lanes } = input.ty {
            let place = input.place;
            let index = index(self, None);
            let key = self.get(index);
            let mut checked = false;
            match key.ty {
                Type::Int { signed, bits } => {
                    if let Operation::Literal(Constant::Int(value)) = key.operation {
                        if !(0..i128::from(lanes)).contains(&value) {
                            self.error(
                                "E347",
                                key.span,
                                format!("lane index {value} is out of bounds for f32x{lanes}"),
                            );
                        }
                    } else {
                        checked = signed || bits >= 32 || (1u64 << bits) > u64::from(lanes);
                    }
                }
                Type::Error => {}
                _ => {
                    self.error("E305", key.span, "SIMD lane index needs an integer");
                }
            }
            return self.value(
                span,
                Type::Float { bits: 32 },
                place,
                Operation::Index {
                    base,
                    index,
                    checked,
                },
            );
        }
        let Type::Array(id) = input.ty else {
            if input.ty != Type::Error {
                let label = self.type_label(input.ty).into_owned();
                self.error("E305", input.span, format!("cannot index {label}"));
            }
            return self.bad(span);
        };
        let place = input.place;
        let array = self.hir.arrays[id.index()];
        let index = index(self, array.index.map(Type::Enum));
        let key = self.get(index);
        let mut checked = false;
        match key.ty {
            Type::Int { signed, bits } if array.index.is_none() => {
                if let Operation::Literal(Constant::Int(value)) = key.operation {
                    if !(0..i128::from(array.length)).contains(&value) {
                        self.error(
                            "E347",
                            key.span,
                            format!("index {value} is out of bounds for length {}", array.length),
                        );
                    }
                } else {
                    // A narrow unsigned index can be proved by its type.
                    checked = signed || bits >= 32 || (1u64 << bits) > u64::from(array.length);
                }
            }
            Type::Enum(index) if array.index == Some(index) => {}
            Type::Error => {}
            // The expected enum type already reported a wrong index.
            _ if array.index.is_some() => {}
            _ => {
                let label = self.type_label(Type::Array(id)).into_owned();
                self.error("E305", key.span, format!("{label} needs an integer index"));
            }
        }
        let place = match place {
            Place::Addressable {
                mutable,
                alias: true,
            } if !matches!(array.element, Type::Record(_) | Type::Array(_)) => Place::Addressable {
                mutable,
                alias: false,
            },
            other => other,
        };
        self.value(
            span,
            array.element,
            place,
            Operation::Index {
                base,
                index,
                checked,
            },
        )
    }
}
