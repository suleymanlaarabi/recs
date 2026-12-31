//! Typed construction over the LLVM C API with C value semantics: named
//! variables, places, labels, structured control flow and the usual
//! arithmetic conversions. Code is built directly in the module. No text is
//! produced or parsed.
use super::{EMPTY, Gen, Object, Value};
use llvm_sys::{
    LLVMIntPredicate::*, LLVMLinkage, LLVMRealPredicate::*, core::*, prelude::*, target::*,
};
use std::collections::HashMap;
use std::ffi::CString;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) struct Ty(pub u32);

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(super) enum Kind {
    Void,
    /// An `i1` value stored as one byte.
    Bool,
    Int(u8, bool),
    Float(u8),
    Simd(u8),
    Ptr(Ty),
    Array(Ty, u64),
    Struct(u32),
    Func(Ty, Vec<Ty>),
}

pub(super) struct StructDef {
    pub name: String,
    pub fields: Vec<(String, Ty)>,
    pub raw: LLVMTypeRef,
    tag_fields: bool,
}

/// Scalars and small aggregates use SSA. Larger values hold an address or a constant initializer.
#[derive(Clone, Copy, Debug)]
pub(super) struct V {
    pub v: Value,
    pub t: Ty,
}

impl L {
    pub fn new(p: Value, t: Ty) -> Self {
        Self { p, t, tag: None }
    }

    /// The same place, tagged unless its path already says more.
    pub fn tagged(self, tag: Tag) -> Self {
        Self {
            tag: self.tag.or(Some(tag)),
            ..self
        }
    }
}

/// What a place belongs to. LLVM learns from it which stores leave a loaded
/// address or count unchanged. An access without a tag can alias any other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Tag {
    /// A direct field of a struct.
    Field(u32, u32),
    /// A value of the program, at an unknown place.
    Value,
    /// A scalar element of a buffer of the program.
    Element,
    /// A scalar global, by its order. `true` for one of the program.
    Global(u32, bool),
    /// The marks of changed rows.
    Marks,
}

/// An addressable place and the type it holds.
#[derive(Clone, Copy, Debug)]
pub(super) struct L {
    pub p: Value,
    tag: Option<Tag>,
    pub t: Ty,
}

#[derive(Clone)]
pub(super) struct FnSym {
    pub v: Value,
    pub ret: Ty,
    pub params: Vec<Ty>,
    /// Lowered signature for indirect results, aggregate parameters and SysV calls.
    abi: Option<std::rc::Rc<Abi>>,
}

/// One SysV x86-64 eightbyte at an offset.
type Parts = Vec<(u64, LLVMTypeRef)>;

#[derive(Clone)]
enum Pass {
    Direct,
    /// Registers, loaded from memory at these offsets.
    Split(Parts),
    /// An address for large values. C parameters also require `byval`.
    Memory,
}

struct Abi {
    ret: Pass,
    params: Vec<Pass>,
    external: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Temporary {
    Pending(Ty),
    Place(L),
    Scalar(V),
}

pub(super) struct Frame {
    pub fun: Value,
    pub ret: Ty,
    allocas: LLVMBasicBlockRef,
    locals: HashMap<String, L>,
    undo: Vec<(String, Option<L>)>,
    depth: usize,
    pub temps: Vec<(usize, Vec<Temporary>)>,
    pub sret: Option<L>,
    labels: HashMap<String, LLVMBasicBlockRef>,
    breaks: Vec<LLVMBasicBlockRef>,
    continues: Vec<LLVMBasicBlockRef>,
    resume: Option<LLVMBasicBlockRef>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Leaf {
    Int,
    F32,
    F64,
}

pub(super) struct Switch {
    inst: Value,
    exit: LLVMBasicBlockRef,
    t: Ty,
}

pub(super) mod attr {
    pub const INLINE: u8 = 1;
    pub const NOINLINE: u8 = 2;
    pub const COLD: u8 = 4;
    pub const NORETURN: u8 = 8;
    pub const EXTERN: u8 = 16;
    pub const ALWAYS_INLINE: u8 = 32;
}

#[derive(Default)]
pub(super) struct Ir {
    kinds: Vec<Kind>,
    ids: HashMap<Kind, Ty>,
    pub structs: Vec<StructDef>,
    struct_names: HashMap<String, Ty>,
    pub globals: HashMap<String, L>,
    functions: HashMap<String, FnSym>,
    tags: std::cell::RefCell<HashMap<Tag, Value>>,
    images: std::cell::RefCell<HashMap<Value, Value>>,
    pub prepared: HashMap<(usize, crate::ir::Type), V>,
    frames: Vec<Frame>,
}

pub(super) const VOID: Ty = Ty(0);
pub(super) const BOOL: Ty = Ty(1);
pub(super) const I8: Ty = Ty(2);
pub(super) const U8: Ty = Ty(3);
pub(super) const U16: Ty = Ty(5);
pub(super) const I32: Ty = Ty(6);
pub(super) const U32: Ty = Ty(7);
pub(super) const I64: Ty = Ty(8);
pub(super) const U64: Ty = Ty(9);
pub(super) const F32: Ty = Ty(10);
pub(super) const F64: Ty = Ty(11);
/// `void *`
pub(super) const PVOID: Ty = Ty(12);
/// `const char *`
pub(super) const PCHAR: Ty = Ty(13);
pub(super) const F32X4: Ty = Ty(14);
pub(super) const F32X8: Ty = Ty(15);
pub(super) const SIZE: Ty = U64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
}

impl Ir {
    pub fn new() -> Self {
        let mut cg = Self::default();
        for kind in [
            Kind::Void,
            Kind::Bool,
            Kind::Int(8, true),
            Kind::Int(8, false),
            Kind::Int(16, true),
            Kind::Int(16, false),
            Kind::Int(32, true),
            Kind::Int(32, false),
            Kind::Int(64, true),
            Kind::Int(64, false),
            Kind::Float(32),
            Kind::Float(64),
            Kind::Ptr(VOID),
            Kind::Ptr(I8),
            Kind::Simd(4),
            Kind::Simd(8),
        ] {
            cg.intern(kind);
        }
        cg
    }

    pub fn intern(&mut self, kind: Kind) -> Ty {
        if let Some(&ty) = self.ids.get(&kind) {
            return ty;
        }
        let ty = Ty(self.kinds.len() as u32);
        self.kinds.push(kind.clone());
        self.ids.insert(kind, ty);
        ty
    }
}

impl Gen<'_> {
    pub fn intern(&mut self, kind: Kind) -> Ty {
        self.ir.intern(kind)
    }

    pub fn kind(&self, ty: Ty) -> &Kind {
        &self.ir.kinds[ty.0 as usize]
    }

    pub fn ptr(&mut self, ty: Ty) -> Ty {
        self.intern(Kind::Ptr(ty))
    }

    pub fn array(&mut self, ty: Ty, n: u64) -> Ty {
        self.intern(Kind::Array(ty, n))
    }

    pub fn int_ty(&mut self, bits: u8, signed: bool) -> Ty {
        self.intern(Kind::Int(bits, signed))
    }

    pub fn fn_ty(&mut self, ret: Ty, params: Vec<Ty>) -> Ty {
        self.intern(Kind::Func(ret, params))
    }

    pub fn pointee(&self, ty: Ty) -> Ty {
        match self.kind(ty) {
            Kind::Ptr(t) => *t,
            Kind::Array(t, _) => *t,
            other => panic!("not a pointer: {other:?}"),
        }
    }

    /// Define a named struct. Field layout follows the target ABI.
    pub fn struct_ty(&mut self, name: &str, fields: &[(&str, Ty)]) -> Ty {
        if let Some(&ty) = self.ir.struct_names.get(name) {
            return ty;
        }
        let mut raws: Vec<_> = fields.iter().map(|&(_, t)| self.mem(t)).collect();
        let raw = unsafe {
            let cname = CString::new(name).unwrap();
            let raw = LLVMStructCreateNamed(self.o.context, cname.as_ptr());
            LLVMStructSetBody(raw, raws.as_mut_ptr(), raws.len() as u32, 0);
            raw
        };
        self.raw_struct(name, fields, raw)
    }

    /// A struct with a given LLVM type, such as a RECS record.
    pub fn raw_struct(&mut self, name: &str, fields: &[(&str, Ty)], raw: LLVMTypeRef) -> Ty {
        let id = self.ir.structs.len() as u32;
        self.ir.structs.push(StructDef {
            tag_fields: matches!(
                name,
                "recs_entry" | "recs_table" | "recs_relation" | "recs_slot" | "recs_changed_column"
            ) || name.starts_with("buffer")
                || name
                    .strip_prefix("recs_r")
                    .is_some_and(|id| id.parse::<usize>().is_ok()),
            name: name.into(),
            fields: fields.iter().map(|&(n, t)| (n.to_owned(), t)).collect(),
            raw,
        });
        let ty = self.intern(Kind::Struct(id));
        self.ir.struct_names.insert(name.into(), ty);
        ty
    }

    /// Declare a struct whose body comes later, for self reference.
    pub fn opaque_struct(&mut self, name: &str) -> Ty {
        if let Some(&ty) = self.ir.struct_names.get(name) {
            return ty;
        }
        let raw = unsafe {
            let cname = CString::new(name).unwrap();
            LLVMStructCreateNamed(self.o.context, cname.as_ptr())
        };
        self.raw_struct(name, &[], raw)
    }

    pub fn set_body(&mut self, ty: Ty, fields: &[(&str, Ty)]) {
        let Kind::Struct(id) = *self.kind(ty) else {
            panic!("not a struct")
        };
        let mut raws: Vec<_> = fields.iter().map(|&(_, t)| self.mem(t)).collect();
        let def = &mut self.ir.structs[id as usize];
        def.fields = fields.iter().map(|&(n, t)| (n.to_owned(), t)).collect();
        unsafe { LLVMStructSetBody(def.raw, raws.as_mut_ptr(), raws.len() as u32, 0) };
    }

