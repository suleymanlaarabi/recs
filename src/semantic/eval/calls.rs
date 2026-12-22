//! Evaluate typed expressions and constant function bodies on an explicit stack.
use super::*;

#[cfg(feature = "native")]
mod spawns;
#[cfg(feature = "native")]
pub(in crate::semantic) use spawns::bake_spawns;

const INSTRUCTION_LIMIT: u32 = 1_000_000;
const TRIAL_LIMIT: u32 = 64;
const CALL_LIMIT: usize = 256;

#[derive(Clone, Copy)]
enum State {
    New,
    Active,
    Done(Option<ConstantId>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Shared,
    Call,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Initializer,
    ScalarTrial,
    /// A call made for one instance of a scene set.
    Instance,
    #[cfg(feature = "native")]
    Spawn,
}

enum Task {
    Evaluate(ValueId, Scope),
    Operands {
        value: ValueId,
        scope: Scope,
        start: usize,
    },
    FinishCall {
        value: ValueId,
        scope: Scope,
    },
    Step(FlowId),
    Bind(LocalId, FlowId),
    Assign {
        local: LocalId,
        fields: Vec<FieldId>,
        old: Option<(Assign, ConstantId)>,
        ty: Type,
        span: Span,
        next: FlowId,
    },
    Branch(FlowId, FlowId),
    Discard,
}

struct Frame {
    call: Span,
    locals: HashMap<LocalId, ConstantId>,
}

pub(in crate::semantic) struct Calls {
    state: Vec<State>,
    active: Vec<ValueId>,
    tasks: Vec<Task>,
    results: Vec<ConstantId>,
    frames: Vec<Frame>,
    remaining: u32,
    mode: Mode,
}

impl Calls {
    pub fn new(values: usize) -> Self {
        Self {
            state: vec![State::New; values],
            active: Vec::new(),
            tasks: Vec::new(),
            results: Vec::new(),
            frames: Vec::new(),
            remaining: INSTRUCTION_LIMIT,
            mode: Mode::Initializer,
        }
    }

    /// Covers values created after the evaluator.
    pub fn extend(&mut self, values: usize) {
        self.state.resize(values, State::New);
    }

    pub fn cached(&self, value: ValueId) -> Option<ConstantId> {
        match self.state[value.index()] {
            State::Done(Some(value)) => Some(value),
            _ => None,
        }
    }

    pub fn evaluate(&mut self, checker: &mut Checker<'_, '_>, root: ValueId) -> Option<ConstantId> {
        self.remaining = INSTRUCTION_LIMIT;
        self.mode = Mode::Initializer;
        self.evaluate_root(checker, root)
    }

    pub fn try_scalar(
        &mut self,
        checker: &mut Checker<'_, '_>,
        root: ValueId,
    ) -> Option<ConstantId> {
        self.remaining = TRIAL_LIMIT;
        self.mode = Mode::ScalarTrial;
        self.evaluate_root(checker, root)
    }

    /// Call a constant function with prepared arguments. Nothing is cached,
    /// so the caller can discard the constants of one instance.
    pub fn call(
        &mut self,
        checker: &mut Checker<'_, '_>,
        call: ValueId,
        arguments: Vec<ConstantId>,
    ) -> Option<ConstantId> {
        let Operation::Call(function, _) = checker.get(call).operation else {
            return None;
        };
        self.remaining = INSTRUCTION_LIMIT;
        self.mode = Mode::Instance;
        self.results = arguments;
        let result = (self.enter_call(checker, call, Scope::Call, 0, function)
            && self.run(checker).is_some())
        .then(|| self.results.pop())
        .flatten();
        self.tasks.clear();
        self.results.clear();
        self.frames.clear();
        result
    }

    fn evaluate_root(
        &mut self,
        checker: &mut Checker<'_, '_>,
        root: ValueId,
    ) -> Option<ConstantId> {
        self.tasks.push(Task::Evaluate(root, Scope::Shared));
        if self.run(checker).is_none() {
            for value in self.active.drain(..) {
                self.state[value.index()] = State::Done(None);
            }
            self.tasks.clear();
            self.results.clear();
            self.frames.clear();
            return None;
        }
        self.results.pop()
    }

