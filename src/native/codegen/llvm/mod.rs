//! Direct LLVM object generation. Each emission owns one context. No LLVM
//! handles escape into the frontend or the object. The emitter follows the
//! structure of the program plan: one module per planned service.
mod archetype_queries;
mod archetypes;
mod artifact;
mod audio;
mod batches;
mod cadences;
mod cg;
mod changes;
mod commands;
mod dense_queries;
mod dynamic_world;
mod engine;
mod engine_calls;
mod engine_cells;
mod engine_meshes;
mod engine_tree;
mod events;
mod host;
mod loans;
mod migration;
mod pair_commands;
mod pair_queries;
mod partitions;
mod persist;
mod profile;
mod program;
mod projections;
mod publication;
mod query;
mod ready;
mod relations;
mod row_kernels;
mod row_reactions;
mod scalar;
mod spawn_batches;
mod state;
mod steps;
#[cfg(test)]
mod tests;
mod theme;
mod tween;
#[cfg(test)]
pub(in crate::native) use tests::{
    Build, build_program, engine_probe, inspect_source, run_build, run_with_limit as run_source,
};
mod values;
mod world;

use super::{Optimization, Target};
use crate::ir::{Constant, Type};
use crate::native::{low::*, verify::Verified};
use crate::source::Source;
use cg::*;
use llvm_sys::{
    LLVMLinkage, analysis::*, core::*, error::*, prelude::*, target::*, target_machine::*,
    transforms::pass_builder::*,
};
use std::ffi::{CStr, c_char};
use std::ptr::null_mut;
use std::sync::Once;

type Result<T> = std::result::Result<T, String>;
type Value = LLVMValueRef;
const EMPTY: *const c_char = c"".as_ptr();

struct Object {
    target: Target,
    engine: Option<engine::EngineLink>,
    context: LLVMContextRef,
    module: LLVMModuleRef,
    builder: LLVMBuilderRef,
    machine: LLVMTargetMachineRef,
    layout: LLVMTargetDataRef,
    tables: std::cell::RefCell<Vec<super::data::Table>>,
    strings: std::cell::RefCell<std::collections::HashMap<Vec<u8>, Value>>,
    records: Vec<LLVMTypeRef>,
    arrays: Vec<LLVMTypeRef>,
}

impl Drop for Object {
    fn drop(&mut self) {
        unsafe {
            LLVMDisposeBuilder(self.builder);
            LLVMDisposeModule(self.module);
            LLVMDisposeTargetData(self.layout);
            LLVMDisposeTargetMachine(self.machine);
            LLVMContextDispose(self.context);
        }
    }
}

unsafe fn message(raw: *mut c_char) -> String {
    if raw.is_null() {
        return "LLVM returned no diagnostic".into();
    }
    unsafe {
        let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
        LLVMDisposeMessage(raw);
        text
    }
}

