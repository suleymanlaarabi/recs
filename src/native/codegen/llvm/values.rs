//! LLVM types and constants of the types of the language.
use super::*;

impl Object {
    pub(super) fn bytes(&self, text: &[u8]) -> Value {
        let mut strings = self.strings.borrow_mut();
        if let Some(&v) = strings.get(text) {
            return v;
        }
        unsafe {
            let bytes =
                LLVMConstStringInContext2(self.context, text.as_ptr().cast(), text.len(), 0);
            let global = LLVMAddGlobal(self.module, LLVMTypeOf(bytes), EMPTY);
            LLVMSetInitializer(global, bytes);
            LLVMSetGlobalConstant(global, 1);
            LLVMSetLinkage(global, LLVMLinkage::LLVMPrivateLinkage);
            LLVMSetUnnamedAddress(global, llvm_sys::LLVMUnnamedAddr::LLVMGlobalUnnamedAddr);
            strings.insert(text.to_vec(), global);
            global
        }
    }

    pub(super) fn value_type(&self, ty: Type) -> Result<LLVMTypeRef> {
        match ty {
            Type::Record(id) => Ok(self.records[id.index()]),
            Type::Array(id) => Ok(self.arrays[id.index()]),
            Type::Entity => Ok(self.int(64)),
            _ => self.scalar(ty),
        }
    }

    pub(super) fn storage_type(&self, ty: Type) -> Result<LLVMTypeRef> {
        if ty == Type::Bool {
            Ok(self.int(8))
        } else {
            self.value_type(ty)
        }
    }

    pub(super) fn constant(&self, m: &Module<'_>, ty: Type, constant: &Constant) -> Result<Value> {
        let field = |i: u32, ty: Type| {
            let item = &m.constants[m.constant_fields[i as usize].index()];
            if let Constant::Bool(flag) = item {
                return Ok(self.number(8, (*flag).into()));
            }
            self.constant(m, ty, item)
        };
        match constant {
            Constant::EmptyBuffer => Ok(unsafe {
                let ptr = LLVMPointerTypeInContext(self.context, 0);
                let mut fields = [ptr, self.int(32), self.int(32)];
                LLVMConstNull(LLVMStructTypeInContext(
                    self.context,
                    fields.as_mut_ptr(),
                    3,
                    0,
                ))
            }),
            Constant::Entity(id) => Ok(self.number(64, m.world.location(*id).handle())),
            Constant::Record { owner, fields } => {
                let mut values = m.records[owner.index()]
                    .clone()
                    .zip(fields.clone())
                    .map(|(raw, i)| field(i, m.field_types[raw as usize]))
                    .collect::<Result<Vec<_>>>()?;
                if values.is_empty() {
                    values.push(self.number(8, 0));
                }
                Ok(unsafe {
                    LLVMConstNamedStruct(
                        self.records[owner.index()],
                        values.as_mut_ptr(),
                        values.len() as u32,
                    )
                })
            }
            Constant::Array { ty: id, items } => {
                let element = m.layouts.arrays[id.index()].element;
                let mut values = items
                    .clone()
                    .map(|i| field(i, element))
                    .collect::<Result<Vec<_>>>()?;
                Ok(unsafe {
                    LLVMConstArray2(
                        self.storage_type(element)?,
                        values.as_mut_ptr(),
                        values.len() as u64,
                    )
                })
            }
            _ => self.literal(ty, constant),
        }
    }

    pub(super) fn scalar(&self, ty: Type) -> Result<LLVMTypeRef> {
        Ok(match ty {
            Type::Int { bits, .. } => self.int(bits.into()),
            Type::Bool => self.int(1),
            Type::AudioClip
            | Type::AvatarModel
            | Type::AnimationClip
            | Type::MeshFile
            | Type::Texture => self.int(32),
            Type::String => unsafe {
                let ptr = LLVMPointerTypeInContext(self.context, 0);
                LLVMStructTypeInContext(self.context, [ptr, self.int(64), ptr].as_mut_ptr(), 3, 0)
            },
            Type::Float { bits: 32 } => unsafe { LLVMFloatTypeInContext(self.context) },
            Type::Float { bits: 64 } => unsafe { LLVMDoubleTypeInContext(self.context) },
            Type::Simd { lanes } => unsafe {
                LLVMVectorType(LLVMFloatTypeInContext(self.context), u32::from(lanes))
            },
            Type::Unit | Type::Enum(_) => self.int(8),
            Type::Duration => self.int(64),
            _ => return Err(format!("unsupported scalar {ty:?}")),
        })
    }

    pub(super) fn literal(&self, ty: Type, c: &Constant) -> Result<Value> {
        let n = match c {
            Constant::F32(n) => {
                return Ok(unsafe { LLVMConstReal(self.scalar(ty)?, f64::from(*n)) });
            }
            Constant::F64(n) => return Ok(unsafe { LLVMConstReal(self.scalar(ty)?, *n) }),
            Constant::Simd4(lanes) => unsafe {
                let f32_ty = LLVMFloatTypeInContext(self.context);
                let mut vals = lanes.map(|n| LLVMConstReal(f32_ty, f64::from(n)));
                return Ok(LLVMConstVector(vals.as_mut_ptr(), 4));
            },
            Constant::Simd8(lanes) => unsafe {
                let f32_ty = LLVMFloatTypeInContext(self.context);
                let mut vals = lanes.map(|n| LLVMConstReal(f32_ty, f64::from(n)));
                return Ok(LLVMConstVector(vals.as_mut_ptr(), 8));
            },
            Constant::String(text) => unsafe {
                let mut fields = [
                    self.bytes(text.as_bytes()),
                    self.number(64, text.len() as u64),
                    LLVMConstNull(LLVMPointerTypeInContext(self.context, 0)),
                ];
                return Ok(LLVMConstStructInContext(
                    self.context,
                    fields.as_mut_ptr(),
                    3,
                    0,
                ));
            },
            Constant::Int(0) if ty == Type::Entity => return Ok(self.number(64, 0)),
            Constant::Int(n) => *n as u64,
            Constant::Bool(flag) => u64::from(*flag),
            Constant::Duration(ns) => *ns,
            Constant::Unit => 0,
            _ => return Err(format!("unsupported literal of type {ty:?}")),
        };
        Ok(Self::integer(self.scalar(ty)?, n))
    }
}