    fn run(&mut self, checker: &mut Checker<'_, '_>) -> Option<()> {
        while let Some(task) = self.tasks.pop() {
            match task {
                Task::Evaluate(value, scope) => self.enter(checker, value, scope)?,
                Task::Operands {
                    value,
                    scope,
                    start,
                } => {
                    let args = &self.results[start..];
                    if let Some(child) =
                        dependency(checker, value, args.len(), |_| args.first().copied())
                    {
                        let scope_of_child = match checker.get(value).operation {
                            Operation::Global(_) | Operation::Default(_) => Scope::Shared,
                            _ => scope,
                        };
                        self.tasks.push(Task::Operands {
                            value,
                            scope,
                            start,
                        });
                        self.tasks.push(Task::Evaluate(child, scope_of_child));
                        continue;
                    }
                    let node = checker.get(value);
                    match node.operation {
                        Operation::Call(function, _)
                            if checker.hir.declarations[function.index()].constant_function =>
                        {
                            if !self.enter_call(checker, value, scope, start, function) {
                                return None;
                            }
                        }
                        Operation::Local(local) if scope == Scope::Call => {
                            let result = *self.frames.last()?.locals.get(&local)?;
                            self.finish(value, scope, result);
                        }
                        _ => {
                            let id = compute(
                                checker,
                                value,
                                |index, _| args.get(index).copied(),
                                |checker, span| {
                                    self.report(checker, "E307", span, INVALID_CALCULATION)
                                },
                            )?;
                            self.results.truncate(start);
                            self.finish(value, scope, id);
                        }
                    }
                }
                Task::FinishCall { value, scope } => {
                    self.frames.pop()?;
                    let result = self.results.pop()?;
                    self.finish(value, scope, result);
                }
                Task::Step(flow) => self.step(checker, flow)?,
                Task::Bind(local, next) => {
                    let result = self.results.pop()?;
                    self.frames.last_mut()?.locals.insert(local, result);
                    self.tasks.push(Task::Step(next));
                }
                Task::Assign {
                    local,
                    fields,
                    old,
                    ty,
                    span,
                    next,
                } => {
                    let mut result = self.results.pop()?;
                    if let Some((assign, old)) = old {
                        let op = match assign {
                            Assign::Add => Binary::Add,
                            Assign::Subtract => Binary::Subtract,
                            Assign::Multiply => Binary::Multiply,
                            Assign::Divide => Binary::Divide,
                            Assign::Remainder => Binary::Remainder,
                            Assign::BitAnd => Binary::BitAnd,
                            Assign::BitOr => Binary::BitOr,
                            Assign::BitXor => Binary::BitXor,
                            Assign::Shl => Binary::Shl,
                            Assign::Shr => Binary::Shr,
                            Assign::Set => unreachable!(),
                        };
                        let value = numeric::binary(
                            op,
                            &checker.hir.constants[old.index()],
                            &checker.hir.constants[result.index()],
                            ty,
                        );
                        let Some(value) = value else {
                            self.report(checker, "E307", span, INVALID_CALCULATION);
                            return None;
                        };
                        result = Self::store(checker, value);
                    }
                    let destination = self.frames.last_mut()?.locals.get_mut(&local)?;
                    if fields.is_empty() {
                        *destination = result;
                    } else {
                        *destination = Self::replace_field(checker, *destination, &fields, result)?;
                    }
                    self.tasks.push(Task::Step(next));
                }
                Task::Branch(yes, no) => {
                    let result = self.results.pop()?;
                    let Constant::Bool(value) = checker.hir.constants[result.index()] else {
                        return None;
                    };
                    self.tasks.push(Task::Step(if value { yes } else { no }));
                }
                Task::Discard => {
                    self.results.pop()?;
                }
            }
        }
        Some(())
    }