impl Object {
    fn new(opt: Optimization, platform: Target) -> Result<Self> {
        static INIT: Once = Once::new();
        INIT.call_once(|| unsafe {
            LLVMInitializeX86TargetInfo();
            LLVMInitializeX86Target();
            LLVMInitializeX86TargetMC();
            LLVMInitializeX86AsmPrinter();
            LLVMInitializeX86Disassembler();
            LLVMInitializeWebAssemblyTargetInfo();
            LLVMInitializeWebAssemblyTarget();
            LLVMInitializeWebAssemblyTargetMC();
            LLVMInitializeWebAssemblyAsmPrinter();
        });
        unsafe {
            let triple = platform.triple();
            let mut target = null_mut();
            let mut error = null_mut();
            if LLVMGetTargetFromTriple(triple.as_ptr(), &mut target, &mut error) != 0 {
                return Err(message(error));
            }
            use LLVMCodeGenOptLevel::*;
            let level = match opt {
                Optimization::O0 => LLVMCodeGenLevelNone,
                Optimization::O1 => LLVMCodeGenLevelLess,
                Optimization::O3 => LLVMCodeGenLevelAggressive,
            };
            let machine = LLVMCreateTargetMachine(
                target,
                triple.as_ptr(),
                platform.cpu().as_ptr(),
                platform.features().as_ptr(),
                level,
                match platform {
                    Target::Linux => LLVMRelocMode::LLVMRelocPIC,
                    Target::Web => LLVMRelocMode::LLVMRelocStatic,
                },
                LLVMCodeModel::LLVMCodeModelSmall,
            );
            if machine.is_null() {
                return Err(format!("cannot create the target machine for {platform:?}"));
            }
            let context = LLVMContextCreate();
            let module = LLVMModuleCreateWithNameInContext(c"recs".as_ptr(), context);
            let triple = LLVMGetTargetMachineTriple(machine);
            LLVMSetTarget(module, triple);
            LLVMDisposeMessage(triple);
            let layout = LLVMCreateTargetDataLayout(machine);
            LLVMSetModuleDataLayout(module, layout);
            let builder = LLVMCreateBuilderInContext(context);
            Ok(Self {
                target: platform,
                engine: None,
                context,
                module,
                builder,
                machine,
                layout,
                tables: Default::default(),
                strings: Default::default(),
                records: Vec::new(),
                arrays: Vec::new(),
            })
        }
    }

    /// See `TestHooks::export`.
    #[cfg(test)]
    fn export_program(&self) {
        unsafe {
            let mut global = LLVMGetFirstGlobal(self.module);
            while !global.is_null() {
                if LLVMGetLinkage(global) == LLVMLinkage::LLVMInternalLinkage {
                    LLVMSetLinkage(global, LLVMLinkage::LLVMExternalLinkage);
                }
                global = LLVMGetNextGlobal(global);
            }
            let mut function = LLVMGetFirstFunction(self.module);
            while !function.is_null() {
                let mut length = 0;
                let name = LLVMGetValueName2(function, &mut length);
                if std::slice::from_raw_parts(name.cast::<u8>(), length) == b"main" {
                    LLVMSetValueName2(function, c"recs_delivery_main".as_ptr(), 18);
                } else if LLVMGetLinkage(function) == LLVMLinkage::LLVMInternalLinkage {
                    LLVMSetLinkage(function, LLVMLinkage::LLVMExternalLinkage);
                }
                function = LLVMGetNextFunction(function);
            }
        }
    }

    /// Define the prepared tables in the module instead of a separate ELF object.
    fn embed_tables(&self) {
        for table in self.tables.take() {
            let name = std::ffi::CString::new(table.name).unwrap();
            unsafe {
                let global = LLVMGetNamedGlobal(self.module, name.as_ptr());
                assert!(!global.is_null(), "undeclared table {name:?}");
                let init = LLVMConstStringInContext2(
                    self.context,
                    table.bytes.as_ptr().cast(),
                    table.bytes.len(),
                    1,
                );
                // The declaration has the type of its rows, not of the bytes.
                let data = LLVMAddGlobal(self.module, LLVMTypeOf(init), c"".as_ptr());
                LLVMSetInitializer(data, init);
                LLVMSetAlignment(data, table.align as u32);
                LLVMSetGlobalConstant(data, table.read_only.into());
                LLVMSetLinkage(data, LLVMLinkage::LLVMInternalLinkage);
                LLVMReplaceAllUsesWith(global, data);
                LLVMDeleteGlobal(global);
                LLVMSetValueName2(data, name.as_ptr(), name.as_bytes().len());
            }
        }
    }

    fn verify(&self) -> Result<()> {
        unsafe {
            let mut error = null_mut();
            let status = LLVMVerifyModule(
                self.module,
                LLVMVerifierFailureAction::LLVMReturnStatusAction,
                &mut error,
            );
            if status != 0 {
                return Err(message(error));
            }
            LLVMDisposeMessage(error);
            Ok(())
        }
    }

