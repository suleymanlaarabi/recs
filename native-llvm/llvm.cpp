// The LLVM C API exposes neither SplitModule nor the ThinLTO summary writer.
#include <llvm/Analysis/ProfileSummaryInfo.h>
#include <llvm/Support/MemoryBuffer.h>
#include <llvm/Analysis/ModuleSummaryAnalysis.h>
#include <llvm/Bitcode/BitcodeWriter.h>
#include <llvm/IR/Module.h>
#include <llvm/Support/raw_ostream.h>
#include <llvm/Transforms/Utils/SplitModule.h>

using namespace llvm;

extern "C" void recs_split(LLVMModuleRef module, unsigned count,
                           void (*emit)(LLVMModuleRef, void *), void *context) {
    SplitModule(*unwrap(module), count, [&](std::unique_ptr<Module> part) {
        emit(wrap(part.get()), context);
    });
}

extern "C" LLVMMemoryBufferRef recs_thin_object(LLVMModuleRef module) {
    auto &m = *unwrap(module);
    m.setPICLevel(PICLevel::BigPIC);
    ProfileSummaryInfo profile(m);
    auto index = buildModuleSummaryIndex(m, nullptr, &profile);
    SmallVector<char, 0> data;
    raw_svector_ostream stream(data);
    WriteBitcodeToFile(m, stream, false, &index, true);
    return wrap(MemoryBuffer::getMemBufferCopy(stream.str()).release());
}
