// Parallel whole-program backend. At -O3 the program, the engine and the
// runtime become one module. Other levels link the runtime as machine code,
// except the hot functions of the engine. Unused code is dropped once, then partitions that follow
// the call graph are optimized and emitted on separate threads. Each function
// goes through the optimizer once, together with the bodies it can inline.
#include <llvm/ADT/MapVector.h>
#include <llvm/Bitcode/BitcodeReader.h>
#include <llvm/Bitcode/BitcodeWriter.h>
#include <llvm/IR/Constants.h>
#include <llvm/IR/InstIterator.h>
#include <llvm/IR/IntrinsicInst.h>
#include <llvm/IR/LLVMRemarkStreamer.h>
#include <llvm/IR/LegacyPassManager.h>
#include <llvm/IR/Module.h>
#include <llvm/IR/Operator.h>
#include <llvm/IR/StructuralHash.h>
#include <llvm/Linker/Linker.h>
#include <llvm/MC/TargetRegistry.h>
#include <llvm/Object/Archive.h>
#include <llvm/Passes/PassBuilder.h>
#include <llvm/Support/MemoryBuffer.h>
#include <llvm/Support/Threading.h>
#include <llvm/Support/ToolOutputFile.h>
#include <llvm/Support/raw_ostream.h>
#include <llvm/Target/TargetMachine.h>
#include <llvm-c/Core.h>

#include <atomic>
#include <fstream>
#include <numeric>
#include <set>
#include <thread>

using namespace llvm;