    // Direct callees must still have bodies when LLVM enforces the inline
    // contract. Scalarize both arguments and the temporaries exposed by inlining,
    // so that partitions weigh bodies by the work they represent.
    fn prepare(&self, opt: Optimization) -> Result<()> {
        self.verify()?;
        self.run_passes(match opt {
            Optimization::O0 => c"always-inline",
            Optimization::O1 | Optimization::O3 => {
                c"function(sroa),always-inline,function(sroa,simplifycfg)"
            }
        })
    }

    fn optimize(&self, opt: Optimization) -> Result<()> {
        let passes = match opt {
            Optimization::O0 => c"default<O0>",
            Optimization::O1 => c"default<O1>",
            Optimization::O3 => c"default<O3>",
        };
        self.run_passes(passes)
    }

    fn run_passes(&self, passes: &CStr) -> Result<()> {
        unsafe {
            let options = LLVMCreatePassBuilderOptions();
            let error = LLVMRunPasses(self.module, passes.as_ptr(), self.machine, options);
            LLVMDisposePassBuilderOptions(options);
            if !error.is_null() {
                let raw = LLVMGetErrorMessage(error);
                let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
                LLVMDisposeErrorMessage(raw);
                return Err(text);
            }
        }
        #[cfg(any(test, debug_assertions))]
        self.verify()?;
        Ok(())
    }

    fn inspect(&self) -> String {
        unsafe { message(LLVMPrintModuleToString(self.module)) }
    }

    #[cfg(test)]
    fn finish(self) -> Result<Vec<u8>> {
        unsafe {
            let mut buffer = null_mut();
            let mut error = null_mut();
            if LLVMTargetMachineEmitToMemoryBuffer(
                self.machine,
                self.module,
                LLVMCodeGenFileType::LLVMObjectFile,
                &mut error,
                &mut buffer,
            ) != 0
            {
                return Err(message(error));
            }
            let bytes = std::slice::from_raw_parts(
                LLVMGetBufferStart(buffer).cast(),
                LLVMGetBufferSize(buffer),
            )
            .to_vec();
            LLVMDisposeMemoryBuffer(buffer);
            Ok(bytes)
        }
    }

    fn int(&self, bits: u32) -> LLVMTypeRef {
        unsafe { LLVMIntTypeInContext(self.context, bits) }
    }

    fn number(&self, bits: u32, n: u64) -> Value {
        Self::integer(self.int(bits), n)
    }

    // Canonicalize signed literals and guard bounds to the target width.
    // Wide inputs can fold incorrectly when compared as narrow integers.
    fn integer(ty: LLVMTypeRef, n: u64) -> Value {
        unsafe {
            let width = LLVMGetIntTypeWidth(ty);
            LLVMConstInt(ty, n & (u64::MAX >> (64 - width)), 0)
        }
    }

