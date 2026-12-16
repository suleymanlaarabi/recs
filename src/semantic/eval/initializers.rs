//! Memoize initializer dependencies when evaluation needs no call frames.
use super::*;

#[derive(Clone, Copy)]
enum State {
    New,
    Active,
    Done(Option<ConstantId>),
}

pub(super) struct Initializers {
    state: Vec<State>,
    handle_use: Vec<Option<Span>>,
    stack: Vec<(ValueId, usize)>,
}

impl Initializers {
    pub fn new(values: usize) -> Self {
        Self {
            state: vec![State::New; values],
            handle_use: vec![None; values],
            stack: Vec::new(),
        }
    }

    pub fn cached(&self, value: ValueId) -> Option<ConstantId> {
        match self.state[value.index()] {
            State::Done(id) => id,
            _ => None,
        }
    }

    pub fn evaluate(
        &mut self,
        checker: &mut Checker<'_, '_>,
        root: ValueId,
        constant: bool,
    ) -> Option<ConstantId> {
        if matches!(self.state[root.index()], State::New) {
            self.state[root.index()] = State::Active;
            self.stack.push((root, 0));
        }
        while let Some(&(value, index)) = self.stack.last() {
            if let Some(child) = dependency(checker, value, index, |left| self.cached(left)) {
                match self.state[child.index()] {
                    State::New => {
                        self.state[child.index()] = State::Active;
                        self.stack.push((child, 0));
                    }
                    State::Active => {
                        let mut diagnostic = Diagnostic::new(
                            "E312",
                            checker.get(value).span,
                            "cyclic initializer dependency",
                        );
                        for &(parent, _) in self.stack.iter().rev().skip(1) {
                            diagnostic = diagnostic.note(
                                checker.get(parent).span,
                                "evaluation depends on this expression",
                            );
                            if parent == child {
                                break;
                            }
                        }
                        checker.diagnostics.push(diagnostic);
                        self.fail_path();
                    }
                    State::Done(None) => self.fail_path(),
                    State::Done(Some(_)) => {
                        self.handle_use[value.index()] =
                            self.handle_use[value.index()].or(self.handle_use[child.index()]);
                        self.stack.last_mut().unwrap().1 += 1;
                    }
                }
            } else {
                self.stack.pop();
                if let Operation::Global(decl) = checker.get(value).operation
                    && matches!(checker.ast.declaration(decl).kind, Decl::Entity { .. })
                {
                    self.handle_use[value.index()] = Some(checker.get(value).span);
                }
                let computed = compute(
                    checker,
                    value,
                    |_, child| self.cached(child),
                    |checker, span| checker.error("E307", span, INVALID_CALCULATION),
                );
                self.state[value.index()] = State::Done(computed);
            }
        }
        let value = self.cached(root)?;
        if constant && let Some(span) = self.handle_use[root.index()] {
            checker.world_read(span);
            return None;
        }
        Some(value)
    }

    fn fail_path(&mut self) {
        for (value, _) in self.stack.drain(..) {
            self.state[value.index()] = State::Done(None);
        }
    }
}