namespace {

#include "twins.h"

// Instructions per partition. A fixed size keeps the output independent of the
// number of cores.
constexpr unsigned PARTITION = 4000;
// Runtime code takes a shorter pipeline, so its partitions are larger.
constexpr unsigned RUNTIME_PARTITION = 8000;
// Largest body copied into another partition for inlining. Deeper callees must
// be smaller, as in ThinLTO.
constexpr float IMPORT = 100, IMPORT_DECAY = 0.7f;

struct Part {
    std::vector<unsigned> functions;
    unsigned weight = 0;
    bool runtime = false;
};

struct Symbol {
    unsigned owner = 0;
    bool exported = false;
};

struct Plan {
    StringMap<Symbol> symbols;
    std::vector<Part> parts;
    // Bodies and constants copied into a partition that doesn't own them.
    std::vector<StringSet<>> imports;
};

struct Failure {
    std::string text;
};

template <typename T> T check(Expected<T> value)
{
    if (!value) throw Failure{toString(value.takeError())};
    return std::move(*value);
}

void check(Error error)
{
    if (error) throw Failure{toString(std::move(error))};
}

// Load the archive members the program references, as a linker does. Members
// never refer to earlier archives. Only the functions reachable from the
// program are read from an archive of one member. Without `link`, the program
// keeps calling the machine code of those members: it takes the attributes of
// their functions, and `kept` receives the names they expect from it.
void merge(Module &module, StringRef bytes, bool link, StringSet<> &kept)
{
    auto archive = check(object::Archive::create(MemoryBufferRef(bytes, "runtime")));
    unsigned members = 0;
    Error error = Error::success();
    for (const auto &child : archive->children(error)) {
        (void)child;
        ++members;
    }
    check(std::move(error));
    std::set<uint64_t> loaded;
    for (bool changed = true; changed;) {
        changed = false;
        std::vector<std::string> missing;
        for (const GlobalValue &value : module.global_values())
            if (value.isDeclaration() && !value.use_empty() && !value.getName().starts_with("llvm."))
                missing.push_back(value.getName().str());
        if (!link)
            for (const auto &name : kept) {
                const GlobalValue *value = module.getNamedValue(name.getKey());
                if (!value || value->isDeclaration()) missing.push_back(name.getKey().str());
            }
        for (const std::string &name : missing) {
            auto child = check(archive->findSym(name));
            if (!child || !loaded.insert(child->getChildOffset()).second) continue;
            auto part = check(getLazyBitcodeModule(check(child->getMemoryBufferRef()), module.getContext()));
            if (!link) {
                for (const GlobalValue &value : part->global_values())
                    if (value.isDeclaration() && !value.getName().starts_with("llvm."))
                        kept.insert(value.getName());
                for (const Function &f : *part) {
                    Function *known = f.isDeclaration() || f.hasLocalLinkage() ? nullptr : module.getFunction(f.getName());
                    if (known && known->isDeclaration() && known->getFunctionType() == f.getFunctionType())
                        known->setAttributes(f.getAttributes());
                }
                changed = true;
                continue;
            }
            // The merge can rename a local function, so mark it by attribute.
            for (Function &f : *part)
                if (!f.isDeclaration()) f.addFnAttr("recs-runtime");
            if (Linker::linkModules(module, std::move(part),
                                    members == 1 ? Linker::LinkOnlyNeeded : Linker::None))
                throw Failure{"cannot merge the runtime"};
            changed = true;
        }
    }
}

// Add the functions that the machine code of the engine leaves to the program.
void merge_hot(Module &module, StringRef bytes, StringSet<> &kept)
{
    auto part = check(parseBitcodeFile(MemoryBufferRef(bytes, "hot"), module.getContext()));
    for (Function &f : *part)
        if (!f.isDeclaration()) {
            f.addFnAttr("recs-runtime");
            kept.insert(f.getName());
        }
    if (Linker::linkModules(module, std::move(part))) throw Failure{"cannot merge the engine"};
}

// The function the C startup code calls.
bool entry(StringRef name) { return name == "main"; }

std::unique_ptr<TargetMachine> machine(const Triple &triple, unsigned level)
{
    std::string error;
    const Target *target = TargetRegistry::lookupTarget(triple, error);
    if (!target) throw Failure{error};
    TargetOptions options;
    options.FunctionSections = options.DataSections = true;
    // The same CPU as `Object::new` in the compiler.
    return std::unique_ptr<TargetMachine>(target->createTargetMachine(
        triple, "x86-64-v3", "", options, Reloc::PIC_, CodeModel::Small,
        level == 0   ? CodeGenOptLevel::None
        : level == 1 ? CodeGenOptLevel::Less
                     : CodeGenOptLevel::Aggressive));
}

template <typename Run> void passes(Module &module, TargetMachine &target, Run run)
{
    PipelineTuningOptions tuning;
    tuning.LoopVectorization = tuning.SLPVectorization = true;
    LoopAnalysisManager loops;
    FunctionAnalysisManager functions;
    CGSCCAnalysisManager components;
    ModuleAnalysisManager modules;
    PassBuilder builder(&target, tuning);
    builder.registerModuleAnalyses(modules);
    builder.registerCGSCCAnalyses(components);
    builder.registerFunctionAnalyses(functions);
    builder.registerLoopAnalyses(loops);
    builder.crossRegisterProxies(loops, functions, components, modules);
    ModulePassManager manager;
    run(builder, manager);
    manager.run(module, modules);
}

// Visit the symbols referenced by a constant or an initializer.
template <typename Visit> void symbols(const Constant *root, Visit visit)
{
    SmallVector<const Constant *, 16> work{root};
    SmallPtrSet<const Constant *, 16> seen;
    while (!work.empty()) {
        const Constant *c = work.pop_back_val();
        if (!seen.insert(c).second) continue;
        if (auto *value = dyn_cast<GlobalValue>(c)) {
            visit(value);
            continue;
        }
        if (isa<ConstantData>(c)) continue;
        for (const Use &use : c->operands())
            if (auto *operand = dyn_cast<Constant>(use)) work.push_back(operand);
    }
}

using References = DenseMap<const GlobalValue *, SetVector<const GlobalValue *>>;

struct Clusters {
    std::vector<unsigned> parent;
    unsigned find(unsigned i)
    {
        while (parent[i] != i) i = parent[i] = parent[parent[i]];
        return i;
    }
};

Plan divide(Module &module, unsigned level)
{
    Plan plan;
    std::vector<Function *> functions;
    DenseMap<const GlobalValue *, unsigned> index;
    std::vector<unsigned> weight;
    std::vector<char> runtime;
    References references;
    // Local symbols need names that other partitions can refer to.
    for (GlobalValue &value : module.global_values())
        if (!value.hasName()) value.setName("recs_const");
    for (Function &f : module) {
        if (f.isDeclaration()) continue;
        index[&f] = functions.size();
        functions.push_back(&f);
        runtime.push_back(f.hasFnAttribute("recs-runtime"));
        unsigned count = 0;
        auto &refs = references[&f];
        for (const Instruction &i : instructions(f)) {
            count += !isa<DbgInfoIntrinsic, LifetimeIntrinsic>(i);
            for (const Use &use : i.operands())
                if (auto *c = dyn_cast<Constant>(use))
                    if (!isa<ConstantData>(c)) symbols(c, [&](const GlobalValue *v) { refs.insert(v); });
        }
        weight.push_back(count);
    }
    for (GlobalVariable &v : module.globals())
        if (v.hasInitializer())
            symbols(v.getInitializer(), [&](const GlobalValue *r) { references[&v].insert(r); });

    // Fast builds keep the runtime code out of the program's functions.
    const bool imported = level == 3;

    // Keep a function next to its only call site, smallest first: the inliner
    // favors those calls, and the pair shares its globals.
    struct Edge {
        unsigned size, callee, caller;
    };
    std::vector<Edge> edges;
    for (unsigned i = 0; i < functions.size(); ++i) {
        Function *f = functions[i];
        if (!f->hasOneUse()) continue;
        auto *call = dyn_cast<CallBase>(f->user_back());
        if (!call || call->getCalledFunction() != f) continue;
        unsigned caller = index[call->getFunction()];
        if (runtime[i] == runtime[caller]) edges.push_back({weight[i], i, caller});
    }
    llvm::stable_sort(edges, [](const Edge &a, const Edge &b) { return a.size < b.size; });
    Clusters clusters{std::vector<unsigned>(functions.size())};
    std::iota(clusters.parent.begin(), clusters.parent.end(), 0);
    std::vector<unsigned> size = weight;
    for (const Edge &edge : edges) {
        unsigned a = clusters.find(edge.caller), b = clusters.find(edge.callee);
        if (a == b || size[a] + size[b] > (runtime[a] ? RUNTIME_PARTITION : PARTITION)) continue;
        clusters.parent[b] = a;
        size[a] += size[b];
    }

    // Fill partitions in module order. Neighbors usually share data.
    std::vector<unsigned> place(functions.size(), ~0u);
    for (int kind = 0; kind < 2; ++kind) {
        const unsigned limit = kind ? RUNTIME_PARTITION : PARTITION;
        std::vector<unsigned> roots;
        unsigned total = 0;
        for (unsigned i = 0; i < functions.size(); ++i)
            if (clusters.find(i) == i && runtime[i] == kind) {
                roots.push_back(i);
                total += size[i];
            }
        if (roots.empty()) continue;
        const unsigned first = plan.parts.size(), count = std::max(1u, (total + limit / 2) / limit);
        plan.parts.resize(first + count);
        llvm::stable_sort(roots, [&](unsigned a, unsigned b) { return size[a] > size[b]; });
        for (unsigned root : roots) {
            unsigned best = first;
            for (unsigned p = first; p < first + count; ++p)
                if (plan.parts[p].weight < plan.parts[best].weight) best = p;
            plan.parts[best].weight += size[root];
            plan.parts[best].runtime = kind;
            place[root] = best;
        }
    }
    if (plan.parts.empty()) plan.parts.resize(1);
    for (unsigned i = 0; i < functions.size(); ++i) {
        const unsigned p = place[clusters.find(i)];
        plan.parts[p].functions.push_back(i);
        plan.symbols[functions[i]->getName()].owner = p;
    }

    // A variable belongs to the partition of its first user. Retained symbols
    // stay with the list that retains them, in the first partition.
    SmallVector<const GlobalVariable *> variables;
    for (const GlobalVariable &v : module.globals())
        if (!v.isDeclaration()) variables.push_back(&v);
    DenseMap<const GlobalValue *, unsigned> owner;
    for (const GlobalVariable *v : variables)
        if (v->hasAppendingLinkage()) {
            owner[v] = 0;
            for (const GlobalValue *r : references[v]) owner[r] = 0;
        }
    std::vector<const GlobalValue *> work;
    for (const Function *f : functions) work.push_back(f);
    for (size_t i = 0; i < work.size(); ++i) {
        auto *f = dyn_cast<Function>(work[i]);
        const unsigned p = f ? plan.symbols[f->getName()].owner : owner[work[i]];
        for (const GlobalValue *r : references[work[i]])
            if (isa<GlobalVariable>(r) && !r->isDeclaration() && owner.try_emplace(r, p).second) work.push_back(r);
    }
    for (const GlobalVariable *v : variables) plan.symbols[v->getName()].owner = owner.lookup(v);

    // Copy the small callees and the constants each partition can use.
    plan.imports.resize(plan.parts.size());
    for (unsigned p = 0; p < plan.parts.size(); ++p) {
        auto &imports = plan.imports[p];
        DenseMap<const GlobalValue *, float> limits;
        std::vector<std::pair<const GlobalValue *, float>> queue;
        for (unsigned i : plan.parts[p].functions) queue.push_back({functions[i], IMPORT});
        for (const GlobalVariable *v : variables)
            if (plan.symbols[v->getName()].owner == p) queue.push_back({v, 0});
        for (size_t i = 0; i < queue.size(); ++i) {
            auto [user, limit] = queue[i];
            for (const GlobalValue *r : references[user]) {
                if (r->isDeclaration()) continue;
                Symbol &symbol = plan.symbols[r->getName()];
                if (symbol.owner == p) continue;
                symbol.exported = true;
                if (auto *v = dyn_cast<GlobalVariable>(r)) {
                    if (!v->isConstant() || v->isInterposable()) continue;
                    if (imports.insert(v->getName()).second) queue.push_back({v, 0});
                    continue;
                }
                auto *f = cast<Function>(r);
                const unsigned id = index[f];
                if (weight[id] > limit || f->hasFnAttribute(Attribute::NoInline)
                    || f->hasFnAttribute(Attribute::Cold) || (!imported && runtime[id] != plan.parts[p].runtime))
                    continue;
                float &known = limits[f];
                if (known >= limit) continue;
                known = limit;
                imports.insert(f->getName());
                queue.push_back({f, limit * IMPORT_DECAY});
            }
        }
    }
    return plan;
}

// Keep the owned definitions and the copies. Everything else is a declaration.
void select(Module &module, const Plan &plan, unsigned part)
{
    SmallVector<GlobalVariable *> lists;
    for (GlobalValue &value : module.global_values()) {
        if (value.isDeclaration()) continue;
        const Symbol &symbol = plan.symbols.find(value.getName())->second;
        const bool owned = symbol.owner == part;
        auto *variable = dyn_cast<GlobalVariable>(&value);
        if (variable && variable->hasAppendingLinkage()) {
            if (!owned) lists.push_back(variable);
            continue;
        }
        if (owned) {
            if (!symbol.exported) continue;
            if (value.hasLocalLinkage()) value.setLinkage(GlobalValue::ExternalLinkage);
        } else if (plan.imports[part].contains(value.getName())) {
            value.setLinkage(GlobalValue::AvailableExternallyLinkage);
        } else {
            if (variable) variable->setInitializer(nullptr);
            else cast<Function>(value).deleteBody();
            value.setLinkage(GlobalValue::ExternalLinkage);
        }
        if (!entry(value.getName())) value.setVisibility(GlobalValue::HiddenVisibility);
        value.setDSOLocal(true);
    }
    for (GlobalVariable *list : lists) list->eraseFromParent();
    check(module.materializeAll());
    // Later passes visit every symbol of the module.
    for (GlobalValue &value : make_early_inc_range(module.global_values()))
        if (value.isDeclaration() && value.use_empty()) value.eraseFromParent();
}

SmallVector<char, 0> emit(StringRef bitcode, const Plan &plan, unsigned part, unsigned level, StringRef remarks)
{
    LLVMContext context;
    LLVMRemarkFileHandle file;
    if (!remarks.empty()) {
        file = check(setupLLVMOptimizationRemarks(context, (remarks + "." + Twine(part)).str(),
                                                  "loop-vectorize|slp-vectorizer", "yaml", false));
        if (file) file->keep();
    }
    auto module = check(getLazyBitcodeModule(MemoryBufferRef(bitcode, "recs"), context));
    select(*module, plan, part);
    const bool runtime = plan.parts[part].runtime;
    if (runtime) level = 3;
    auto target = machine(module->getTargetTriple(), level);
    passes(*module, *target, [&](PassBuilder &builder, ModulePassManager &manager) {
        if (runtime) {
            // The archives hold optimized code. Fold the program's constants
            // into it, inline across partitions, then vectorize and unroll.
            check(builder.parsePassPipeline(manager,
                "ipsccp,globalopt,cgscc(inline,function(sroa,early-cse<memssa>,jump-threading,"
                "correlated-propagation,simplifycfg,instcombine<no-verify-fixpoint>,simplifycfg))"));
            manager.addPass(builder.buildModuleOptimizationPipeline(OptimizationLevel::O3, ThinOrFullLTOPhase::None));
            return;
        }
        manager = level == 0 ? builder.buildO0DefaultPipeline(OptimizationLevel::O0)
                             : builder.buildPerModuleDefaultPipeline(level == 1 ? OptimizationLevel::O1
                                                                                : OptimizationLevel::O3);
    });
    SmallVector<char, 0> object;
    raw_svector_ostream stream(object);
    legacy::PassManager codegen;
    if (target->addPassesToEmitFile(codegen, stream, nullptr, CodeGenFileType::ObjectFile))
        throw Failure{"the target cannot emit objects"};
    codegen.run(*module);
    return object;
}

// One thread per core, less the threads that already run on the machine: several
// compilers at once share the cores instead of taking them all each.
unsigned idle_cores()
{
    const unsigned cores = heavyweight_hardware_concurrency().compute_thread_count();
    std::ifstream file("/proc/loadavg");
    std::string average;
    unsigned running = 0;
    // The fourth field is `running/total`, and counts this thread.
    for (int i = 0; i < 3; ++i) file >> average;
    file >> running;
    const unsigned busy = running > 0 ? running - 1 : 0;
    return busy + 2 > cores ? std::min(cores, 2u) : cores - busy;
}

} // namespace