    fn check_layouts(&mut self, m: &Module<'_>) -> Result<()> {
        unsafe {
            let ptr = LLVMPointerTypeInContext(self.context, 0);
            let record = |fields: &mut [LLVMTypeRef]| {
                LLVMStructTypeInContext(self.context, fields.as_mut_ptr(), fields.len() as u32, 0)
            };
            let string = record(&mut [ptr, self.int(64), ptr]);
            let check = |ty, raw| {
                let expected = m.layouts.get(ty);
                if LLVMABISizeOfType(self.layout, raw) != expected.size
                    || u64::from(LLVMABIAlignmentOfType(self.layout, raw)) != expected.align
                {
                    return Err(format!("target layout mismatch for {ty:?}"));
                }
                Ok(())
            };
            check(Type::String, string)?;
            for i in 0..3 {
                if LLVMOffsetOfElement(self.layout, string, i) != 8 * u64::from(i) {
                    return Err("string ABI mismatch".into());
                }
            }
            let mut records = vec![null_mut(); m.records.len()];
            for &id in &m.layouts.order {
                let range = m.records[id.index()].clone();
                let mut fields = Vec::new();
                for index in range.clone() {
                    let mut ty = m.field_types[index as usize];
                    let mut arrays = Vec::new();
                    while let Type::Array(id) = ty {
                        let array = m.layouts.arrays[id.index()];
                        arrays.push((ty, array.length));
                        ty = array.element;
                    }
                    let mut raw = match ty {
                        Type::Unit | Type::Bool | Type::Enum(_) => self.int(8),
                        Type::String => string,
                        Type::Buffer(_) => record(&mut [ptr, self.int(32), self.int(32)]),
                        Type::Duration | Type::Entity => self.int(64),
                        Type::AudioClip
                        | Type::AvatarModel
                        | Type::AnimationClip
                        | Type::MeshFile
                        | Type::Texture => self.int(32),
                        Type::Int { bits, .. } => self.int(bits.into()),
                        Type::Float { bits: 32 } => LLVMFloatTypeInContext(self.context),
                        Type::Float { bits: 64 } => LLVMDoubleTypeInContext(self.context),
                        Type::Simd { lanes } => {
                            LLVMVectorType(LLVMFloatTypeInContext(self.context), u32::from(lanes))
                        }
                        Type::Record(id) => records[id.index()],
                        _ => return Err(format!("invalid storage type {ty:?}")),
                    };
                    check(ty, raw)?;
                    for (array, length) in arrays.into_iter().rev() {
                        raw = LLVMArrayType2(raw, length.into());
                        check(array, raw)?;
                    }
                    fields.push(raw);
                }
                if fields.is_empty() {
                    fields.push(self.int(8));
                }
                let name = std::ffi::CString::new(format!("recs_r{}", id.index())).unwrap();
                let raw = LLVMStructCreateNamed(self.context, name.as_ptr());
                LLVMStructSetBody(raw, fields.as_mut_ptr(), fields.len() as u32, 0);
                check(Type::Record(id), raw)?;
                for index in range.clone() {
                    if LLVMOffsetOfElement(self.layout, raw, index - range.start)
                        != m.layouts.offsets[index as usize]
                    {
                        return Err(format!("field {index} offset mismatch"));
                    }
                }
                records[id.index()] = raw;
            }
            self.records = records;
            for (i, array) in m.layouts.arrays.iter().enumerate() {
                let element = self.storage_type(array.element)?;
                let raw = LLVMArrayType2(element, array.length.into());
                check(Type::Array(crate::ir::ArrayId(i as u32)), raw)?;
                self.arrays.push(raw);
            }
        }
        Ok(())
    }
}

/// Test instrumentation. The tests link a fixture object that defines the
/// functions these hooks call; programs built by the compiler have none.
#[derive(Clone, Copy, Default)]
pub(in crate::native) struct TestHooks {
    /// Global whose string `recs_test_boundary(kind, simulation, real, text)`
    /// receives after startup (0), each tick (1) and shutdown (2).
    pub trace: Option<usize>,
    /// Call `recs_test_tick_entry()` when a tick starts.
    pub tick_entry: bool,
    /// Notify the fixture at each phase boundary.
    pub boundary: bool,
    /// Call `recs_test_count()` on entry to this function.
    pub count: Option<usize>,
    /// Call `recs_test_count()` on entry to `recs_activate_{work}`.
    pub activation: Option<usize>,
    /// Call `recs_test_refresh(field)` when a projection field refresh finds
    /// its version stale and recomputes the field.
    pub refresh: bool,
    pub projection: Option<(usize, usize)>,
    /// Give every internal global and function external linkage, and rename
    /// `main` to `recs_delivery_main`, so that a fixture can define `main`,
    /// set inputs and read results.
    #[cfg(test)]
    pub export: bool,
}

