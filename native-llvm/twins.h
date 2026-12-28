// Generated programs repeat one function for every binding, component or
// projection. Such twins have the same instructions and differ by constants:
// a global, an offset, a key. Keep one body that takes these constants as
// parameters, before the optimizer spends its time on each copy.
namespace twins {

constexpr unsigned PARAMETERS = 24, GAIN = 100;

// A constant that differs: an operand of an instruction, or the offset of an
// address when `operand` is `OFFSET`.
constexpr unsigned OFFSET = ~0u;
using Slot = std::pair<unsigned, unsigned>;
using Slots = std::map<Slot, Constant *>;

struct Body {
    Function *function;
    std::vector<Instruction *> code;
    DenseMap<const Value *, unsigned> number;

    explicit Body(Function &f) : function(&f)
    {
        for (Argument &a : f.args()) number.try_emplace(&a, number.size());
        for (BasicBlock &b : f) {
            number.try_emplace(&b, number.size());
            for (Instruction &i : b) {
                number.try_emplace(&i, number.size());
                code.push_back(&i);
            }
        }
    }
};

// Systems keep their own loops. Only the reactions of bindings and the helpers
// of the generator are shared.
bool eligible(const Function &f)
{
    const StringRef name = f.getName();
    if (f.isDeclaration() || !f.hasLocalLinkage() || f.isVarArg() || f.hasFnAttribute("recs-runtime")) return false;
    if (!f.hasFnAttribute("recs-binding")
        && (!name.starts_with("recs_") || name.starts_with("recs_pfor_") || name.starts_with("recs_rows_")))
        return false;
    return all_of(f.uses(), [&](const Use &use) {
        auto *call = dyn_cast<CallInst>(use.getUser());
        return call && call->isCallee(&use) && !call->isMustTailCall() && !call->hasOperandBundles()
               && call->getFunctionType() == f.getFunctionType();
    });
}

bool replaceable(const Instruction &i, unsigned operand)
{
    if (isa<AllocaInst, SwitchInst, GetElementPtrInst>(i)) return isa<GetElementPtrInst>(i) && operand == 0;
    auto *call = dyn_cast<CallBase>(&i);
    if (!call) return true;
    // Bindings differ by the projection they refresh. The call becomes indirect.
    if (operand == call->arg_size()) return call->getCalledFunction() && !call->getCalledFunction()->isIntrinsic();
    // Lengths known at compile time become a few moves.
    return operand < call->arg_size() && !call->paramHasAttr(operand, Attribute::ImmArg)
           && !(isa<MemIntrinsic>(call) && operand == 2);
}

// Records with one layout have a type each.
bool same_type(const Type *a, const Type *b)
{
    if (a == b) return true;
    auto *x = dyn_cast<StructType>(a), *y = dyn_cast<StructType>(b);
    return x && y && x->isPacked() == y->isPacked() && x->getNumElements() == y->getNumElements()
           && all_of(zip(x->elements(), y->elements()), [](auto pair) { return same_type(std::get<0>(pair), std::get<1>(pair)); });
}

bool same_operation(const Instruction &i, const Instruction &j)
{
    if (auto *x = dyn_cast<LoadInst>(&i)) {
        auto *y = cast<LoadInst>(&j);
        return x->isSimple() && y->isSimple() && x->getAlign() == y->getAlign();
    }
    if (auto *x = dyn_cast<StoreInst>(&i)) {
        auto *y = cast<StoreInst>(&j);
        return x->isSimple() && y->isSimple() && x->getAlign() == y->getAlign()
               && same_type(x->getValueOperand()->getType(), y->getValueOperand()->getType());
    }
    if (auto *x = dyn_cast<ExtractValueInst>(&i)) return x->getIndices() == cast<ExtractValueInst>(j).getIndices();
    if (auto *x = dyn_cast<InsertValueInst>(&i)) return x->getIndices() == cast<InsertValueInst>(j).getIndices();
    return isa<PHINode>(i) || i.isSameOperationAs(&j);
}

bool same_value(const Body &a, const Value *x, const Body &b, const Value *y)
{
    if (x == y) return true;
    auto i = a.number.find(x), j = b.number.find(y);
    return i != a.number.end() && j != b.number.end() && i->second == j->second;
}

// Compare two addresses by what they add to their base.
bool same_address(const Body &a, const GEPOperator &x, const Body &b, const GEPOperator &y, const DataLayout &layout,
                  int64_t &delta)
{
    SmallMapVector<Value *, APInt, 4> vx, vy;
    APInt ox(64, 0), oy(64, 0);
    if (!x.collectOffset(layout, 64, vx, ox) || !y.collectOffset(layout, 64, vy, oy) || vx.size() != vy.size())
        return false;
    for (auto [p, q] : zip(vx, vy))
        if (p.second != q.second || !same_value(a, p.first, b, q.first)) return false;
    delta = (oy - ox).getSExtValue();
    return true;
}

// An indirect call needs on itself what its target says about passing values.
constexpr Attribute::AttrKind PASSING[] = {Attribute::ZExt, Attribute::SExt, Attribute::ByVal, Attribute::StructRet,
                                           Attribute::InReg};

bool same_passing(const Function &f, const Function &g)
{
    if (f.getFunctionType() != g.getFunctionType() || f.getCallingConv() != g.getCallingConv()) return false;
    const AttributeList a = f.getAttributes(), b = g.getAttributes();
    return all_of(PASSING, [&](Attribute::AttrKind kind) {
        for (unsigned k = 0; k < f.arg_size(); ++k)
            if (a.getParamAttr(k, kind) != b.getParamAttr(k, kind)) return false;
        return a.getRetAttrs().getAttribute(kind) == b.getRetAttrs().getAttribute(kind);
    });
}

// Whether `b` is `a` with other constants, which go to `slots`.
bool twin(const Body &a, const Body &b, Slots &slots)
{
    const Function &f = *a.function, &g = *b.function;
    if (a.code.size() != b.code.size() || a.number.size() != b.number.size() || f.getFunctionType() != g.getFunctionType()
        || f.getAttributes() != g.getAttributes() || f.getCallingConv() != g.getCallingConv())
        return false;
    const DataLayout &layout = f.getDataLayout();
    for (unsigned n = 0; n < a.code.size(); ++n) {
        const Instruction &i = *a.code[n], &j = *b.code[n];
        if (i.getOpcode() != j.getOpcode() || !same_type(i.getType(), j.getType()) || i.getNumOperands() != j.getNumOperands()
            || i.getRawSubclassOptionalData() != j.getRawSubclassOptionalData() || !same_value(a, i.getParent(), b, j.getParent()))
            return false;
        unsigned operands = i.getNumOperands();
        if (auto *x = dyn_cast<GEPOperator>(&i)) {
            int64_t delta;
            if (!same_address(a, *x, b, *cast<GEPOperator>(&j), layout, delta)) return false;
            if (delta) slots[{n, OFFSET}] = ConstantInt::getSigned(Type::getInt64Ty(f.getContext()), delta);
            operands = 1;
        } else if (!same_operation(i, j)) {
            return false;
        }
        if (auto *x = dyn_cast<PHINode>(&i)) {
            for (unsigned k = 0; k < x->getNumIncomingValues(); ++k)
                if (!same_value(a, x->getIncomingBlock(k), b, cast<PHINode>(j).getIncomingBlock(k))) return false;
        } else if (auto *x = dyn_cast<SwitchInst>(&i)) {
            for (auto [p, q] : zip(x->cases(), cast<SwitchInst>(j).cases()))
                if (p.getCaseValue() != q.getCaseValue()) return false;
        }
        if (i.isTerminator())
            for (unsigned k = 0; k < i.getNumSuccessors(); ++k)
                if (!same_value(a, i.getSuccessor(k), b, j.getSuccessor(k))) return false;
        for (unsigned k = 0; k < operands; ++k) {
            const Value *x = i.getOperand(k);
            Value *y = j.getOperand(k);
            if (same_value(a, x, b, y)) continue;
            if (!isa<Constant>(x) || !isa<Constant>(y) || x->getType() != y->getType() || !replaceable(i, k)) return false;
            if (auto *call = dyn_cast<CallBase>(&i); call && k == call->arg_size()) {
                auto *target = dyn_cast<Function>(y);
                if (!target || target->isIntrinsic() || !same_passing(*call->getCalledFunction(), *target)) return false;
            }
            slots[{n, k}] = cast<Constant>(y);
        }
    }
    return true;
}

// Move the body of the first member to a function with one more parameter per
// constant, and send every call to it.
bool join(ArrayRef<Body *> members, ArrayRef<Slots> differences, bool projections)
{
    Function &first = *members[0]->function;
    LLVMContext &context = first.getContext();
    // Constants that always change together share a parameter.
    std::vector<std::vector<Constant *>> parameters;
    std::map<std::vector<Constant *>, unsigned> known;
    std::map<Slot, unsigned> places;
    for (const Slots &slots : differences)
        for (const auto &slot : slots) places.try_emplace(slot.first, 0);
    for (auto &[slot, place] : places) {
        std::vector<Constant *> values;
        for (const Slots &slots : differences) {
            auto found = slots.find(slot);
            values.push_back(found != slots.end() ? found->second
                             : slot.second == OFFSET
                                 ? ConstantInt::get(Type::getInt64Ty(context), 0)
                                 : cast<Constant>(members[0]->code[slot.first]->getOperand(slot.second)));
        }
        auto [entry, added] = known.try_emplace(values, parameters.size());
        if (added) parameters.push_back(values);
        place = entry->second;
    }
    if (!projections && !parameters.empty() && first.getName().starts_with("recs_refresh_projection_")) return false;
    // A member that calls another one would receive a function that goes away.
    for (const auto &values : parameters)
        for (Constant *value : values)
            if (any_of(members, [&](Body *member) { return member->function == value; })) return false;
    unsigned calls = 0;
    for (Body *member : members) calls += member->function->getNumUses();
    const size_t size = members[0]->code.size();
    // Exact copies always become one, however small: their callers can then match.
    if (parameters.size() > PARAMETERS
        || (!parameters.empty() && (members.size() - 1) * size < calls * parameters.size() + GAIN)) return false;

    SmallVector<Type *> types(first.getFunctionType()->params());
    for (const auto &values : parameters) types.push_back(values[0]->getType());
    Function *shared = Function::Create(FunctionType::get(first.getReturnType(), types, false),
                                        first.getLinkage(), first.getAddressSpace(), "", first.getParent());
    shared->takeName(&first);
    shared->copyAttributesFrom(&first);
    // Metadata that the members disagree on describes only one of them.
    for (Body *member : members.drop_front())
        for (auto [i, j] : zip(members[0]->code, member->code)) {
            SmallVector<std::pair<unsigned, MDNode *>, 4> tags;
            i->getAllMetadataOtherThanDebugLoc(tags);
            for (auto [kind, node] : tags)
                if (j->getMetadata(kind) != node) i->setMetadata(kind, nullptr);
        }
    shared->splice(shared->begin(), &first);
    for (auto [from, to] : zip(first.args(), shared->args())) from.replaceAllUsesWith(&to);
    const unsigned base = first.arg_size();
    for (auto &[slot, place] : places) {
        Instruction *i = members[0]->code[slot.first];
        Argument *value = shared->getArg(base + place);
        if (slot.second != OFFSET) {
            if (auto *call = dyn_cast<CallBase>(i); call && slot.second == call->arg_size()) {
                const Function &target = *call->getCalledFunction();
                for (Attribute::AttrKind kind : PASSING) {
                    for (unsigned k = 0; k < target.arg_size(); ++k)
                        if (target.hasParamAttribute(k, kind)) call->addParamAttr(k, target.getParamAttribute(k, kind));
                    if (target.hasRetAttribute(kind)) call->addRetAttr(target.getAttributes().getRetAttrs().getAttribute(kind));
                }
                call->setCalledOperand(value);
                call->setDoesNotThrow();
                continue;
            }
            i->setOperand(slot.second, value);
            continue;
        }
        // The address before the last step can be outside the object.
        cast<GetElementPtrInst>(i)->setNoWrapFlags(GEPNoWrapFlags::none());
        auto *step = GetElementPtrInst::Create(Type::getInt8Ty(context), i, {value}, "", std::next(i->getIterator()));
        i->replaceUsesWithIf(step, [&](Use &use) { return use.getUser() != step; });
    }
    for (unsigned m = 0; m < members.size(); ++m) {
        Function *member = members[m]->function;
        for (User *user : make_early_inc_range(member->users())) {
            auto *call = cast<CallInst>(user);
            SmallVector<Value *> arguments(call->args());
            for (const auto &values : parameters) arguments.push_back(values[m]);
            auto *next = CallInst::Create(shared, arguments, "", call->getIterator());
            next->setCallingConv(call->getCallingConv());
            next->setAttributes(call->getAttributes());
            next->setTailCallKind(call->getTailCallKind());
            next->copyMetadata(*call);
            call->replaceAllUsesWith(next);
            next->takeName(call);
            call->eraseFromParent();
        }
    }
    for (Body *member : members) member->function->eraseFromParent();
    return true;
}

// Callers become twins once their callees are one function, so repeat.
void merge_all(Module &module, bool projections)
{
    for (bool changed = true; changed;) {
        changed = false;
        MapVector<uint64_t, std::vector<Function *>> groups;
        for (Function &f : module)
            if (eligible(f)) groups[StructuralHash(f)].push_back(&f);
        for (auto &[hash, functions] : groups) {
            if (functions.size() < 2) continue;
            std::vector<std::unique_ptr<Body>> bodies;
            for (Function *f : functions) bodies.push_back(std::make_unique<Body>(*f));
            std::vector<char> done(bodies.size());
            for (unsigned i = 0; i < bodies.size(); ++i) {
                // A join can pass the address of a function of a later group.
                if (done[i] || !eligible(*functions[i])) continue;
                std::vector<Body *> members{bodies[i].get()};
                std::vector<Slots> differences(1);
                std::vector<unsigned> taken;
                for (unsigned j = i + 1; j < bodies.size(); ++j) {
                    Slots slots;
                    if (done[j] || !eligible(*functions[j]) || !twin(*bodies[i], *bodies[j], slots)) continue;
                    members.push_back(bodies[j].get());
                    differences.push_back(std::move(slots));
                    taken.push_back(j);
                }
                if (members.size() < 2 || !join(members, differences, projections)) continue;
                for (unsigned j : taken) done[j] = true;
                changed = true;
            }
        }
    }
}

void merge(Module &module)
{
    // A binding takes the refresh of its projection as a parameter, so these
    // functions keep one signature until the bindings are joined.
    merge_all(module, false);
    merge_all(module, true);
}

} // namespace twins
