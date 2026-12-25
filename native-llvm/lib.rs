//! LLVM operations missing from its C API.
use llvm_sys::prelude::{LLVMMemoryBufferRef, LLVMModuleRef};
use std::ffi::c_void;

unsafe extern "C" {
    pub fn recs_split(
        module: LLVMModuleRef,
        count: u32,
        emit: extern "C" fn(LLVMModuleRef, *mut c_void),
        context: *mut c_void,
    );
    pub fn recs_thin_object(module: LLVMModuleRef) -> LLVMMemoryBufferRef;
}