#[cfg(test)]
thread_local! {
    pub(in crate::native) static TEST_HOOKS: std::cell::Cell<TestHooks> =
        const { std::cell::Cell::new(TestHooks { trace: None, tick_entry: false, boundary: false, count: None, activation: None, refresh: false,projection:None, export: false }) };
}

impl Gen<'_> {
    pub(super) fn hooks(&self) -> TestHooks {
        #[cfg(test)]
        return TEST_HOOKS.get();
        #[cfg(not(test))]
        TestHooks::default()
    }
}

/// The emitter state. It follows the planned module service by service.
struct Gen<'a> {
    pub o: &'a Object,
    pub ir: Ir,
    pub module: &'a Module<'a>,
    spawn_batches: spawn_batches::Batches,
    pub state_dispatch: &'a crate::native::execution::state_dispatch::StateDispatch,
    pub source: &'a Source<'a>,
    pub lines: Vec<usize>,
    pub features: super::features::Features,
    pub mesh_runs: super::bindings::MeshRuns,
    pub fixed_parent: Option<usize>,
    pub max_catch_up: u32,
    change_windows: std::cell::OnceCell<changes::ChangeWindows>,
    pub services: program::Services,
    pub profile: Option<profile::Plan<'a>>,
    pub profile_function: bool,
    pub deferred_render_changes: bool,
    /// Row fields held in registers while a kernel body runs.
    pub row_fields: Vec<((crate::ir::LocalId, Vec<crate::ir::FieldId>), L)>,
    /// The overflow checks of the current kernel loop: the scan, then the
    /// first failing row and the source location of each check emitted so far.
    pub deferred_overflows: Option<(usize, Vec<L>, Vec<crate::source::Span>)>,
    pub parallel_function: usize,
    pub parallel_done: Option<String>,
    pub parallel_blocks: std::collections::BTreeMap<usize, Vec<BlockId>>,
}

fn generate(
    source: &Source<'_>,
    verified: Verified<'_>,
    target: Target,
    catch_up: u32,
    opt: Optimization,
    profile: bool,
) -> Result<Object> {
    let m = verified.module();
    let mut object = Object::new(opt, target)?;
    object.check_layouts(m)?;
    object.engine = program::emit(
        &object,
        source,
        m,
        spawn_batches::plan(verified.hir(), m),
        catch_up,
        profile.then(|| profile::Plan::new(verified.hir())),
    )?;
    if target == Target::Web {
        object.embed_tables();
    }
    #[cfg(test)]
    if TEST_HOOKS.get().export {
        object.export_program();
    }
    Ok(object)
}

#[cfg(test)]
fn lower(
    source: &Source<'_>,
    verified: Verified<'_>,
    catch_up: u32,
    opt: Optimization,
) -> Result<Object> {
    let object = generate(source, verified, Target::Linux, catch_up, opt, false)?;
    object.prepare(opt)?;
    object.optimize(opt)?;
    Ok(object)
}

use super::{Artifact, BuildError, Stage};
pub use artifact::{Archives, LinkError, Runtime, WebRuntime};

/// The generated program and the exact runtime requirements for this build.
pub struct Unit {
    /// Write a web program as a script instead of a page.
    pub(super) script: bool,
    explanation: Option<String>,
    pub(super) inline: Vec<bool>,
    link_remarks: bool,
    warnings: Vec<crate::source::Diagnostic>,
    artifact: Artifact,
    opt: Optimization,
    code: Code,
    tables: Vec<super::data::Table>,
    audio: bool,
    engine: Option<engine::EngineLink>,
}

enum Code {
    Text(String),
    Module(Object),
}

/// A staged artifact and the number of objects linked into it.
pub(super) struct Staged {
    pub path: std::path::PathBuf,
    pub partitions: usize,
}