    fn enter(&mut self, checker: &mut Checker<'_, '_>, value: ValueId, scope: Scope) -> Option<()> {
        #[cfg(feature = "native")]
        if self.mode == Mode::Spawn {
            match checker.get(value).operation {
                Operation::Global(id) => {
                    let value = match checker.hir.declaration_info[id.index()].kind {
                        DeclarationKind::Global { mutable: false } => {
                            checker.hir.declarations[id.index()].initial_value?
                        }
                        DeclarationKind::Entity => Self::store(checker, Constant::Entity(id)),
                        _ => return None,
                    };
                    self.results.push(value);
                    return Some(());
                }
                Operation::Default(id) => {
                    self.results.push(checker.hir.fields[id.index()].prepared?);
                    return Some(());
                }
                // Native engine calls can have a separate implementation.
                Operation::Call(function, _)
                    if !checker.hir.declarations[function.index()].constant_function
                        || checker
                            .hir
                            .engine
                            .as_ref()
                            .and_then(|engine| engine.math(function))
                            .is_some() =>
                {
                    return None;
                }
                _ => {}
            }
        }
        if self.mode == Mode::ScalarTrial
            && !matches!(
                checker.get(value).ty,
                Type::Unit | Type::Bool | Type::Int { .. }
            )
        {
            return None;
        }
        if self.mode == Mode::Instance {
            match checker.get(value).operation {
                // Globals are prepared before the initial world.
                Operation::Global(id)
                    if matches!(
                        checker.hir.declaration_info[id.index()].kind,
                        DeclarationKind::Global { mutable: false }
                    ) =>
                {
                    self.results
                        .push(checker.hir.declarations[id.index()].initial_value?);
                    return Some(());
                }
                Operation::Default(_) => return None,
                _ => {}
            }
        }
        if self.mode == Mode::ScalarTrial
            && let Operation::Global(id) = checker.get(value).operation
            && matches!(
                checker.hir.declaration_info[id.index()].kind,
                DeclarationKind::Global { mutable: false }
            )
            && let Some(id) = checker.hir.declarations[id.index()].initial_value
        {
            self.results.push(id);
            return Some(());
        }
        if scope == Scope::Shared {
            match self.state[value.index()] {
                State::New => {
                    self.state[value.index()] = State::Active;
                    self.active.push(value);
                }
                State::Active => {
                    let at = self.active.last().copied().unwrap_or(value);
                    let mut diagnostic = Diagnostic::new(
                        "E312",
                        checker.get(at).span,
                        "cyclic initializer dependency",
                    );
                    for &dependency in self.active.iter().rev().skip(1) {
                        diagnostic = diagnostic.note(
                            checker.get(dependency).span,
                            "evaluation depends on this expression",
                        );
                        if dependency == value {
                            break;
                        }
                    }
                    checker.diagnostics.push(diagnostic);
                    return None;
                }
                State::Done(result) => {
                    self.results.push(result?);
                    return Some(());
                }
            }
        }
        self.charge(checker, checker.get(value).span)?;
        self.tasks.push(Task::Operands {
            value,
            scope,
            start: self.results.len(),
        });
        Some(())
    }

    fn finish(&mut self, value: ValueId, scope: Scope, result: ConstantId) {
        if scope == Scope::Shared {
            let active = self.active.pop();
            debug_assert_eq!(active, Some(value));
            self.state[value.index()] = State::Done(Some(result));
        }
        self.results.push(result);
    }

    fn enter_call(
        &mut self,
        checker: &mut Checker<'_, '_>,
        value: ValueId,
        scope: Scope,
        start: usize,
        function: DeclId,
    ) -> bool {
        let span = checker.get(value).span;
        if self.frames.len() == CALL_LIMIT {
            self.report(checker, "E341", span, "constant call depth limit exceeded");
            return false;
        }
        let declaration = &checker.hir.declarations[function.index()];
        let Some(root) = declaration.root else {
            return false;
        };
        if declaration.parameters.len() != self.results.len() - start {
            return false;
        }
        let locals = declaration
            .parameters
            .clone()
            .map(LocalId)
            .zip(self.results.drain(start..))
            .collect();
        self.frames.push(Frame { call: span, locals });
        self.tasks.push(Task::FinishCall { value, scope });
        self.tasks.push(Task::Step(root));
        true
    }