    pub fn named(&self, name: &str) -> Ty {
        *self
            .ir
            .struct_names
            .get(name)
            .unwrap_or_else(|| panic!("unknown struct {name}"))
    }

    pub fn has_struct(&self, name: &str) -> bool {
        self.ir.struct_names.contains_key(name)
    }

    /// The LLVM type in memory.
    pub fn mem(&self, ty: Ty) -> LLVMTypeRef {
        unsafe {
            match self.kind(ty) {
                Kind::Bool => self.o.int(8),
                Kind::Array(t, n) => LLVMArrayType2(self.mem(*t), *n),
                _ => self.raw(ty),
            }
        }
    }

    /// The LLVM type of an SSA value.
    pub fn raw(&self, ty: Ty) -> LLVMTypeRef {
        unsafe {
            match self.kind(ty) {
                Kind::Void => LLVMVoidTypeInContext(self.o.context),
                Kind::Bool => self.o.int(1),
                Kind::Int(bits, _) => self.o.int(u32::from(*bits)),
                Kind::Float(32) => LLVMFloatTypeInContext(self.o.context),
                Kind::Float(_) => LLVMDoubleTypeInContext(self.o.context),
                Kind::Simd(lanes) => {
                    LLVMVectorType(LLVMFloatTypeInContext(self.o.context), u32::from(*lanes))
                }
                Kind::Ptr(_) | Kind::Func(..) => LLVMPointerTypeInContext(self.o.context, 0),
                Kind::Array(t, n) => LLVMArrayType2(self.mem(*t), *n),
                Kind::Struct(id) => self.ir.structs[*id as usize].raw,
            }
        }
    }

    pub fn size_of(&self, ty: Ty) -> u64 {
        unsafe { LLVMABISizeOfType(self.o.layout, self.mem(ty)) }
    }

    pub fn align_of(&self, ty: Ty) -> u64 {
        unsafe { LLVMABIAlignmentOfType(self.o.layout, self.mem(ty)).into() }
    }

    pub fn offset_of(&self, ty: Ty, field: &str) -> u64 {
        let index = self.field_index(ty, field);
        let Kind::Struct(id) = *self.kind(ty) else {
            unreachable!()
        };
        unsafe { LLVMOffsetOfElement(self.o.layout, self.ir.structs[id as usize].raw, index) }
    }

    fn field_index(&self, ty: Ty, field: &str) -> u32 {
        let Kind::Struct(id) = *self.kind(ty) else {
            panic!("member {field} of a non-struct {:?}", self.kind(ty))
        };
        let def = &self.ir.structs[id as usize];
        def.fields
            .iter()
            .position(|(n, _)| n == field)
            .unwrap_or_else(|| panic!("{} has no member {field}", def.name)) as u32
    }

    pub fn is_float(&self, ty: Ty) -> bool {
        matches!(self.kind(ty), Kind::Float(_) | Kind::Simd(_))
    }

    pub fn is_ptr(&self, ty: Ty) -> bool {
        matches!(self.kind(ty), Kind::Ptr(_) | Kind::Func(..))
    }

    fn signed(&self, ty: Ty) -> bool {
        matches!(self.kind(ty), Kind::Int(_, true))
    }

    // Constants

    pub fn int(&self, ty: Ty, n: i128) -> V {
        let raw = self.raw(ty);
        let v = Object::integer(raw, n as u64);
        V { v, t: ty }
    }

    pub fn i32(&self, n: i64) -> V {
        self.int(I32, n.into())
    }

    pub fn u32(&self, n: u64) -> V {
        self.int(U32, n.into())
    }

    pub fn u64(&self, n: u64) -> V {
        self.int(U64, n.into())
    }

    pub fn i64(&self, n: i64) -> V {
        self.int(I64, n.into())
    }

    pub fn u16(&self, n: u64) -> V {
        self.int(U16, n.into())
    }

    pub fn u8(&self, n: u64) -> V {
        self.int(U8, n.into())
    }

    pub fn size(&self, n: u64) -> V {
        self.u64(n)
    }

    pub fn bool(&self, b: bool) -> V {
        self.int(BOOL, b.into())
    }

    pub fn f32(&self, n: f32) -> V {
        V {
            v: unsafe { LLVMConstReal(self.raw(F32), f64::from(n)) },
            t: F32,
        }
    }

    pub fn f64(&self, n: f64) -> V {
        V {
            v: unsafe { LLVMConstReal(self.raw(F64), n) },
            t: F64,
        }
    }

    pub fn null(&self, ty: Ty) -> V {
        V {
            v: unsafe { LLVMConstNull(self.raw(ty)) },
            t: ty,
        }
    }

    pub fn zero(&self, ty: Ty) -> V {
        self.null(ty)
    }

    /// A NUL-terminated constant string.
    pub fn cstr(&mut self, text: &str) -> V {
        self.cbytes(text.as_bytes())
    }

    pub fn cbytes(&mut self, bytes: &[u8]) -> V {
        V {
            v: self.o.bytes(bytes),
            t: PCHAR,
        }
    }

    pub fn const_struct(&self, ty: Ty, fields: &mut [Value]) -> Value {
        let Kind::Struct(id) = *self.kind(ty) else {
            panic!("not a struct")
        };
        unsafe {
            LLVMConstNamedStruct(
                self.ir.structs[id as usize].raw,
                fields.as_mut_ptr(),
                fields.len() as u32,
            )
        }
    }

    pub fn const_array(&self, element: Ty, items: &mut [Value]) -> Value {
        unsafe { LLVMConstArray2(self.mem(element), items.as_mut_ptr(), items.len() as u64) }
    }

    pub fn const_bytes(&self, bytes: &[u8]) -> Value {
        unsafe { LLVMConstStringInContext2(self.o.context, bytes.as_ptr().cast(), bytes.len(), 1) }
    }

    /// A constant scalar in its memory representation.
    pub fn const_mem(&self, v: V) -> Value {
        if self.kind(v.t) == &Kind::Bool {
            unsafe { Object::integer(self.o.int(8), LLVMConstIntGetZExtValue(v.v)) }
        } else {
            v.v
        }
    }

    // Symbols

    pub fn global(&mut self, name: &str, ty: Ty, init: Option<Value>) -> L {
        let cname = CString::new(name).unwrap();
        let p = unsafe {
            let raw = match init {
                Some(init) => LLVMTypeOf(init),
                None => self.mem(ty),
            };
            let global = LLVMAddGlobal(self.o.module, raw, cname.as_ptr());
            LLVMSetLinkage(global, LLVMLinkage::LLVMInternalLinkage);
            LLVMSetInitializer(global, init.unwrap_or_else(|| LLVMConstNull(raw)));
            LLVMSetAlignment(global, self.align_of(ty) as u32);
            global
        };
        let mut place = L::new(p, ty);
        let owned = name
            .strip_prefix('g')
            .is_some_and(|id| id.parse::<usize>().is_ok());
        if owned || name.starts_with("recs_") {
            place = place.tagged(Tag::Global(self.ir.globals.len() as u32, owned));
        }
        self.ir.globals.insert(name.into(), place);
        place
    }

    /// A zeroed table that grows with the world. Code reaches it with 64-bit
    /// offsets and the linker puts it last, so that it never pushes the other
    /// symbols out of the 2 GiB that ordinary instructions reach.
    pub fn large_table(&mut self, name: &str, ty: Ty) -> L {
        let place = self.global(name, ty, None);
        unsafe { recs_llvm::recs_set_large(place.p) };
        place
    }

    /// Name a field of a global, with the type its users see.
    pub fn alias(&mut self, name: &str, base: L, field: &str, ty: Ty) {
        let index = self.field_index(base.t, field);
        let p = unsafe {
            let zero = LLVMConstInt(self.o.int(32), 0, 0);
            let mut path = [zero, LLVMConstInt(self.o.int(32), index.into(), 0)];
            LLVMConstInBoundsGEP2(self.mem(base.t), base.p, path.as_mut_ptr(), 2)
        };
        self.ir.globals.insert(name.into(), L::new(p, ty));
    }

    /// A global defined by the runtime or exported to it.
    pub fn extern_global(&mut self, name: &str, ty: Ty) -> L {
        if let Some(&place) = self.ir.globals.get(name) {
            return place;
        }
        let cname = CString::new(name).unwrap();
        let p = unsafe { LLVMAddGlobal(self.o.module, self.mem(ty), cname.as_ptr()) };
        if name != "stderr" {
            self.export_symbol(p);
        }
        let place = L::new(p, ty);
        self.ir.globals.insert(name.into(), place);
        place
    }

    pub fn export(&self, place: L) {
        self.export_symbol(place.p);
    }

    pub fn export_symbol(&self, symbol: Value) {
        unsafe {
            LLVMSetLinkage(symbol, LLVMLinkage::LLVMExternalLinkage);
            LLVMSetVisibility(symbol, llvm_sys::LLVMVisibility::LLVMHiddenVisibility);
        }
    }

    pub fn constant(&self, place: L) {
        unsafe { LLVMSetGlobalConstant(place.p, 1) }
    }

    pub fn has_global(&self, name: &str) -> bool {
        self.ir.globals.contains_key(name)
    }

    pub fn g(&self, name: &str) -> L {
        *self
            .ir
            .globals
            .get(name)
            .unwrap_or_else(|| panic!("unknown global {name}"))
    }

    pub fn has_function(&self, name: &str) -> bool {
        self.ir.functions.contains_key(name)
    }

