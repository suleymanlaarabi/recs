//! LLVM operations missing from its C API.
use llvm_sys::prelude::{LLVMModuleRef, LLVMValueRef};
use std::ffi::{c_char, c_void};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    data: *const c_char,
    size: usize,
}

impl Bytes {
    /// The caller keeps `bytes` alive while the result is in use.
    pub fn new(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr().cast(),
            size: bytes.len(),
        }
    }
}

unsafe extern "C" {
    /// Merge the runtime archives into `module` at level 3, optimize and emit it in
    /// parallel. `collect` receives each object on the calling thread. The
    /// result is null or an LLVM message.
    pub fn recs_compile(
        module: LLVMModuleRef,
        archives: *const Bytes,
        count: usize,
        hot: Bytes,
        level: u32,
        remarks: Bytes,
        collect: extern "C" fn(*mut c_void, *const c_char, usize),
        context: *mut c_void,
    ) -> *mut c_char;

    /// Put a global variable out of the 2 GiB that ordinary code reaches.
    pub fn recs_set_large(global: LLVMValueRef);
}