    fn step(&mut self, checker: &mut Checker<'_, '_>, flow: FlowId) -> Option<()> {
        let span = checker.hir.flows[flow.index()].span;
        self.charge(checker, span)?;
        match checker.hir.flows[flow.index()].kind {
            Flow::Jump(next) => self.tasks.push(Task::Step(next)),
            Flow::Leave { from, until, next } => {
                let mut local = Some(from);
                let frame = self.frames.last_mut()?;
                while local != until {
                    let id = local?;
                    frame.locals.remove(&id);
                    local = checker.hir.locals[id.index()].previous;
                }
                self.tasks.push(Task::Step(next));
            }
            Flow::Evaluate(value, next) => {
                self.tasks.push(Task::Step(next));
                self.tasks.push(Task::Discard);
                self.tasks.push(Task::Evaluate(value, Scope::Call));
            }
            Flow::Bind(local, value, next) => {
                self.tasks.push(Task::Bind(local, next));
                self.tasks.push(Task::Evaluate(value, Scope::Call));
            }
            Flow::Assign {
                target,
                op,
                value,
                next,
            } => {
                let mut fields = Vec::new();
                let mut base = target;
                while let Operation::Field(parent, field) = checker.get(base).operation {
                    fields.push(field);
                    base = parent;
                }
                let Operation::Local(local) = checker.get(base).operation else {
                    return None;
                };
                let old = if matches!(op, Assign::Set) {
                    None
                } else {
                    let mut old = *self.frames.last()?.locals.get(&local)?;
                    for &field in fields.iter().rev() {
                        old = Self::field(checker, old, field)?;
                    }
                    Some((op, old))
                };
                self.tasks.push(Task::Assign {
                    local,
                    fields,
                    old,
                    ty: checker.get(target).ty,
                    span,
                    next,
                });
                self.tasks.push(Task::Evaluate(value, Scope::Call));
            }
            Flow::Branch { condition, yes, no } => {
                self.tasks.push(Task::Branch(yes, no));
                self.tasks.push(Task::Evaluate(condition, Scope::Call));
            }
            Flow::Return(Some(value), _) => self.tasks.push(Task::Evaluate(value, Scope::Call)),
            Flow::Return(None, _) => {
                let result = Self::store(checker, Constant::Unit);
                self.results.push(result);
            }
            _ => return None,
        }
        Some(())
    }

    fn field(checker: &Checker<'_, '_>, record: ConstantId, field: FieldId) -> Option<ConstantId> {
        let Constant::Record { owner, ref fields } = checker.hir.constants[record.index()] else {
            return None;
        };
        let offset = field
            .0
            .checked_sub(checker.hir.declarations[owner.index()].fields.start)?;
        checker
            .hir
            .constant_fields
            .get((fields.start + offset) as usize)
            .copied()
    }

    fn replace_field(
        checker: &mut Checker<'_, '_>,
        record: ConstantId,
        fields: &[FieldId],
        result: ConstantId,
    ) -> Option<ConstantId> {
        let Some((&field, rest)) = fields.split_last() else {
            return Some(result);
        };
        let Constant::Record { owner, fields } = checker.hir.constants[record.index()].clone()
        else {
            return None;
        };
        let offset = field
            .0
            .checked_sub(checker.hir.declarations[owner.index()].fields.start)?;
        let at = (fields.start + offset) as usize;
        let old = *checker.hir.constant_fields.get(at)?;
        let new = Self::replace_field(checker, old, rest, result)?;
        let start = checker.hir.constant_fields.len();
        checker
            .hir
            .constant_fields
            .extend_from_within(fields.start as usize..fields.end as usize);
        checker.hir.constant_fields[start + offset as usize] = new;
        let result = Constant::Record {
            owner,
            fields: start as u32..checker.hir.constant_fields.len() as u32,
        };
        Some(Self::store(checker, result))
    }

    fn store(checker: &mut Checker<'_, '_>, constant: Constant) -> ConstantId {
        let id = ConstantId(checker.hir.constants.len() as u32);
        checker.hir.constants.push(constant);
        id
    }

    fn charge(&mut self, checker: &mut Checker<'_, '_>, span: Span) -> Option<()> {
        if !self.frames.is_empty() {
            if self.remaining == 0 {
                self.report(checker, "E341", span, "constant instruction limit exceeded");
                return None;
            }
            self.remaining -= 1;
        }
        Some(())
    }

    fn report(
        &self,
        checker: &mut Checker<'_, '_>,
        code: &'static str,
        span: Span,
        message: &'static str,
    ) {
        let mut diagnostic = Diagnostic::new(code, span, message);
        for frame in self.frames.iter().rev().take(8) {
            diagnostic = diagnostic.note(frame.call, "constant function called here");
        }
        checker.diagnostics.push(diagnostic);
    }
}