    /// Declare a function once. Later declarations return the first.
    pub fn func(&mut self, name: &str, ret: Ty, params: &[Ty], flags: u8) -> Value {
        if let Some(f) = self.ir.functions.get(name) {
            return f.v;
        }
        let external = flags & attr::EXTERN != 0;
        let pass = |t| {
            if self.indirect(t) {
                Pass::Memory
            } else if external && matches!(self.kind(t), Kind::Struct(_) | Kind::Array(..)) {
                self.classify(t).map_or(Pass::Memory, Pass::Split)
            } else {
                Pass::Direct
            }
        };
        let abi = std::iter::once(ret)
            .chain(params.iter().copied())
            .any(|t| !matches!(pass(t), Pass::Direct))
            .then(|| Abi {
                external,
                ret: pass(ret),
                params: params.iter().copied().map(pass).collect(),
            });
        let ptr = unsafe { LLVMPointerTypeInContext(self.o.context, 0) };
        let mut raws = Vec::new();
        let mut result = self.raw(ret);
        let mut byval = Vec::new();
        let mut sret = None;
        match &abi {
            None => raws.extend(params.iter().map(|&t| self.raw(t))),
            Some(abi) => {
                match &abi.ret {
                    Pass::Direct => {}
                    Pass::Split(parts) => {
                        let mut items: Vec<_> = parts.iter().map(|p| p.1).collect();
                        result = if items.len() == 1 {
                            items[0]
                        } else {
                            unsafe {
                                LLVMStructTypeInContext(
                                    self.o.context,
                                    items.as_mut_ptr(),
                                    items.len() as u32,
                                    0,
                                )
                            }
                        };
                    }
                    Pass::Memory => {
                        sret = Some(raws.len());
                        raws.push(ptr);
                        result = unsafe { LLVMVoidTypeInContext(self.o.context) };
                    }
                }
                for (&t, pass) in params.iter().zip(&abi.params) {
                    match pass {
                        Pass::Direct => raws.push(self.raw(t)),
                        Pass::Split(parts) => raws.extend(parts.iter().map(|p| p.1)),
                        Pass::Memory => {
                            if external {
                                byval.push((raws.len(), t));
                            }
                            raws.push(ptr);
                        }
                    }
                }
            }
        }
        let cname = CString::new(name).unwrap();
        let v = unsafe {
            let ty = LLVMFunctionType(result, raws.as_mut_ptr(), raws.len() as u32, 0);
            let existing = LLVMGetNamedFunction(self.o.module, cname.as_ptr());
            let v = if existing.is_null() {
                LLVMAddFunction(self.o.module, cname.as_ptr(), ty)
            } else {
                existing
            };
            if flags & attr::EXTERN == 0 {
                LLVMSetLinkage(v, LLVMLinkage::LLVMInternalLinkage);
            }
            self.add_attr(v, "nounwind");
            if !external {
                for (i, &ty) in params.iter().enumerate() {
                    if self.indirect(ty) {
                        self.param_attr(v, i + usize::from(sret.is_some()), "readonly");
                    }
                }
            }
            for (bit, name) in [
                (attr::INLINE, "inlinehint"),
                (attr::ALWAYS_INLINE, "alwaysinline"),
                (attr::NOINLINE, "noinline"),
                (attr::COLD, "cold"),
                (attr::NORETURN, "noreturn"),
            ] {
                if flags & bit != 0 {
                    self.add_attr(v, name);
                }
            }
            let zeroext = |index: u32| {
                let kind = LLVMGetEnumAttributeKindForName(c"zeroext".as_ptr(), 7);
                let a = LLVMCreateEnumAttribute(self.o.context, kind, 0);
                LLVMAddAttributeAtIndex(v, index, a);
            };
            if abi.is_none() {
                for (i, &t) in params.iter().enumerate() {
                    if let Kind::Bool = self.kind(t) {
                        zeroext(i as u32 + 1);
                    }
                }
            }
            if self.kind(ret) == &Kind::Bool {
                zeroext(0);
            }
            for (index, t) in byval {
                let kind = LLVMGetEnumAttributeKindForName(c"byval".as_ptr(), 5);
                let a = LLVMCreateTypeAttribute(self.o.context, kind, self.mem(t));
                LLVMAddAttributeAtIndex(v, index as u32 + 1, a);
                let kind = LLVMGetEnumAttributeKindForName(c"align".as_ptr(), 5);
                let a = LLVMCreateEnumAttribute(self.o.context, kind, self.align_of(t).max(8));
                LLVMAddAttributeAtIndex(v, index as u32 + 1, a);
            }
            if let Some(index) = sret {
                let kind = LLVMGetEnumAttributeKindForName(c"sret".as_ptr(), 4);
                let a = LLVMCreateTypeAttribute(self.o.context, kind, self.mem(ret));
                LLVMAddAttributeAtIndex(v, index as u32 + 1, a);
            }
            v
        };
        self.ir.functions.insert(
            name.into(),
            FnSym {
                v,
                ret,
                params: params.to_vec(),
                abi: abi.map(std::rc::Rc::new),
            },
        );
        v
    }

    /// Registers of an aggregate of at most 16 bytes: SysV. None selects
    /// memory.
    fn classify(&self, ty: Ty) -> Option<Parts> {
        let size = self.size_of(ty);
        if size > 16 || size == 0 {
            return None;
        }
        let mut leaves = Vec::new();
        self.leaves(ty, 0, &mut leaves);
        let mut parts = Vec::new();
        for word in 0..size.div_ceil(8) {
            let low = word * 8;
            let inside: Vec<_> = leaves
                .iter()
                .filter(|&&(at, _)| at >= low && at < low + 8)
                .copied()
                .collect();
            let floats = inside.iter().all(|&(_, leaf)| leaf != Leaf::Int);
            let raw = unsafe {
                if floats && !inside.is_empty() {
                    match inside.as_slice() {
                        [(_, Leaf::F64)] => LLVMDoubleTypeInContext(self.o.context),
                        [(_, Leaf::F32)] => LLVMFloatTypeInContext(self.o.context),
                        _ => LLVMVectorType(LLVMFloatTypeInContext(self.o.context), 2),
                    }
                } else {
                    let bytes = (size - low).min(8);
                    self.o.int(8 * bytes as u32)
                }
            };
            parts.push((low, raw));
        }
        Some(parts)
    }

    fn leaves(&self, ty: Ty, at: u64, out: &mut Vec<(u64, Leaf)>) {
        match self.kind(ty) {
            Kind::Float(32) => out.push((at, Leaf::F32)),
            Kind::Float(_) => out.push((at, Leaf::F64)),
            Kind::Simd(lanes) => {
                for i in 0..u64::from(*lanes) {
                    out.push((at + i * 4, Leaf::F32));
                }
            }
            Kind::Array(t, n) => {
                let stride = self.size_of(*t);
                for i in 0..*n {
                    self.leaves(*t, at + i * stride, out);
                }
            }
            Kind::Struct(id) => {
                let def = &self.ir.structs[*id as usize];
                for (i, &(_, t)) in def.fields.iter().enumerate() {
                    let offset = unsafe { LLVMOffsetOfElement(self.o.layout, def.raw, i as u32) };
                    self.leaves(t, at + offset, out);
                }
            }
            _ => out.push((at, Leaf::Int)),
        }
    }

    pub fn param_attr(&self, f: Value, param: usize, name: &str) {
        unsafe {
            LLVMAddAttributeAtIndex(f, param as u32 + 1, self.attribute(name, 0));
        }
    }

    fn attribute(&self, name: &str, bits: u64) -> LLVMAttributeRef {
        unsafe {
            let kind = LLVMGetEnumAttributeKindForName(name.as_ptr().cast(), name.len());
            assert_ne!(kind, 0, "unknown attribute {name}");
            LLVMCreateEnumAttribute(self.o.context, kind, bits)
        }
    }

    pub fn add_attr(&self, f: Value, name: &str) {
        unsafe {
            LLVMAddAttributeAtIndex(
                f,
                llvm_sys::LLVMAttributeFunctionIndex,
                self.attribute(name, 0),
            );
        }
    }

    /// Let the backend share the code of functions that differ by constants.
    pub fn mark_binding(&self, name: &str) {
        let attribute = "recs-binding";
        unsafe {
            LLVMAddAttributeAtIndex(
                self.ir.functions[name].v,
                llvm_sys::LLVMAttributeFunctionIndex,
                LLVMCreateStringAttribute(
                    self.o.context,
                    attribute.as_ptr().cast(),
                    attribute.len() as u32,
                    std::ptr::null(),
                    0,
                ),
            );
        }
    }

    /// A runtime function from the archive.
    pub fn runtime(&mut self, name: &str, ret: Ty, params: &[Ty]) -> Value {
        let f = self.func(name, ret, params, attr::EXTERN);

        let memory = match name {
            "atan2" | "atan2f" | "hypotf" | "fmod" | "fmodf" | "recs_seconds" => 0,
            // LLVM 23 has six memory locations, with two ModRef bits each.
            "memcmp"
            | "recs_dense_index"
            | "recs_has_row_notice"
            | "recs_reads_overlap"
            | "recs_read_sources"
            | "eng_button" => 0x555,
            _ => return f,
        };
        self.add_attr(f, "willreturn");
        unsafe {
            LLVMAddAttributeAtIndex(
                f,
                llvm_sys::LLVMAttributeFunctionIndex,
                self.attribute("memory", memory),
            );
        }
        f
    }

    pub fn fn_sym(&self, name: &str) -> FnSym {
        self.ir
            .functions
            .get(name)
            .unwrap_or_else(|| panic!("unknown function {name}"))
            .clone()
    }

    /// The address of a function.
    pub fn fn_addr(&self, name: &str) -> V {
        V {
            v: self.fn_sym(name).v,
            t: PVOID,
        }
    }

    // Function bodies

    /// Build the body of a declared function from its parameter values. The
    /// builder position is restored afterwards.
    pub fn define<const N: usize>(&mut self, name: &str, body: impl FnOnce(&mut Self, [V; N])) {
        self.define_with(name, |g, params| {
            let Ok(params) = params.try_into() else {
                panic!("wrong parameter count for {name}");
            };
            body(g, params);
        });
    }

    /// A definition whose parameters are found by name. For program functions,
    /// where they depend on the source.
    pub fn define_named(&mut self, name: &str, names: &[&str], body: impl FnOnce(&mut Self)) {
        self.define_with(name, |g, params| {
            for (name, value) in names.iter().zip(params) {
                if g.indirect(value.t) {
                    g.bind_place(name, L::new(value.v, value.t));
                } else {
                    g.let_(name, value);
                }
            }
            body(g);
        });
    }

