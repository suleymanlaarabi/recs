//! Evaluate typed expressions on an explicit stack.
use super::compile::plain;
use super::machine::{EXPRESSION, Exit, Input, Machine, Need, Program, Rules, Value};
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(feature = "native")]
mod spawns;
#[cfg(feature = "native")]
pub(in crate::semantic) use spawns::bake_spawns;

const TRIAL_LIMIT: u32 = 64;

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
}

/// Evaluates expressions and keeps the results of shared ones. The bodies of
/// constant functions run on a register machine.
pub(in crate::semantic) struct Calls {
    state: Vec<State>,
    active: Vec<ValueId>,
    tasks: Vec<Task>,
    results: Vec<ConstantId>,
    /// The active calls, from the outermost.
    calls: Vec<Span>,
    /// Locals of a constructor, which is not a constant function.
    locals: HashMap<LocalId, ConstantId>,
    program: Program,
    remaining: u32,
    steps: u64,
    mode: Mode,
}

impl Calls {
    pub fn new(values: usize) -> Self {
        Self {
            state: vec![State::New; values],
            active: Vec::new(),
            tasks: Vec::new(),
            results: Vec::new(),
            calls: Vec::new(),
            locals: HashMap::default(),
            program: Program::default(),
            remaining: INSTRUCTION_LIMIT,
            steps: 0,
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

    /// Evaluate `root` at many points, where `axes` are the globals that take
    /// the coordinates of each point.
    pub fn samples<const N: usize>(
        &mut self,
        checker: &mut Checker<'_, '_>,
        root: ValueId,
        axes: [DeclId; N],
        points: &[[Constant; N]],
    ) -> Option<Vec<Data>> {
        self.mode = Mode::Initializer;
        self.program.expression = compile::expression(checker, &mut self.program, root, &axes);
        let span = checker.get(root).span;
        let mut out = Vec::with_capacity(points.len());
        let mut known: Vec<Option<(Value, u64)>> = Vec::new();
        for (index, point) in points.iter().enumerate() {
            // The first point adds what the expression needs to the program.
            if index == 1 {
                known = self.sample_ahead(span, &points[1..]);
            }
            let value = match index.checked_sub(1).and_then(|i| known.get_mut(i)?.take()) {
                Some((value, steps)) => {
                    self.steps += steps;
                    value
                }
                None => {
                    self.remaining = INSTRUCTION_LIMIT;
                    let point = point.clone().map(Value::Scalar);
                    let Some(value) = self.execute(checker, EXPRESSION, span, &point) else {
                        self.abandon(checker);
                        return None;
                    };
                    value
                }
            };
            out.push(value.data()?);
        }
        Some(out)
    }

    /// Evaluate points on several threads. A point has no result when it fails
    /// or needs more than the program contains, and is then evaluated again in
    /// order, so results, steps and errors do not depend on the threads.
    fn sample_ahead<const N: usize>(
        &self,
        call: Span,
        points: &[[Constant; N]],
    ) -> Vec<Option<(Value, u64)>> {
        // A thread costs as much as some thousands of steps.
        const STEPS_PER_THREAD: u64 = 20_000;
        const POINTS: usize = 8;
        let used = u64::from(INSTRUCTION_LIMIT - self.remaining) * points.len() as u64;
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(8)
            .min((used / STEPS_PER_THREAD) as usize);
        if threads < 2 {
            return Vec::new();
        }
        let (program, rules) = (&self.program, self.rules());
        let next = AtomicUsize::new(0);
        let work = || {
            let mut done = Vec::new();
            let mut machine = Machine::new(rules, 0, INSTRUCTION_LIMIT);
            loop {
                let start = next.fetch_add(POINTS, Ordering::Relaxed);
                let Some(rest) = points.get(start..).filter(|rest| !rest.is_empty()) else {
                    return done;
                };
                for (index, point) in rest.iter().take(POINTS).enumerate() {
                    machine.remaining = INSTRUCTION_LIMIT;
                    machine.steps = 0;
                    machine.start(program, EXPRESSION, call, &point.clone().map(Value::Scalar));
                    match machine.run(program) {
                        Exit::Done(value) => done.push((start + index, (value, machine.steps))),
                        Exit::Need(_) => {}
                        Exit::Fault(_) => {
                            next.store(points.len(), Ordering::Relaxed);
                            return done;
                        }
                    }
                }
            }
        };
        let mut results = Vec::new();
        results.resize_with(points.len(), || None);
        std::thread::scope(|scope| {
            let workers: Vec<_> = (1..threads).map(|_| scope.spawn(work)).collect();
            let mut done = work();
            for worker in workers {
                done.extend(worker.join().expect("constant evaluation"));
            }
            for (index, result) in done {
                results[index] = Some(result);
            }
        });
        results
    }

    /// Steps charged since the last call.
    pub fn take_steps(&mut self) -> u64 {
        std::mem::take(&mut self.steps)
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
        let result = self.invoke(checker, call, function, 0);
        if result.is_none() {
            self.abandon(checker);
        }
        result
    }

    fn evaluate_root(
        &mut self,
        checker: &mut Checker<'_, '_>,
        root: ValueId,
    ) -> Option<ConstantId> {
        let result = self.evaluate_in(checker, root, Scope::Shared);
        if result.is_none() {
            self.abandon(checker);
        }
        result
    }

    /// Forget a failed evaluation.
    fn abandon(&mut self, checker: &Checker<'_, '_>) {
        // A mesh size becomes known once its mesh is built.
        let retry = checker.missing.is_some();
        for value in self.active.drain(..) {
            self.state[value.index()] = if retry { State::New } else { State::Done(None) };
        }
        self.tasks.clear();
        self.results.clear();
        self.calls.clear();
    }

    /// Evaluate one expression. A function that reads a global can ask for
    /// this while other expressions are being evaluated.
    fn evaluate_in(
        &mut self,
        checker: &mut Checker<'_, '_>,
        root: ValueId,
        scope: Scope,
    ) -> Option<ConstantId> {
        let floor = self.tasks.len();
        self.tasks.push(Task::Evaluate(root, scope));
        while self.tasks.len() > floor {
            match self.tasks.pop()? {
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
                    let result = match checker.get(value).operation {
                        Operation::Call(function, _)
                            if checker.hir.declarations[function.index()].constant_function =>
                        {
                            self.invoke(checker, value, function, start)?
                        }
                        Operation::Local(local) if scope == Scope::Call => {
                            *self.locals.get(&local)?
                        }
                        _ => compute(
                            checker,
                            value,
                            |index, _| args.get(index).copied(),
                            |checker, span| self.report(checker, "E307", span, INVALID_CALCULATION),
                        )?,
                    };
                    self.results.truncate(start);
                    self.finish(value, scope, result);
                }
            }
        }
        self.results.pop()
    }

    /// Call a constant function with the results from `start`.
    fn invoke(
        &mut self,
        checker: &mut Checker<'_, '_>,
        call: ValueId,
        function: DeclId,
        start: usize,
    ) -> Option<ConstantId> {
        let span = checker.get(call).span;
        if self.calls.len() == CALL_LIMIT {
            self.report(checker, "E341", span, "constant call depth limit exceeded");
            return None;
        }
        let arguments: Vec<_> = self
            .results
            .drain(start..)
            .map(|id| Value::read(&checker.hir, id))
            .collect();
        let slot = self.program.function(function);
        self.provide(checker, Need::Function(slot))?;
        let code = self.program.functions[slot as usize].1.as_ref()?;
        if code.parameters != arguments.len() {
            return None;
        }
        let result = self.execute(checker, slot, span, &arguments)?;
        Some(result.store(&mut checker.hir))
    }

    /// Run code of the program and add what it needs on the way.
    fn execute(
        &mut self,
        checker: &mut Checker<'_, '_>,
        code: u32,
        call: Span,
        arguments: &[Value],
    ) -> Option<Value> {
        let mut machine = Machine::new(self.rules(), self.calls.len(), self.remaining);
        machine.start(&self.program, code, call, arguments);
        let outer = self.calls.len();
        loop {
            let exit = machine.run(&self.program);
            self.remaining = machine.remaining;
            self.steps += std::mem::take(&mut machine.steps);
            match exit {
                Exit::Done(value) => return Some(value),
                Exit::Need(need) => {
                    self.calls.extend(machine.calls());
                    self.provide(checker, need)?;
                    self.calls.truncate(outer);
                    machine.remaining = self.remaining;
                }
                Exit::Fault(fault) => {
                    self.calls.extend(machine.calls());
                    if let Some((code, span, message)) = fault {
                        self.report(checker, code, span, message);
                    }
                    return None;
                }
            }
        }
    }

    fn rules(&self) -> Rules {
        #[cfg(feature = "native")]
        let spawn = self.mode == Mode::Spawn;
        #[cfg(not(feature = "native"))]
        let spawn = false;
        Rules {
            plain: self.mode == Mode::ScalarTrial,
            prepared: self.mode != Mode::Initializer,
            no_math: spawn,
        }
    }

    /// Add a function or a value to the program.
    fn provide(&mut self, checker: &mut Checker<'_, '_>, need: Need) -> Option<()> {
        match need {
            Need::Function(slot) => {
                let (function, ref code) = self.program.functions[slot as usize];
                if code.is_none() {
                    let code = compile::function(checker, &mut self.program, function)?;
                    self.program.functions[slot as usize].1 = Some(code);
                }
            }
            Need::Input(slot) => {
                let input = self.program.inputs[slot as usize].0;
                let operation = match input {
                    Input::Global(id) => Operation::Global(id),
                    Input::Default(id) => Operation::Default(id),
                    Input::Extent(value) => {
                        let result = compute(checker, value, |_, _| None, |_, _| {})?;
                        let value = Value::read(&checker.hir, result);
                        self.program.inputs[slot as usize].1 = Some(value);
                        return Some(());
                    }
                };
                let result = match self.prepared(checker, &operation) {
                    Some(result) => result?,
                    None => {
                        let value = match input {
                            Input::Global(id) => checker.hir.declarations[id.index()].value,
                            Input::Default(id) => checker.hir.fields[id.index()].default,
                            Input::Extent(_) => None,
                        };
                        self.evaluate_in(checker, value?, Scope::Shared)?
                    }
                };
                let value = Value::read(&checker.hir, result);
                self.program.inputs[slot as usize].1 = Some(value);
            }
        }
        Some(())
    }

    /// The value of a global or a default that the current mode does not
    /// evaluate. The inner value is absent when the mode refuses it.
    fn prepared(
        &self,
        checker: &mut Checker<'_, '_>,
        operation: &Operation,
    ) -> Option<Option<ConstantId>> {
        let hir = &checker.hir;
        let constant = |id: DeclId| {
            matches!(
                hir.declaration_info[id.index()].kind,
                DeclarationKind::Global { mutable: false }
            )
        };
        match (self.mode, operation) {
            #[cfg(feature = "native")]
            (Mode::Spawn, &Operation::Global(id)) => {
                Some(match hir.declaration_info[id.index()].kind {
                    DeclarationKind::Global { mutable: false } => {
                        hir.declarations[id.index()].initial_value
                    }
                    DeclarationKind::Entity => Some(Self::store(checker, Constant::Entity(id))),
                    _ => None,
                })
            }
            #[cfg(feature = "native")]
            (Mode::Spawn, Operation::Default(id)) => Some(hir.fields[id.index()].prepared),
            // Globals are prepared before the initial world.
            (Mode::Instance, &Operation::Global(id)) if constant(id) => {
                Some(hir.declarations[id.index()].initial_value)
            }
            (Mode::Instance, Operation::Default(_)) => Some(None),
            (Mode::ScalarTrial, &Operation::Global(id)) if constant(id) => {
                hir.declarations[id.index()].initial_value.map(Some)
            }
            (_, &Operation::Global(id))
                if matches!(
                    hir.declaration_info[id.index()].kind,
                    DeclarationKind::Entity
                ) =>
            {
                Some(Some(Self::store(checker, Constant::Entity(id))))
            }
            _ => None,
        }
    }

    fn enter(&mut self, checker: &mut Checker<'_, '_>, value: ValueId, scope: Scope) -> Option<()> {
        // Native engine calls can have a separate implementation.
        #[cfg(feature = "native")]
        if self.mode == Mode::Spawn
            && let Operation::Call(function, _) = checker.get(value).operation
            && (!checker.hir.declarations[function.index()].constant_function
                || (checker.hir.engine.as_ref())
                    .and_then(|engine| engine.rotation(function))
                    .is_some())
        {
            return None;
        }
        if self.mode == Mode::ScalarTrial && !plain(checker.get(value).ty) {
            return None;
        }
        if self.mode != Mode::Initializer
            && let operation @ (Operation::Global(_) | Operation::Default(_)) =
                checker.get(value).operation.clone()
            && let Some(result) = self.prepared(checker, &operation)
        {
            self.results.push(result?);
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

    fn store(checker: &mut Checker<'_, '_>, constant: Constant) -> ConstantId {
        let id = ConstantId(checker.hir.constants.len() as u32);
        checker.hir.constants.push(constant);
        id
    }

    fn charge(&mut self, checker: &mut Checker<'_, '_>, span: Span) -> Option<()> {
        if !self.calls.is_empty() {
            if self.remaining == 0 {
                self.report(checker, "E341", span, "constant instruction limit exceeded");
                return None;
            }
            self.remaining -= 1;
            self.steps += 1;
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
        for &call in self.calls.iter().rev().take(8) {
            diagnostic = diagnostic.note(call, "constant function called here");
        }
        checker.diagnostics.push(diagnostic);
    }
}