struct recs_bytes {
    const char *data;
    size_t size;
};

// Compile `raw` with the archive members it needs. `collect` receives one
// object per partition, in a deterministic order. Returns an error message to
// release with `LLVMDisposeMessage`, or null.
extern "C" char *recs_compile(LLVMModuleRef raw, const recs_bytes *archives, size_t count, recs_bytes hot, unsigned level,
                              recs_bytes remarks,
                              void (*collect)(void *, const char *, size_t), void *context)
{
    try {
        Module &module = *unwrap(raw);
        StringSet<> kept;
        for (size_t i = 0; i < count; ++i)
            merge(module, StringRef(archives[i].data, archives[i].size), level == 3, kept);
        if (hot.size) merge_hot(module, StringRef(hot.data, hot.size), kept);
        if (module.getPICLevel() == PICLevel::NotPIC) module.setPICLevel(PICLevel::BigPIC);
        for (GlobalValue &value : module.global_values())
            if (!value.isDeclaration() && !value.hasAppendingLinkage() && !entry(value.getName())) {
                const bool shared = kept.contains(value.getName());
                value.setLinkage(shared ? GlobalValue::ExternalLinkage : GlobalValue::InternalLinkage);
                value.setVisibility(shared ? GlobalValue::HiddenVisibility : GlobalValue::DefaultVisibility);
            }
        auto target = machine(module.getTargetTriple(), level);
        passes(module, *target, [&](PassBuilder &builder, ModulePassManager &manager) {
            check(builder.parsePassPipeline(manager, level == 3 ? "globaldce,globalopt,cgscc(function-attrs),globaldce"
                                                                : "globaldce"));
        });
        // A delivered program keeps its specialized copies.
        if (level < 3) twins::merge(module);
        const Plan plan = divide(module, level);
        SmallVector<char, 0> bitcode;
        raw_svector_ostream stream(bitcode);
        BitcodeWriter writer(stream);
        writer.writeModule(module);
        writer.writeStrtab();

        const unsigned parts = plan.parts.size();
        std::vector<unsigned> order(parts);
        std::iota(order.begin(), order.end(), 0);
        // Program code goes through the whole optimizer, so it starts first.
        llvm::stable_sort(order, [&](unsigned a, unsigned b) {
            const Part &x = plan.parts[a], &y = plan.parts[b];
            return x.runtime != y.runtime ? y.runtime : x.weight > y.weight;
        });
        std::vector<SmallVector<char, 0>> objects(parts);
        std::vector<std::string> errors(parts);
        std::atomic<unsigned> next = 0;
        auto work = [&] {
            for (unsigned i; (i = next++) < parts;) {
                const unsigned p = order[i];
                try {
                    objects[p] = emit(StringRef(bitcode.data(), bitcode.size()), plan, p, level,
                                      StringRef(remarks.data, remarks.size));
                } catch (const Failure &failure) {
                    errors[p] = failure.text;
                }
            }
        };
        // A second thread per core slows both down more than it adds.
        unsigned threads = idle_cores();
        std::vector<std::thread> workers;
        for (unsigned i = 1; i < std::min(threads, parts); ++i) workers.emplace_back(work);
        work();
        for (std::thread &worker : workers) worker.join();
        for (const std::string &error : errors)
            if (!error.empty()) throw Failure{error};
        for (const auto &object : objects) collect(context, object.data(), object.size());
        return nullptr;
    } catch (const Failure &failure) {
        return LLVMCreateMessage(failure.text.c_str());
    }
}

// Place a global after all the others and reach it with 64-bit offsets. The C
// interface of LLVM lacks it. Naming a section instead would write its zeros in
// the executable.
extern "C" void recs_set_large(LLVMValueRef global)
{
    unwrap<GlobalVariable>(global)->setCodeModel(CodeModel::Large);
}
