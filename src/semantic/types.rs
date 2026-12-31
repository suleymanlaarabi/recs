//! Resolves type names, arrays and buffers.
use super::*;

/// Native types whose literals are paths to embedded files.
pub(super) fn asset(name: &str) -> Option<Type> {
    Some(match name {
        "AudioClip" => Type::AudioClip,
        "AvatarModel" => Type::AvatarModel,
        "AnimationClip" => Type::AnimationClip,
        "MeshFile" => Type::MeshFile,
        "Texture" => Type::Texture,
        _ => return None,
    })
}

pub(super) fn primitive(name: &str) -> Option<Type> {
    Some(match name {
        "bool" => Type::Bool,
        "string" => Type::String,
        "duration" => Type::Duration,
        "entity" => Type::Entity,
        "unit" => Type::Unit,
        "f32" => Type::Float { bits: 32 },
        "f64" => F64,
        "f32x4" => Type::Simd { lanes: 4 },
        "f32x8" => Type::Simd { lanes: 8 },
        "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" => Type::Int {
            signed: name.starts_with('i'),
            bits: name[1..].parse().unwrap(),
        },
        _ => return None,
    })
}

impl Checker<'_, '_> {
    /// The enum that a name stands for as a value, also when entities have it.
    pub(super) fn enum_named(&self, name: Name) -> Option<DeclId> {
        let value = (self.ast.enum_values.iter()).find(|(of, _)| *of == name.symbol);
        let id = self.symbols[value.map_or(name.symbol, |&(_, value)| value).index()]?;
        matches!(self.ast.declaration(id).kind, Decl::Enum { .. }).then_some(id)
    }

    /// The value that a component made of an enum without fields holds.
    pub(super) fn enum_value(&self, component: DeclId) -> Option<DeclId> {
        let name = decl_name(self.ast.declaration(component).kind)?.symbol;
        let (_, value) = (self.ast.enum_values.iter()).find(|(of, _)| *of == name)?;
        self.symbols[value.index()]
    }

    pub(super) fn type_name(&mut self, name: Name) -> Type {
        if self.ast.engine.is_some()
            && let Some(ty) = asset(self.spelling(name))
        {
            return ty;
        }
        if let Some(ty) = primitive(self.spelling(name)) {
            return ty;
        }
        if let Some(id) = self.enum_named(name) {
            return Type::Enum(id);
        }
        self.expect_decl(name, "a value type", |decl| {
            matches!(
                decl,
                Decl::Struct { .. }
                    | Decl::Event { .. }
                    | Decl::Relation { .. }
                    | Decl::Projection { .. }
            )
        })
        .map_or(Type::Error, Type::Record)
    }

    /// The declared type of a constant, which can be a table of text.
    pub(super) fn constant_type(&mut self, ty: TypeRef) -> Type {
        let initial = std::mem::replace(&mut self.initial, Initial::Const);
        let ty = self.type_ref(ty, false);
        self.initial = initial;
        ty
    }

    pub(super) fn type_ref(&mut self, ty: TypeRef, allow_reference: bool) -> Type {
        if ty.buffer {
            if !allow_reference || matches!(ty.mode, PassMode::Value) {
                self.error(
                    "E304",
                    ty.span,
                    "Buffer is only allowed on a mutable variable, a struct field or a borrowed parameter",
                );
                return Type::Error;
            }
            let element = self.value_type_ref(ty, true);
            return self.plain_buffer(ty.span, element);
        }
        self.value_type_ref(ty, allow_reference)
    }

    pub(super) fn value_type_ref(&mut self, ty: TypeRef, allow_reference: bool) -> Type {
        if !allow_reference && !matches!(ty.mode, PassMode::Value) {
            self.error(
                "E304",
                ty.span,
                "references are allowed only in parameter types",
            );
        }
        let mut result = self.type_name(ty.name);
        for &dim in self.ast.args(ty.dims) {
            let Some((length, index)) = self.array_dim(dim) else {
                result = Type::Error;
                continue;
            };
            result = self.array_type(ty.span, result, length, index);
        }
        result
    }

    /// A buffer of elements that are already declared.
    pub(super) fn plain_buffer(&mut self, span: Span, element: Type) -> Type {
        if element != Type::Error && !self.plain_buffer_element(element) {
            self.error(
                "E304",
                span,
                "buffer elements must have a fixed layout without owned values",
            );
            return Type::Error;
        }
        self.buffer_type(span, element)
    }

    pub(super) fn buffer_type(&mut self, span: Span, element: Type) -> Type {
        match self.array_type(span, element, 1, None) {
            Type::Array(shape) => Type::Buffer(shape),
            _ => Type::Error,
        }
    }

    pub(super) fn plain_buffer_element(&self, ty: Type) -> bool {
        let mut pending = vec![ty];
        let mut records = std::collections::HashSet::new();
        while let Some(ty) = pending.pop() {
            match ty {
                Type::Unit | Type::String | Type::Buffer(_) | Type::Error => return false,
                Type::Array(id) => pending.push(self.hir.arrays[id.index()].element),
                Type::Record(id) if records.insert(id) => {
                    let fields = self.hir.declarations[id.index()].fields.clone();
                    pending.extend(
                        self.hir.fields[fields.start as usize..fields.end as usize]
                            .iter()
                            .map(|f| f.ty),
                    );
                }
                _ => {}
            }
        }
        true
    }

