//! LLVM owns each module on one thread. Only serialized partitions cross threads.
use super::*;
use llvm_sys::{
    bit_reader::LLVMParseBitcodeInContext2, bit_writer::LLVMWriteBitcodeToMemoryBuffer,
};
use std::ffi::c_void;

unsafe extern "C" {
    fn recs_split(
        module: LLVMModuleRef,
        count: u32,
        emit: extern "C" fn(LLVMModuleRef, *mut c_void),
        context: *mut c_void,
    );
    fn recs_thin_object(module: LLVMModuleRef) -> LLVMMemoryBufferRef;
}

unsafe fn take(buffer: LLVMMemoryBufferRef) -> Vec<u8> {
    unsafe {
        let data = std::slice::from_raw_parts(
            LLVMGetBufferStart(buffer).cast(),
            LLVMGetBufferSize(buffer),
        )
        .to_vec();
        LLVMDisposeMemoryBuffer(buffer);
        data
    }
}

extern "C" fn collect(module: LLVMModuleRef, context: *mut c_void) {
    // SplitModule calls synchronously, with a temporary module in the original context.
    unsafe {
        let parts = &mut *context.cast::<Vec<Vec<u8>>>();
        parts.push(take(LLVMWriteBitcodeToMemoryBuffer(module)));
    }
}

impl Object {
    fn code(self, opt: Optimization) -> Result<Vec<u8>> {
        let thin = matches!(opt, Optimization::O3);
        self.optimize(opt, thin)?;
        if thin {
            Ok(unsafe { take(recs_thin_object(self.module)) })
        } else {
            self.finish()
        }
    }

    fn from_bitcode(bytes: &[u8], opt: Optimization) -> Result<Self> {
        let mut o = Self::new(opt)?;
        unsafe {
            let buffer =
                LLVMCreateMemoryBufferWithMemoryRange(bytes.as_ptr().cast(), bytes.len(), EMPTY, 0);
            let mut module = null_mut();
            let status = LLVMParseBitcodeInContext2(o.context, buffer, &mut module);
            LLVMDisposeMemoryBuffer(buffer);
            if status != 0 {
                return Err("invalid LLVM partition".into());
            }
            LLVMDisposeModule(o.module);
            o.module = module;
        }
        Ok(o)
    }

    pub(super) fn compile(self, opt: Optimization) -> Result<Vec<Vec<u8>>> {
        let mut blocks = 0usize;
        unsafe {
            let mut f = LLVMGetFirstFunction(self.module);
            while !f.is_null() {
                blocks += LLVMCountBasicBlocks(f) as usize;
                f = LLVMGetNextFunction(f);
            }
        }
        // Amortize cloning and serialization, bound simultaneous optimizer memory.
        let workers = (blocks / 2000)
            .min(8)
            .min(std::thread::available_parallelism().map_or(1, usize::from));
        self.prepare(opt)?;
        if workers < 2 {
            return Ok(vec![self.code(opt)?]);
        }
        let mut parts: Vec<Vec<u8>> = Vec::with_capacity(workers);
        unsafe {
            recs_split(
                self.module,
                workers as u32,
                collect,
                (&raw mut parts).cast(),
            );
        }
        drop(self);
        std::thread::scope(|scope| {
            let jobs: Vec<_> = parts
                .into_iter()
                .map(|bytes| {
                    scope.spawn(move || {
                        let part = Self::from_bitcode(&bytes, opt)?;
                        drop(bytes);
                        part.code(opt)
                    })
                })
                .collect();
            jobs.into_iter().map(|job| job.join().unwrap()).collect()
        })
    }
}