    /// A definition whose parameter count depends on the program.
    pub fn define_with(&mut self, name: &str, body: impl FnOnce(&mut Self, Vec<V>)) {
        let sym = self.fn_sym(name);
        let b = self.o.builder;
        unsafe {
            let resume = LLVMGetInsertBlock(b);
            let resume = (!resume.is_null()).then_some(resume);
            let allocas = LLVMAppendBasicBlockInContext(self.o.context, sym.v, EMPTY);
            let start = LLVMAppendBasicBlockInContext(self.o.context, sym.v, EMPTY);
            LLVMPositionBuilderAtEnd(b, allocas);
            LLVMBuildBr(b, start);
            self.ir.frames.push(Frame {
                fun: sym.v,
                ret: sym.ret,
                allocas,
                locals: HashMap::new(),
                undo: Vec::new(),
                depth: 0,
                temps: Default::default(),
                sret: self
                    .indirect(sym.ret)
                    .then(|| L::new(LLVMGetParam(sym.v, 0), sym.ret)),
                labels: HashMap::new(),
                breaks: Vec::new(),
                continues: Vec::new(),
                resume,
            });
            LLVMPositionBuilderAtEnd(b, start);
            let sret = u32::from(self.frame().sret.is_some());
            let mut params = Vec::with_capacity(sym.params.len());
            for (i, &t) in sym.params.iter().enumerate() {
                let v = LLVMGetParam(sym.v, i as u32 + sret);
                params.push(if self.indirect(t) {
                    let place = self.temp(t);
                    self.copy(place, L::new(v, t));
                    self.load(place)
                } else {
                    V { v, t }
                });
            }
            body(self, params);
            let frame = self.ir.frames.pop().unwrap();
            let void = self.kind(frame.ret) == &Kind::Void;
            let mut block = LLVMGetFirstBasicBlock(sym.v);
            while !block.is_null() {
                if LLVMGetBasicBlockTerminator(block).is_null() {
                    LLVMPositionBuilderAtEnd(b, block);
                    if void {
                        LLVMBuildRetVoid(b);
                    } else {
                        LLVMBuildUnreachable(b);
                    }
                }
                block = LLVMGetNextBasicBlock(block);
            }
            match frame.resume {
                Some(block) => LLVMPositionBuilderAtEnd(b, block),
                None => LLVMClearInsertionPosition(b),
            }
        }
    }

    pub fn frame(&self) -> &Frame {
        self.ir.frames.last().expect("outside a function")
    }

    pub(super) fn frame_mut(&mut self) -> &mut Frame {
        self.ir.frames.last_mut().expect("outside a function")
    }

    /// A new block in the current function.
    pub fn new_block(&self) -> LLVMBasicBlockRef {
        unsafe { LLVMAppendBasicBlockInContext(self.o.context, self.frame().fun, EMPTY) }
    }

    pub fn at(&self, block: LLVMBasicBlockRef) {
        unsafe { LLVMPositionBuilderAtEnd(self.o.builder, block) }
    }

    pub fn current(&self) -> LLVMBasicBlockRef {
        unsafe { LLVMGetInsertBlock(self.o.builder) }
    }

    pub fn terminated(&self) -> bool {
        unsafe { !LLVMGetBasicBlockTerminator(self.current()).is_null() }
    }

    /// Branch to `block` unless control already left.
    pub fn br(&self, block: LLVMBasicBlockRef) {
        if !self.terminated() {
            unsafe { LLVMBuildBr(self.o.builder, block) };
        }
    }

    /// Labels and structured joins reposition the builder themselves.
    pub fn builder(&self) -> LLVMBuilderRef {
        if !self.current().is_null() && self.terminated() {
            self.at(self.new_block());
        }
        self.o.builder
    }

    /// An uninitialized stack variable in the entry block.
    pub fn local(&mut self, name: &str, ty: Ty) -> L {
        let p = self.slot(ty);
        let place = L::new(p, ty);
        self.bind_place(name, place);
        place
    }

    pub fn bind_place(&mut self, name: &str, place: L) {
        let frame = self.frame_mut();
        let old = frame.locals.insert(name.into(), place);
        if frame.depth != 0 {
            frame.undo.push((name.into(), old));
        }
    }

    /// An unnamed stack variable.
    pub fn slot(&self, ty: Ty) -> Value {
        let b = self.o.builder;
        unsafe {
            let block = LLVMGetInsertBlock(b);
            let allocas = self.frame().allocas;
            LLVMPositionBuilderBefore(b, LLVMGetBasicBlockTerminator(allocas));
            let p = LLVMBuildAlloca(b, self.mem(ty), EMPTY);
            LLVMSetAlignment(p, self.align_of(ty) as u32);
            LLVMPositionBuilderAtEnd(b, block);
            p
        }
    }

    /// A stack variable with an initial value.
    pub fn let_(&mut self, name: &str, value: V) -> L {
        let place = self.local(name, value.t);
        self.store(place, value);
        place
    }

    /// A local, then a global, of this name.
    pub fn var(&self, name: &str) -> L {
        if let Some(frame) = self.ir.frames.last()
            && let Some(&place) = frame.locals.get(name)
        {
            return place;
        }
        self.g(name)
    }

    /// The value of a named variable.
    pub fn get(&self, name: &str) -> V {
        self.load(self.var(name))
    }

    pub fn set(&self, name: &str, value: V) {
        self.assign(self.var(name), value);
    }