    /// The value of an integer constant. Array types are resolved before the
    /// constants are prepared, so the constant is evaluated on demand.
    fn constant_int(&mut self, id: DeclId) -> Option<i128> {
        if self.hir.declarations[id.index()].initial_value.is_none() {
            self.resolve_constant(id);
            let value = self.hir.declarations[id.index()].value?;
            let mut evaluator =
                eval::Evaluator::new(self.hir.values.len(), self.has_constant_functions);
            self.hir.declarations[id.index()].initial_value = evaluator.evaluate(self, value);
        }
        let value = self.hir.declarations[id.index()].initial_value?;
        match self.hir.constants[value.index()] {
            Constant::Int(value) => Some(value),
            _ => None,
        }
    }

    /// An array length: an integer literal, an integer constant or an enum.
    pub(super) fn array_dim(&mut self, dim: ExprId) -> Option<(u32, Option<DeclId>)> {
        let node = *self.ast.expression(dim);
        let length = match node.kind {
            Expr::Name(name) => match self.enum_named(name).or_else(|| self.find(name)) {
                Some(id) if matches!(self.ast.declaration(id).kind, Decl::Enum { .. }) => {
                    let count = self.hir.declarations[id.index()].variants.len();
                    return Some((count as u32, Some(id)));
                }
                Some(id)
                    if matches!(
                        self.ast.declaration(id).kind,
                        Decl::Global { mutable: false, .. }
                    ) =>
                {
                    self.constant_int(id)
                }
                _ => None,
            },
            Expr::Number(number) => crate::syntax::engine::literal_text(self.source, node.span)
                .and_then(|text| {
                    numeric::literal(
                        text,
                        number,
                        Type::Int {
                            signed: false,
                            bits: 32,
                        },
                        false,
                    )
                })
                .and_then(|value| match value {
                    Constant::Int(value) => Some(value),
                    _ => None,
                }),
            _ => None,
        };
        match length {
            Some(length @ 1..=65536) => Some((length as u32, None)),
            _ => {
                self.error(
                    "E347",
                    node.span,
                    "an array length is an integer from 1 to 65536 or an enum",
                );
                None
            }
        }
    }

    /// Intern an array type. Elements are plain data, so arrays copy by value.
    /// Only a constant can be a table of text: nobody writes or frees it.
    pub(super) fn array_type(
        &mut self,
        span: Span,
        element: Type,
        length: u32,
        index: Option<DeclId>,
    ) -> Type {
        if element == Type::Error {
            return Type::Error;
        }
        if self.owns_storage(element)
            && (self.initial != Initial::Const || self.hir.owns_buffer(element))
        {
            self.diagnostics.push(
                Diagnostic::new(
                    "E347",
                    span,
                    "array and buffer elements cannot own a string or a buffer",
                )
                .help("a table of text must be a const"),
            );
            return Type::Error;
        }
        let key = ArrayType {
            element,
            length,
            index,
        };
        if let Some(&id) = self.array_ids.get(&key) {
            return Type::Array(id);
        }
        let id = ArrayId(self.hir.arrays.len() as u32);
        self.hir.arrays.push(key);
        self.array_ids.insert(key, id);
        Type::Array(id)
    }

    pub(super) fn type_label(&self, ty: Type) -> std::borrow::Cow<'_, str> {
        match ty {
            Type::Unit => "unit".into(),
            Type::Bool => "bool".into(),
            Type::String => "string".into(),
            Type::AudioClip => "AudioClip".into(),
            Type::AvatarModel => "AvatarModel".into(),
            Type::AnimationClip => "AnimationClip".into(),
            Type::MeshFile => "MeshFile".into(),
            Type::Texture => "Texture".into(),
            Type::Duration => "duration".into(),
            Type::Entity => "entity".into(),
            Type::Int { signed, bits } => {
                format!("{}{bits}", if signed { 'i' } else { 'u' }).into()
            }
            Type::Float { bits } => format!("f{bits}").into(),
            Type::Simd { lanes } => format!("f32x{lanes}").into(),
            Type::Record(id) | Type::Enum(id) => self
                .spelling(decl_name(self.ast.declaration(id).kind).unwrap())
                .into(),
            Type::Buffer(id) => format!(
                "Buffer<{}>",
                self.type_label(self.hir.arrays[id.index()].element)
            )
            .into(),
            Type::Array(id) => {
                let array = self.hir.arrays[id.index()];
                let element = self.type_label(array.element);
                match array.index {
                    Some(index) => format!("[{element}; {}]", self.type_label(Type::Enum(index))),
                    None => format!("[{element}; {}]", array.length),
                }
                .into()
            }
            Type::Error => "<invalid type>".into(),
        }
    }
}
