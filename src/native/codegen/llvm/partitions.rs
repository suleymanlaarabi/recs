//! Compile the program together with its runtime. The bridge partitions the
//! merged module and owns every LLVM handle it creates.
use super::*;
use recs_llvm::{Bytes, recs_compile};
use std::ffi::c_void;
use std::path::Path;

extern "C" fn collect(context: *mut c_void, data: *const c_char, size: usize) {
    // The bridge calls back on the thread that owns the vector.
    unsafe {
        let objects = &mut *context.cast::<Vec<Vec<u8>>>();
        objects.push(std::slice::from_raw_parts(data.cast(), size).to_vec());
    }
}

impl Object {
    /// Compile a prepared module. Return one ELF object per partition. `remarks` is the path prefix of the
    /// vectorization remarks.
    pub(super) fn compile(
        self,
        opt: Optimization,
        archives: &[&[u8]],
        hot: &[u8],
        remarks: Option<&Path>,
    ) -> Result<Vec<Vec<u8>>> {
        let archives: Vec<_> = archives.iter().map(|bytes| Bytes::new(bytes)).collect();
        let level = match opt {
            Optimization::O0 => 0,
            Optimization::O1 => 1,
            Optimization::O3 => 3,
        };
        let mut objects: Vec<Vec<u8>> = Vec::new();
        unsafe {
            let error = recs_compile(
                self.module,
                archives.as_ptr(),
                archives.len(),
                Bytes::new(hot),
                level,
                Bytes::new(remarks.map_or(&[], |path| path.as_os_str().as_encoded_bytes())),
                collect,
                (&raw mut objects).cast(),
            );
            if !error.is_null() {
                return Err(message(error));
            }
        }
        Ok(objects)
    }
}