pub(in crate::native) fn emit(
    source: &Source<'_>,
    module: Verified<'_>,
    target: Target,
    catch_up: u32,
    artifact: Artifact,
    opt: Optimization,
    diagnostics: crate::native::Diagnostics,
) -> Result<Unit> {
    use crate::native::Diagnostics;
    let explanation = (diagnostics == Diagnostics::Explain)
        .then(|| crate::native::diagnostics::explain(source, module, opt.flag()));
    let mut object = generate(
        source,
        module,
        target,
        catch_up,
        opt,
        diagnostics == Diagnostics::Profile,
    )?;
    let engine = object.engine.take();
    let tables = object.tables.take();
    object.prepare(opt)?;
    let code = if matches!(artifact, Artifact::LlvmIr) {
        object.optimize(opt)?;
        Code::Text(object.inspect())
    } else {
        Code::Module(object)
    };
    let inline = if target == Target::Linux
        && explanation.is_some()
        && matches!(artifact, Artifact::Executable)
    {
        module
            .module()
            .functions
            .iter()
            .map(|f| f.as_ref().is_some_and(|f| f.inline))
            .collect()
    } else {
        Vec::new()
    };
    Ok(Unit {
        script: false,
        warnings: Vec::new(),
        inline,
        explanation,
        link_remarks: diagnostics == Diagnostics::Explain && matches!(opt, Optimization::O3),
        artifact,
        opt,
        code,
        tables,
        audio: module.module().uses_audio(),
        engine,
    })
}

impl Unit {
    pub(in crate::native) fn with_warnings(self, warnings: Vec<crate::source::Diagnostic>) -> Self {
        Self { warnings, ..self }
    }

    /// Reports about the source that did not prevent its compilation.
    pub fn warnings(&self) -> &[crate::source::Diagnostic] {
        &self.warnings
    }

    pub(in crate::native::codegen) fn explanation(&self) -> Option<&str> {
        self.explanation.as_deref()
    }

    pub fn artifact(&self) -> Artifact {
        self.artifact
    }

    /// Compile and link the program in `stage`.
    pub(super) fn stage(
        self,
        runtime: &Runtime,
        stage: &Stage,
    ) -> std::result::Result<Staged, BuildError> {
        let object = match self.code {
            Code::Text(text) => {
                let path = stage.0.join("game.ll");
                std::fs::write(&path, text)?;
                return Ok(Staged {
                    path,
                    partitions: 1,
                });
            }
            Code::Module(object) => object,
        };
        let target = object.target;
        let output = match self.artifact {
            Artifact::Object => artifact::Output::Relocatable,
            _ => artifact::Output::Executable,
        };
        let requirements = artifact::Requirements::new(
            runtime,
            target,
            self.engine.as_ref(),
            self.audio,
            self.opt,
        )
        .map_err(BuildError::Link)?;
        let remarks = self
            .link_remarks
            .then(|| stage.0.join("vectorization.yaml"));
        let tables = self.tables;
        std::thread::scope(|scope| {
            let data = (!tables.is_empty())
                .then(|| scope.spawn(|| super::data::write(&tables, &stage.0.join("game.data.o"))));
            let libraries = matches!(output, artifact::Output::Executable)
                .then(|| scope.spawn(|| requirements.libraries()));
            let objects = object
                .compile(
                    self.opt,
                    &requirements.archives,
                    requirements.hot,
                    remarks.as_deref(),
                )
                .map_err(BuildError::Backend)?;
            let has_data = data.is_some();
            if let Some(job) = data {
                job.join().unwrap()?;
            }
            let libraries = libraries
                .map_or(Ok(Vec::new()), |job| job.join().unwrap())
                .map_err(BuildError::Link)?;
            let path = artifact::link(
                stage,
                target,
                self.script,
                &objects,
                has_data,
                &requirements.native,
                output,
                &libraries,
            )
            .map_err(BuildError::Link)?;
            Ok(Staged {
                path,
                partitions: objects.len(),
            })
        })
    }
}