    /// Run `body` in a nested C block: its declarations end with it.
    pub fn scope<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let saved = self.frame().undo.len();
        self.frame_mut().depth += 1;
        let result = body(self);
        let frame = self.frame_mut();
        frame.depth -= 1;
        while frame.undo.len() > saved {
            let (name, old) = frame.undo.pop().unwrap();
            if let Some(old) = old {
                frame.locals.insert(name, old);
            } else {
                frame.locals.remove(&name);
            }
        }
        result
    }

    fn label_block(&mut self, name: &str) -> LLVMBasicBlockRef {
        if let Some(&block) = self.frame().labels.get(name) {
            return block;
        }
        let block = self.new_block();
        self.frame_mut().labels.insert(name.into(), block);
        block
    }

    pub fn label(&mut self, name: &str) {
        let block = self.label_block(name);
        self.br(block);
        self.at(block);
    }

    pub fn goto(&mut self, name: &str) {
        let block = self.label_block(name);
        self.br(block);
    }

    pub fn goto_block(&self, block: LLVMBasicBlockRef) {
        self.br(block);
    }

    pub fn ret(&self, value: Option<V>) {
        let ret = self.frame().ret;
        unsafe {
            match value {
                Some(v) if self.frame().sret.is_some() => {
                    self.store(self.frame().sret.unwrap(), v);
                    LLVMBuildRetVoid(self.builder());
                }
                Some(v) if self.kind(ret) != &Kind::Void => {
                    let v = self.convert(v, ret);
                    LLVMBuildRet(self.builder(), v.v);
                }
                _ => {
                    LLVMBuildRetVoid(self.builder());
                }
            }
        }
    }

    pub fn unreachable(&self) {
        unsafe { LLVMBuildUnreachable(self.builder()) };
    }

    pub fn brk(&self) {
        let block = *self.frame().breaks.last().expect("break outside a loop");
        self.goto_block(block);
    }

    pub fn cont(&self) {
        let block = *self
            .frame()
            .continues
            .last()
            .expect("continue outside a loop");
        self.goto_block(block);
    }

    pub fn if_(&mut self, cond: V, then: impl FnOnce(&mut Self)) {
        let c = self.truth(cond);
        let yes = self.new_block();
        let end = self.new_block();
        unsafe { LLVMBuildCondBr(self.builder(), c.v, yes, end) };
        self.at(yes);
        self.scope(then);
        self.br(end);
        self.at(end);
    }

    pub fn if_else(
        &mut self,
        cond: V,
        then: impl FnOnce(&mut Self),
        otherwise: impl FnOnce(&mut Self),
    ) {
        let c = self.truth(cond);
        let yes = self.new_block();
        let no = self.new_block();
        let end = self.new_block();
        unsafe { LLVMBuildCondBr(self.builder(), c.v, yes, no) };
        self.at(yes);
        self.scope(then);
        self.br(end);
        self.at(no);
        self.scope(otherwise);
        self.br(end);
        self.at(end);
    }

    /// `if (cond) goto yes; else goto no;`
    pub fn branch(&mut self, cond: V, yes: &str, no: &str) {
        let c = self.truth(cond);
        let yes = self.label_block(yes);
        let no = self.label_block(no);
        unsafe { LLVMBuildCondBr(self.builder(), c.v, yes, no) };
    }

    /// `if (cond) goto label;`
    /// Tell LLVM which side of the branch that ends the block is rare.
    pub fn rarely(&self, block: LLVMBasicBlockRef, yes: bool) {
        unsafe {
            let branch = LLVMGetBasicBlockTerminator(block);
            let context = LLVMGetTypeContext(LLVMTypeOf(self.bool(true).v));
            let word = LLVMInt32TypeInContext(context);
            let weights = if yes { [1, 16] } else { [16, 1] };
            let mut nodes = [
                LLVMMDStringInContext2(context, c"branch_weights".as_ptr(), 14),
                LLVMValueAsMetadata(LLVMConstInt(word, weights[0], 0)),
                LLVMValueAsMetadata(LLVMConstInt(word, weights[1], 0)),
            ];
            let node = LLVMMDNodeInContext2(context, nodes.as_mut_ptr(), 3);
            let kind = LLVMGetMDKindIDInContext(context, c"prof".as_ptr(), 4);
            LLVMSetMetadata(branch, kind, LLVMMetadataAsValue(context, node));
        }
    }

    pub fn goto_if(&mut self, cond: V, label: &str) {
        let c = self.truth(cond);
        let target = self.label_block(label);
        let next = self.new_block();
        unsafe { LLVMBuildCondBr(self.builder(), c.v, target, next) };
        self.at(next);
    }

    pub fn while_(&mut self, mut cond: impl FnMut(&mut Self) -> V, body: impl FnOnce(&mut Self)) {
        let head = self.new_block();
        let inner = self.new_block();
        let end = self.new_block();
        self.br(head);
        self.at(head);
        let c = cond(self);
        let c = self.truth(c);
        unsafe { LLVMBuildCondBr(self.builder(), c.v, inner, end) };
        self.at(inner);
        self.frame_mut().breaks.push(end);
        self.frame_mut().continues.push(head);
        self.scope(body);
        self.frame_mut().breaks.pop();
        self.frame_mut().continues.pop();
        self.br(head);
        self.at(end);
    }

    /// `for (;;)` with an explicit step for `continue`.
    pub fn for_(
        &mut self,
        cond: impl FnOnce(&mut Self) -> V,
        step: impl FnOnce(&mut Self),
        body: impl FnOnce(&mut Self),
    ) {
        let head = self.new_block();
        let inner = self.new_block();
        let latch = self.new_block();
        let end = self.new_block();
        self.br(head);
        self.at(head);
        let c = cond(self);
        let c = self.truth(c);
        unsafe { LLVMBuildCondBr(self.builder(), c.v, inner, end) };
        self.at(inner);
        self.frame_mut().breaks.push(end);
        self.frame_mut().continues.push(latch);
        self.scope(body);
        self.frame_mut().breaks.pop();
        self.frame_mut().continues.pop();
        self.br(latch);
        self.at(latch);
        step(self);
        self.br(head);
        self.at(end);
    }

    /// `for (T name = from; name < to; ++name)` with C comparison semantics.
    pub fn range(&mut self, ty: Ty, from: V, to: V, body: impl FnOnce(&mut Self, V)) {
        let from = self.convert(from, ty);
        let i = self.spill(from);
        self.for_(
            |g| {
                let v = g.load(i);
                g.cmp(Cmp::Lt, v, to)
            },
            |g| {
                g.inc(i);
            },
            |g| {
                let i = g.load(i);
                body(g, i);
            },
        );
    }

    /// `do { body } while (cond);`
    pub fn do_while(&mut self, body: impl FnOnce(&mut Self), cond: impl FnOnce(&mut Self) -> V) {
        let inner = self.new_block();
        let test = self.new_block();
        let end = self.new_block();
        self.br(inner);
        self.at(inner);
        self.frame_mut().breaks.push(end);
        self.frame_mut().continues.push(test);
        self.scope(body);
        self.frame_mut().breaks.pop();
        self.frame_mut().continues.pop();
        self.br(test);
        self.at(test);
        let c = cond(self);
        let c = self.truth(c);
        unsafe { LLVMBuildCondBr(self.builder(), c.v, inner, end) };
        self.at(end);
    }

    /// Start a switch. Cases fall through as in C. Without a default, the
    /// default leaves the switch.
    pub fn switch(&mut self, value: V) -> Switch {
        let exit = self.new_block();
        let inst = unsafe { LLVMBuildSwitch(self.builder(), value.v, exit, 0) };
        self.frame_mut().breaks.push(exit);
        Switch {
            inst,
            exit,
            t: value.t,
        }
    }

    pub fn case(&self, s: &Switch, n: i128) {
        let block = self.new_block();
        self.br(block);
        unsafe { LLVMAddCase(s.inst, self.int(s.t, n).v, block) };
        self.at(block);
    }

    pub fn default(&self, s: &Switch) {
        let block = self.new_block();
        self.br(block);
        unsafe { LLVMSetOperand(s.inst, 1, LLVMBasicBlockAsValue(block)) };
        self.at(block);
    }

    pub fn end_switch(&mut self, s: Switch) {
        self.frame_mut().breaks.pop();
        self.br(s.exit);
        self.at(s.exit);
    }

    // Values

    /// Whether a value of the program holds no header of a buffer or string.
    fn plain(&self, t: Ty) -> bool {
        match *self.kind(t) {
            Kind::Struct(id) => {
                let def = &self.ir.structs[id as usize];
                let record = def.name.strip_prefix("recs_r");
                record.is_some_and(|id| id.parse::<usize>().is_ok())
                    && def.fields.iter().all(|&(_, t)| self.plain(t))
            }
            Kind::Array(t, _) => self.plain(t),
            Kind::Bool | Kind::Int(..) | Kind::Float(_) | Kind::Simd(_) => true,
            _ => false,
        }
    }

    // Tags form a tree: the runtime structures, the headers of buffers, and
    // the values of the program, whose fields, elements and globals are
    // disjoint. Access through a borrowed scalar aliases every value.
    fn tag_access(&self, inst: Value, place: L) {
        let tag = match (self.kind(place.t), place.tag) {
            (Kind::Struct(_) | Kind::Array(..), _) if self.plain(place.t) => Tag::Value,
            (Kind::Struct(_) | Kind::Array(..), _) | (_, None) => return,
            (_, Some(Tag::Field(id, _))) if !self.ir.structs[id as usize].tag_fields => return,
            (_, Some(tag)) => tag,
        };
        let context = self.o.context;
        unsafe {
            let mut tags = self.ir.tags.borrow_mut();
            let node = |items: &mut [LLVMMetadataRef]| {
                LLVMMDNodeInContext2(context, items.as_mut_ptr(), items.len())
            };
            let text = |s: &str| LLVMMDStringInContext2(context, s.as_ptr().cast(), s.len());
            let node_of = *tags.entry(tag).or_insert_with(|| {
                let zero = LLVMValueAsMetadata(self.u64(0).v);
                let root = node(&mut [text("RECS fields")]);
                let values = node(&mut [text("value"), root, zero]);
                let (name, parent) = match tag {
                    Tag::Value => ("value".into(), root),
                    Tag::Element => ("element".into(), values),
                    Tag::Global(id, true) => (format!("global {id}"), values),
                    Tag::Global(id, false) => (format!("global {id}"), root),
                    Tag::Marks => ("marks".into(), root),
                    Tag::Field(id, index) => {
                        let def = &self.ir.structs[id as usize];
                        let field = &def.fields[index as usize].0;
                        if def.name.starts_with("buffer") {
                            (format!("buffer.{field}"), root)
                        } else {
                            let record = def.name.strip_prefix("recs_r");
                            let record = record.is_some_and(|id| id.parse::<usize>().is_ok());
                            let parent = if record { values } else { root };
                            (format!("{}.{field}", def.name), parent)
                        }
                    }
                };
                let ty = node(&mut [text(&name), parent, zero]);
                LLVMMetadataAsValue(context, node(&mut [ty, ty, zero]))
            });
            LLVMSetMetadata(
                inst,
                LLVMGetMDKindIDInContext(context, c"tbaa".as_ptr(), 4),
                node_of,
            );
        }
    }

    pub fn indirect(&self, t: Ty) -> bool {
        matches!(self.kind(t), Kind::Struct(_) | Kind::Array(..)) && self.size_of(t) > 16
    }

    // Large rvalues are addresses. Constants stay as initializers until their
    // first use in a body, then share an immutable, address-insignificant image.
    pub fn image_place(&self, value: V) -> L {
        unsafe {
            if LLVMGetTypeKind(LLVMTypeOf(value.v)) == llvm_sys::LLVMTypeKind::LLVMPointerTypeKind {
                return L::new(value.v, value.t);
            }
            assert!(LLVMIsConstant(value.v) != 0, "non-constant large aggregate");
            let mut images = self.ir.images.borrow_mut();
            let p = *images.entry(value.v).or_insert_with(|| {
                let p = LLVMAddGlobal(self.o.module, self.mem(value.t), EMPTY);
                LLVMSetLinkage(p, LLVMLinkage::LLVMPrivateLinkage);
                LLVMSetGlobalConstant(p, 1);
                LLVMSetUnnamedAddress(p, llvm_sys::LLVMUnnamedAddr::LLVMGlobalUnnamedAddr);
                LLVMSetInitializer(p, value.v);
                p
            });
            L::new(p, value.t)
        }
    }

    pub fn load(&self, place: L) -> V {
        if self.indirect(place.t) {
            return V {
                v: place.p,
                t: place.t,
            };
        }
        unsafe {
            let v = LLVMBuildLoad2(self.builder(), self.mem(place.t), place.p, EMPTY);
            let align = self.align_of(place.t) as u32;
            LLVMSetAlignment(v, align);
            self.tag_access(v, place);
            if self.kind(place.t) == &Kind::Bool {
                return V {
                    v: LLVMBuildTrunc(self.builder(), v, self.o.int(1), EMPTY),
                    t: BOOL,
                };
            }
            V { v, t: place.t }
        }
    }

    /// The base pointer that `place` indexes was loaded and is never null.
    pub fn assume_base(&self, place: L) {
        unsafe {
            let load = LLVMGetOperand(place.p, 0);
            assert!(!LLVMIsALoadInst(load).is_null(), "a base read from memory");
            let context = self.o.context;
            let none = LLVMMDNodeInContext2(context, std::ptr::null_mut(), 0);
            LLVMSetMetadata(
                load,
                LLVMGetMDKindIDInContext(context, c"nonnull".as_ptr(), 7),
                LLVMMetadataAsValue(context, none),
            );
        }
    }

    pub fn store(&self, place: L, value: V) {
        if self.indirect(place.t) {
            self.copy(place, self.image_place(value));
            return;
        }
        unsafe {
            let v = if self.kind(place.t) == &Kind::Bool && self.kind(value.t) == &Kind::Bool {
                LLVMBuildZExt(self.builder(), value.v, self.o.int(8), EMPTY)
            } else {
                value.v
            };
            let s = LLVMBuildStore(self.builder(), v, place.p);
            LLVMSetAlignment(s, self.align_of(place.t) as u32);
            self.tag_access(s, place);
        }
    }

    /// Assignment with C conversion to the place's type.
    pub fn assign(&self, place: L, value: V) {
        let v = self.convert(value, place.t);
        self.store(place, v);
    }

    pub fn addr(&mut self, place: L) -> V {
        let t = self.ptr(place.t);
        V { v: place.p, t }
    }

    pub fn deref(&self, pointer: V) -> L {
        L {
            tag: None,
            p: pointer.v,
            t: self.pointee(pointer.t),
        }
    }

    pub fn member(&self, place: L, field: &str) -> L {
        let index = self.field_index(place.t, field);
        let Kind::Struct(id) = *self.kind(place.t) else {
            unreachable!()
        };
        let def = &self.ir.structs[id as usize];
        let t = def.fields[index as usize].1;
        let p = unsafe { LLVMBuildStructGEP2(self.builder(), def.raw, place.p, index, EMPTY) };
        L {
            p,
            t,
            tag: Some(Tag::Field(id, index)),
        }
    }

    /// `pointer->field`
    pub fn arrow(&self, pointer: V, field: &str) -> L {
        self.member(self.deref(pointer), field)
    }

    /// `pointer[index]`, or an element of an array place.
    pub fn index(&self, base: V, index: V) -> L {
        debug_assert_eq!(
            unsafe { LLVMGetTypeKind(LLVMTypeOf(base.v)) },
            llvm_sys::LLVMTypeKind::LLVMPointerTypeKind
        );
        let element = self.pointee(base.t);
        let i = self.convert(index, I64);
        let p = unsafe {
            let mut i = i.v;
            LLVMBuildInBoundsGEP2(self.builder(), self.mem(element), base.v, &mut i, 1, EMPTY)
        };
        L::new(p, element)
    }

    /// An element of an array or pointer place, as C indexing does.
    pub fn elem(&self, place: L, index: V) -> L {
        match *self.kind(place.t) {
            Kind::Array(element, _) => {
                let i = self.convert(index, I64);
                let p = unsafe {
                    let mut i = i.v;
                    LLVMBuildInBoundsGEP2(
                        self.builder(),
                        self.mem(element),
                        place.p,
                        &mut i,
                        1,
                        EMPTY,
                    )
                };
                L::new(p, element)
            }
            Kind::Simd(_) => {
                let i = self.convert(index, I64);
                let p = unsafe {
                    let mut i = i.v;
                    LLVMBuildInBoundsGEP2(self.builder(), self.mem(F32), place.p, &mut i, 1, EMPTY)
                };
                L::new(p, F32)
            }
            Kind::Ptr(_) => self.index(self.load(place), index),
            ref other => panic!("cannot index {other:?}"),
        }
    }

    /// The first element of an array place, as an rvalue array decays.
    pub fn decay(&mut self, place: L) -> V {
        match *self.kind(place.t) {
            Kind::Array(element, _) => {
                let t = self.ptr(element);
                V { v: place.p, t }
            }
            _ => self.load(place),
        }
    }

    pub fn truth(&self, value: V) -> V {
        let b = self.builder();
        let v = unsafe {
            match self.kind(value.t) {
                Kind::Bool => return value,
                Kind::Int(..) | Kind::Ptr(_) | Kind::Func(..) => LLVMBuildICmp(
                    b,
                    LLVMIntNE,
                    value.v,
                    LLVMConstNull(self.raw(value.t)),
                    EMPTY,
                ),
                Kind::Float(_) => LLVMBuildFCmp(
                    b,
                    LLVMRealUNE,
                    value.v,
                    LLVMConstNull(self.raw(value.t)),
                    EMPTY,
                ),
                other => panic!("no truth value for {other:?}"),
            }
        };
        V { v, t: BOOL }
    }

    pub fn not(&self, value: V) -> V {
        let c = self.truth(value);
        V {
            v: unsafe { LLVMBuildNot(self.builder(), c.v, EMPTY) },
            t: BOOL,
        }
    }

    /// Bitwise complement.
    pub fn compl(&self, value: V) -> V {
        let value = self.promote(value);
        V {
            v: unsafe { LLVMBuildNot(self.builder(), value.v, EMPTY) },
            t: value.t,
        }
    }

    pub fn neg(&self, value: V) -> V {
        let value = self.promote(value);
        let v = unsafe {
            if self.is_float(value.t) {
                LLVMBuildFNeg(self.builder(), value.v, EMPTY)
            } else {
                LLVMBuildNeg(self.builder(), value.v, EMPTY)
            }
        };
        V { v, t: value.t }
    }

    /// C conversion between scalar types.
    pub fn convert(&self, value: V, to: Ty) -> V {
        if value.t == to {
            return value;
        }
        let b = self.builder();
        let raw = self.raw(to);
        let v = unsafe {
            match (self.kind(value.t), self.kind(to)) {
                (_, Kind::Bool) => return self.truth(value),
                (Kind::Bool, Kind::Int(..)) => LLVMBuildZExt(b, value.v, raw, EMPTY),
                (Kind::Bool, Kind::Float(_)) => LLVMBuildUIToFP(b, value.v, raw, EMPTY),
                (Kind::Int(_, signed), Kind::Int(..)) => {
                    LLVMBuildIntCast2(b, value.v, raw, (*signed).into(), EMPTY)
                }
                (Kind::Int(_, true), Kind::Float(_)) => LLVMBuildSIToFP(b, value.v, raw, EMPTY),
                (Kind::Int(_, false), Kind::Float(_)) => LLVMBuildUIToFP(b, value.v, raw, EMPTY),
                (Kind::Float(_), Kind::Int(_, true)) => LLVMBuildFPToSI(b, value.v, raw, EMPTY),
                (Kind::Float(_), Kind::Int(_, false)) => LLVMBuildFPToUI(b, value.v, raw, EMPTY),
                (Kind::Float(_), Kind::Float(_)) => LLVMBuildFPCast(b, value.v, raw, EMPTY),
                (Kind::Ptr(_) | Kind::Func(..), Kind::Ptr(_) | Kind::Func(..)) => value.v,
                (Kind::Ptr(_), Kind::Int(..)) => LLVMBuildPtrToInt(b, value.v, raw, EMPTY),
                (Kind::Int(..), Kind::Ptr(_)) => LLVMBuildIntToPtr(b, value.v, raw, EMPTY),
                (Kind::Struct(a), Kind::Struct(b_))
                    if self.ir.structs[*a as usize].raw == self.ir.structs[*b_ as usize].raw =>
                {
                    value.v
                }
                (Kind::Array(..), Kind::Array(..)) if self.raw(value.t) == raw => value.v,
                (from, into) => panic!("cannot convert {from:?} to {into:?}"),
            }
        };
        V { v, t: to }
    }

    /// An explicit cast.
    pub fn cast(&self, value: V, to: Ty) -> V {
        self.convert(value, to)
    }

    fn promote(&self, value: V) -> V {
        match self.kind(value.t) {
            Kind::Bool | Kind::Int(8 | 16, _) => self.convert(value, I32),
            _ => value,
        }
    }

    fn common(&self, a: Ty, b: Ty) -> Ty {
        match (self.kind(a).clone(), self.kind(b).clone()) {
            (Kind::Simd(x), Kind::Simd(y)) if x == y => a,
            (Kind::Float(x), Kind::Float(y)) => {
                if x >= y {
                    a
                } else {
                    b
                }
            }
            (Kind::Float(_), _) => a,
            (_, Kind::Float(_)) => b,
            (Kind::Int(x, sx), Kind::Int(y, sy)) => {
                if a == b {
                    a
                } else if sx == sy {
                    if x >= y { a } else { b }
                } else {
                    let (signed, sbits, unsigned, ubits) =
                        if sx { (a, x, b, y) } else { (b, y, a, x) };
                    if ubits >= sbits { unsigned } else { signed }
                }
            }
            (x, y) => panic!("no common type for {x:?} and {y:?}"),
        }
    }

    pub fn arith(&mut self, op: Arith, a: V, b: V) -> V {
        let builder = self.builder();
        if self.is_ptr(a.t) && matches!(op, Arith::Add | Arith::Sub) && !self.is_ptr(b.t) {
            let n = self.convert(b, I64);
            let n = if op == Arith::Sub { self.neg(n) } else { n };
            return V {
                v: self.index(a, n).p,
                t: a.t,
            };
        }
        if self.is_ptr(a.t) && self.is_ptr(b.t) && op == Arith::Sub {
            let size = self.size_of(self.pointee(a.t)).max(1);
            let x = self.convert(a, I64);
            let y = self.convert(b, I64);
            let diff = self.arith(Arith::Sub, x, y);
            let size = self.i64(size as i64);
            return self.arith(Arith::Div, diff, size);
        }
        let a = self.promote(a);
        let b = self.promote(b);
        if matches!(op, Arith::Shl | Arith::Shr) {
            let b = self.convert(b, a.t);
            let signed = self.signed(a.t);
            let v = unsafe {
                match (op, signed) {
                    (Arith::Shl, _) => LLVMBuildShl(builder, a.v, b.v, EMPTY),
                    (_, true) => LLVMBuildAShr(builder, a.v, b.v, EMPTY),
                    (_, false) => LLVMBuildLShr(builder, a.v, b.v, EMPTY),
                }
            };
            return V { v, t: a.t };
        }
        let t = self.common(a.t, b.t);
        let x = self.convert(a, t).v;
        let y = self.convert(b, t).v;
        let float = self.is_float(t);
        let signed = self.signed(t);
        let v = unsafe {
            match op {
                Arith::Add if float => LLVMBuildFAdd(builder, x, y, EMPTY),
                Arith::Sub if float => LLVMBuildFSub(builder, x, y, EMPTY),
                Arith::Mul if float => LLVMBuildFMul(builder, x, y, EMPTY),
                Arith::Div if float => LLVMBuildFDiv(builder, x, y, EMPTY),
                Arith::Rem if float => LLVMBuildFRem(builder, x, y, EMPTY),
                Arith::Add => LLVMBuildAdd(builder, x, y, EMPTY),
                Arith::Sub => LLVMBuildSub(builder, x, y, EMPTY),
                Arith::Mul => LLVMBuildMul(builder, x, y, EMPTY),
                Arith::Div if signed => LLVMBuildSDiv(builder, x, y, EMPTY),
                Arith::Div => LLVMBuildUDiv(builder, x, y, EMPTY),
                Arith::Rem if signed => LLVMBuildSRem(builder, x, y, EMPTY),
                Arith::Rem => LLVMBuildURem(builder, x, y, EMPTY),
                Arith::And => LLVMBuildAnd(builder, x, y, EMPTY),
                Arith::Or => LLVMBuildOr(builder, x, y, EMPTY),
                Arith::Xor => LLVMBuildXor(builder, x, y, EMPTY),
                Arith::Shl | Arith::Shr => unreachable!(),
            }
        };
        V { v, t }
    }

    pub fn add(&mut self, a: V, b: V) -> V {
        self.arith(Arith::Add, a, b)
    }

    pub fn sub(&mut self, a: V, b: V) -> V {
        self.arith(Arith::Sub, a, b)
    }

    pub fn mul(&mut self, a: V, b: V) -> V {
        self.arith(Arith::Mul, a, b)
    }

    pub fn div(&mut self, a: V, b: V) -> V {
        self.arith(Arith::Div, a, b)
    }

    pub fn rem(&mut self, a: V, b: V) -> V {
        self.arith(Arith::Rem, a, b)
    }

    pub fn band(&mut self, a: V, b: V) -> V {
        if self.kind(a.t) == &Kind::Bool && self.kind(b.t) == &Kind::Bool {
            return V {
                v: unsafe { LLVMBuildAnd(self.builder(), a.v, b.v, EMPTY) },
                t: BOOL,
            };
        }
        self.arith(Arith::And, a, b)
    }

    pub fn bor(&mut self, a: V, b: V) -> V {
        if self.kind(a.t) == &Kind::Bool && self.kind(b.t) == &Kind::Bool {
            return V {
                v: unsafe { LLVMBuildOr(self.builder(), a.v, b.v, EMPTY) },
                t: BOOL,
            };
        }
        self.arith(Arith::Or, a, b)
    }

    pub fn shl(&mut self, a: V, b: V) -> V {
        self.arith(Arith::Shl, a, b)
    }

    pub fn shr(&mut self, a: V, b: V) -> V {
        self.arith(Arith::Shr, a, b)
    }

    pub fn cmp(&self, op: Cmp, a: V, b: V) -> V {
        let builder = self.builder();
        let v = unsafe {
            if self.is_ptr(a.t) || self.is_ptr(b.t) {
                let pred = match op {
                    Cmp::Eq => LLVMIntEQ,
                    Cmp::Ne => LLVMIntNE,
                    Cmp::Lt => LLVMIntULT,
                    Cmp::Le => LLVMIntULE,
                    Cmp::Gt => LLVMIntUGT,
                    Cmp::Ge => LLVMIntUGE,
                };
                let y = if self.is_ptr(b.t) {
                    b.v
                } else {
                    LLVMConstNull(self.raw(a.t))
                };
                let x = if self.is_ptr(a.t) {
                    a.v
                } else {
                    LLVMConstNull(self.raw(b.t))
                };
                LLVMBuildICmp(builder, pred, x, y, EMPTY)
            } else {
                let a = self.promote(a);
                let b = self.promote(b);
                let t = self.common(a.t, b.t);
                let x = self.convert(a, t).v;
                let y = self.convert(b, t).v;
                if let Kind::Simd(lanes) = *self.kind(t) {
                    let pred = match op {
                        Cmp::Eq => LLVMRealOEQ,
                        Cmp::Ne => LLVMRealUNE,
                        _ => panic!("unsupported SIMD comparison {op:?}"),
                    };
                    let mask = LLVMBuildFCmp(builder, pred, x, y, EMPTY);
                    let name = if op == Cmp::Ne {
                        c"llvm.vector.reduce.or"
                    } else {
                        c"llvm.vector.reduce.and"
                    };
                    let id = LLVMLookupIntrinsicID(name.as_ptr(), name.count_bytes());
                    let mut vec_ty = LLVMVectorType(self.o.int(1), u32::from(lanes));
                    let f = LLVMGetIntrinsicDeclaration(self.o.module, id, &mut vec_ty, 1);
                    let mut args = [mask];
                    LLVMBuildCall2(
                        builder,
                        LLVMGlobalGetValueType(f),
                        f,
                        args.as_mut_ptr(),
                        1,
                        EMPTY,
                    )
                } else if self.is_float(t) {
                    let pred = match op {
                        Cmp::Eq => LLVMRealOEQ,
                        Cmp::Ne => LLVMRealUNE,
                        Cmp::Lt => LLVMRealOLT,
                        Cmp::Le => LLVMRealOLE,
                        Cmp::Gt => LLVMRealOGT,
                        Cmp::Ge => LLVMRealOGE,
                    };
                    LLVMBuildFCmp(builder, pred, x, y, EMPTY)
                } else {
                    let signed = self.signed(t);
                    let pred = match (op, signed) {
                        (Cmp::Eq, _) => LLVMIntEQ,
                        (Cmp::Ne, _) => LLVMIntNE,
                        (Cmp::Lt, true) => LLVMIntSLT,
                        (Cmp::Lt, false) => LLVMIntULT,
                        (Cmp::Le, true) => LLVMIntSLE,
                        (Cmp::Le, false) => LLVMIntULE,
                        (Cmp::Gt, true) => LLVMIntSGT,
                        (Cmp::Gt, false) => LLVMIntUGT,
                        (Cmp::Ge, true) => LLVMIntSGE,
                        (Cmp::Ge, false) => LLVMIntUGE,
                    };
                    LLVMBuildICmp(builder, pred, x, y, EMPTY)
                }
            }
        };
        V { v, t: BOOL }
    }

    pub fn eq(&self, a: V, b: V) -> V {
        self.cmp(Cmp::Eq, a, b)
    }

    pub fn ne(&self, a: V, b: V) -> V {
        self.cmp(Cmp::Ne, a, b)
    }

    pub fn lt(&self, a: V, b: V) -> V {
        self.cmp(Cmp::Lt, a, b)
    }

    pub fn le(&self, a: V, b: V) -> V {
        self.cmp(Cmp::Le, a, b)
    }

    pub fn gt(&self, a: V, b: V) -> V {
        self.cmp(Cmp::Gt, a, b)
    }

    pub fn ge(&self, a: V, b: V) -> V {
        self.cmp(Cmp::Ge, a, b)
    }

    /// Eager `cond ? a : b` for operands without effects.
    pub fn select(&self, cond: V, a: V, b: V) -> V {
        let c = self.truth(cond);
        let b = self.convert(b, a.t);
        V {
            v: unsafe { LLVMBuildSelect(self.builder(), c.v, a.v, b.v, EMPTY) },
            t: a.t,
        }
    }

    /// Lazy `cond ? a : b`.
    pub fn ternary(
        &mut self,
        cond: V,
        a: impl FnOnce(&mut Self) -> V,
        b: impl FnOnce(&mut Self) -> V,
    ) -> V {
        let c = self.truth(cond);
        let yes = self.new_block();
        let no = self.new_block();
        let end = self.new_block();
        unsafe { LLVMBuildCondBr(self.builder(), c.v, yes, no) };
        self.at(yes);
        let x = a(self);
        let x_end = self.current();
        self.at(no);
        let y = b(self);
        let t = if x.t == y.t || !self.is_arith(x.t) || !self.is_arith(y.t) {
            x.t
        } else {
            self.common(self.promote_ty(x.t), self.promote_ty(y.t))
        };
        let y = self.convert(y, t);
        let y_end = self.current();
        unsafe { LLVMBuildBr(self.builder(), end) };
        self.at(x_end);
        let x = self.convert(x, t);
        let x_end = self.current();
        unsafe { LLVMBuildBr(self.builder(), end) };
        self.at(end);
        unsafe {
            let ty = if self.indirect(t) {
                self.raw(PVOID)
            } else {
                self.raw(t)
            };
            let phi = LLVMBuildPhi(self.builder(), ty, EMPTY);
            LLVMAddIncoming(phi, [x.v, y.v].as_mut_ptr(), [x_end, y_end].as_mut_ptr(), 2);
            V { v: phi, t }
        }
    }

    fn is_arith(&self, ty: Ty) -> bool {
        matches!(
            self.kind(ty),
            Kind::Int(..) | Kind::Bool | Kind::Float(_) | Kind::Simd(_)
        )
    }

    fn promote_ty(&self, ty: Ty) -> Ty {
        match self.kind(ty) {
            Kind::Bool | Kind::Int(8 | 16, _) => I32,
            _ => ty,
        }
    }

    /// Short-circuit `a && b`.
    pub fn and(&mut self, a: V, b: impl FnOnce(&mut Self) -> V) -> V {
        let a = self.truth(a);
        let fals = self.bool(false);
        self.ternary(
            a,
            |g| {
                let b = b(g);
                g.truth(b)
            },
            |_| fals,
        )
    }

    /// Short-circuit `a || b`.
    pub fn or(&mut self, a: V, b: impl FnOnce(&mut Self) -> V) -> V {
        let a = self.truth(a);
        let tru = self.bool(true);
        self.ternary(
            a,
            |_| tru,
            |g| {
                let b = b(g);
                g.truth(b)
            },
        )
    }

    /// `place.name`
    pub fn field(&self, place: L, name: &str) -> V {
        self.load(self.member(place, name))
    }

    /// `pointer->name`
    pub fn follow(&self, pointer: V, name: &str) -> V {
        self.load(self.arrow(pointer, name))
    }

    /// `++place`, returning the new value.
    pub fn inc(&mut self, place: L) -> V {
        let v = self.load(place);
        let next = if self.is_ptr(v.t) {
            self.arith(Arith::Add, v, self.i64(1))
        } else {
            let one = self.int(v.t, 1);
            self.arith(Arith::Add, v, one)
        };
        let next = self.convert(next, place.t);
        self.store(place, next);
        next
    }

    /// `++row`. A table never holds 2^32 rows, which lets LLVM keep one 64-bit
    /// index in a loop.
    pub fn next_row(&self, place: L) -> V {
        let row = self.load(place);
        let one = self.int(row.t, 1);
        let next = V {
            v: unsafe { LLVMBuildNUWAdd(self.builder(), row.v, one.v, EMPTY) },
            t: row.t,
        };
        self.store(place, next);
        next
    }

    /// `place++`, returning the old value.
    pub fn post_inc(&mut self, place: L) -> V {
        let v = self.load(place);
        let next = if self.is_ptr(v.t) {
            self.arith(Arith::Add, v, self.i64(1))
        } else {
            let one = self.int(v.t, 1);
            self.arith(Arith::Add, v, one)
        };
        let next = self.convert(next, place.t);
        self.store(place, next);
        v
    }

    pub fn dec(&mut self, place: L) -> V {
        let v = self.load(place);
        let one = self.int(v.t, 1);
        let next = self.arith(Arith::Sub, v, one);
        let next = self.convert(next, place.t);
        self.store(place, next);
        next
    }

    pub fn post_dec(&mut self, place: L) -> V {
        let v = self.load(place);
        let one = self.int(v.t, 1);
        let next = self.arith(Arith::Sub, v, one);
        let next = self.convert(next, place.t);
        self.store(place, next);
        v
    }

    /// `place op= value`
    pub fn compound(&mut self, op: Arith, place: L, value: V) {
        let v = self.load(place);
        let next = self.arith(op, v, value);
        self.assign(place, next);
    }

    // Calls

    pub fn call(&mut self, name: &str, args: &[V]) -> V {
        let sym = self.fn_sym(name);
        self.call_sym(&sym, args)
    }

    pub fn call_sym(&self, sym: &FnSym, args: &[V]) -> V {
        self.invoke(sym, args, None)
    }

    pub fn call_into(&self, name: &str, args: &[V], dest: L) {
        let sym = self.fn_sym(name);
        debug_assert!(self.indirect(sym.ret) && dest.t == sym.ret);
        self.invoke(&sym, args, Some(dest));
    }

    fn invoke(&self, sym: &FnSym, args: &[V], dest: Option<L>) -> V {
        assert_eq!(
            args.len(),
            sym.params.len(),
            "argument count for {:?}",
            unsafe { std::ffi::CStr::from_ptr(LLVMGetValueName2(sym.v, &mut 0)) }
        );
        let b = self.builder();
        let Some(abi) = &sym.abi else {
            let mut raw: Vec<_> = args
                .iter()
                .zip(&sym.params)
                .map(|(&a, &t)| self.convert(a, t).v)
                .collect();
            let v = unsafe {
                LLVMBuildCall2(
                    b,
                    LLVMGlobalGetValueType(sym.v),
                    sym.v,
                    raw.as_mut_ptr(),
                    raw.len() as u32,
                    EMPTY,
                )
            };
            return V { v, t: sym.ret };
        };
        let mut raw = Vec::new();
        let mut result = None;
        if let Pass::Memory = abi.ret {
            let place = dest.unwrap_or_else(|| self.temp(sym.ret));
            raw.push(place.p);
            result = Some(place);
        }
        for ((&a, &t), pass) in args.iter().zip(&sym.params).zip(&abi.params) {
            match pass {
                Pass::Direct => raw.push(self.convert(a, t).v),
                Pass::Split(parts) => {
                    let place = self.spill(self.convert(a, t));
                    for &(offset, ty) in parts {
                        unsafe {
                            let mut index = self.o.number(64, offset);
                            let p = LLVMBuildInBoundsGEP2(
                                b,
                                self.o.int(8),
                                place.p,
                                &mut index,
                                1,
                                EMPTY,
                            );
                            raw.push(LLVMBuildLoad2(b, ty, p, EMPTY));
                        }
                    }
                }
                Pass::Memory if self.indirect(t) && (!abi.external || self.align_of(t) >= 8) => {
                    raw.push(self.image_place(a).p)
                }
                Pass::Memory => {
                    let slot = self.spill(self.convert(a, t));
                    unsafe {
                        LLVMSetAlignment(slot.p, self.align_of(t).max(8) as u32);
                    }
                    raw.push(slot.p);
                }
            }
        }
        let v = unsafe {
            LLVMBuildCall2(
                b,
                LLVMGlobalGetValueType(sym.v),
                sym.v,
                raw.as_mut_ptr(),
                raw.len() as u32,
                EMPTY,
            )
        };
        // SysV aggregate passing is a call-site contract. LLVM does not
        // infer byval or sret from the declaration when lowering a call.
        unsafe {
            for index in 0..=raw.len() as u32 {
                let count = LLVMGetAttributeCountAtIndex(sym.v, index);
                if count == 0 {
                    continue;
                }
                let mut attrs = vec![std::ptr::null_mut(); count as usize];
                LLVMGetAttributesAtIndex(sym.v, index, attrs.as_mut_ptr());
                for a in attrs {
                    LLVMAddCallSiteAttribute(v, index, a);
                }
            }
        }
        match &abi.ret {
            Pass::Direct => V { v, t: sym.ret },
            Pass::Memory => self.load(result.unwrap()),
            Pass::Split(parts) => {
                let place = self.temp(sym.ret);
                for (i, &(offset, _)) in parts.iter().enumerate() {
                    unsafe {
                        let item = if parts.len() == 1 {
                            v
                        } else {
                            LLVMBuildExtractValue(b, v, i as u32, EMPTY)
                        };
                        let mut index = self.o.number(64, offset);
                        let p =
                            LLVMBuildInBoundsGEP2(b, self.o.int(8), place.p, &mut index, 1, EMPTY);
                        LLVMBuildStore(b, item, p);
                    }
                }
                self.load(place)
            }
        }
    }

    /// Call through a function pointer of type `fn_ty`.
    pub fn call_ptr(&self, callee: V, fn_ty: Ty, args: &[V]) -> V {
        let Kind::Func(ret, params) = self.kind(fn_ty).clone() else {
            panic!("not a function type")
        };
        let result = self.indirect(ret).then(|| self.temp(ret));
        let mut types = Vec::new();
        let mut values = Vec::new();
        if let Some(place) = result {
            types.push(self.raw(PVOID));
            values.push(place.p);
        }
        for (&ty, &arg) in params.iter().zip(args) {
            if self.indirect(ty) {
                types.push(self.raw(PVOID));
                values.push(self.image_place(arg).p);
            } else {
                types.push(self.raw(ty));
                values.push(self.convert(arg, ty).v);
            }
        }
        unsafe {
            let output = if result.is_some() { VOID } else { ret };
            let ty = LLVMFunctionType(self.raw(output), types.as_mut_ptr(), types.len() as u32, 0);
            let v = LLVMBuildCall2(
                self.builder(),
                ty,
                callee.v,
                values.as_mut_ptr(),
                values.len() as u32,
                EMPTY,
            );
            LLVMAddCallSiteAttribute(
                v,
                llvm_sys::LLVMAttributeFunctionIndex,
                self.attribute("nounwind", 0),
            );
            if let Some(place) = result {
                let kind = LLVMGetEnumAttributeKindForName(c"sret".as_ptr(), 4);
                LLVMAddCallSiteAttribute(
                    v,
                    1,
                    LLVMCreateTypeAttribute(self.o.context, kind, self.mem(ret)),
                );
                self.load(place)
            } else {
                V { v, t: ret }
            }
        }
    }

    pub fn memcpy(&self, dst: V, src: V, size: V) {
        let n = self.convert(size, U64);
        unsafe { LLVMBuildMemCpy(self.builder(), dst.v, 1, src.v, 1, n.v) };
    }

    pub fn memmove(&self, dst: V, src: V, size: V) {
        let n = self.convert(size, U64);
        unsafe { LLVMBuildMemMove(self.builder(), dst.v, 1, src.v, 1, n.v) };
    }

    pub fn memset(&self, dst: V, byte: u8, size: V) {
        let n = self.convert(size, U64);
        unsafe { LLVMBuildMemSet(self.builder(), dst.v, self.o.number(8, byte.into()), n.v, 1) };
    }

    /// Copy a whole place.
    pub fn copy(&self, dst: L, src: L) {
        if dst.p == src.p {
            return;
        }
        let size = self.size_of(src.t);
        if size != 0 {
            let n = self.u64(size);
            unsafe {
                let copy = LLVMBuildMemCpy(
                    self.builder(),
                    dst.p,
                    self.align_of(dst.t) as u32,
                    src.p,
                    self.align_of(src.t) as u32,
                    n.v,
                );
                if self.plain(dst.t) && self.plain(src.t) {
                    self.tag_access(copy, dst);
                }
            };
        }
    }

    /// Zero a whole place.
    pub fn clear(&self, place: L) {
        let size = self.size_of(place.t);
        if size != 0 {
            let n = self.u64(size);
            unsafe {
                LLVMBuildMemSet(
                    self.builder(),
                    place.p,
                    self.o.number(8, 0),
                    n.v,
                    self.align_of(place.t) as u32,
                )
            };
        }
    }

    /// A compound literal: a temporary place.
    pub fn temp(&self, ty: Ty) -> L {
        L {
            tag: None,
            p: self.slot(ty),
            t: ty,
        }
    }

    /// A temporary holding `value`.
    pub fn spill(&self, value: V) -> L {
        let place = self.temp(value.t);
        self.store(place, value);
        place
    }

    /// A struct value from named fields; the rest are zero.
    pub fn record(&self, ty: Ty, fields: &[(&str, V)]) -> V {
        let place = self.temp(ty);
        self.clear(place);
        for &(name, value) in fields {
            self.assign(self.member(place, name), value);
        }
        self.load(place)
    }
}
