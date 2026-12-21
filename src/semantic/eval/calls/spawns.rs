use super::*;

/// Bake straight-line constructors whose inputs can all be prepared without
/// observing the running world. Keep the original flows for effect analysis
/// and for constructors with dynamic inputs or failing arithmetic.
pub(in crate::semantic) fn bake_spawns(checker: &mut Checker<'_, '_>) {
    if !checker.diagnostics.is_empty() {
        return;
    }
    for &function in &checker.ast.spawn_constructors {
        let constants = checker.hir.constants.len();
        let fields = checker.hir.constant_fields.len();
        let root = checker.hir.declarations[function.index()].root.unwrap();
        let mut evaluator = Calls::new(0);
        evaluator.mode = Mode::Spawn;
        evaluator.frames.push(Frame {
            call: checker.hir.flows[root.index()].span,
            locals: HashMap::new(),
        });
        let recipes = evaluator.spawn_sequence(checker, root);
        if let Some(recipes) = recipes.filter(|_| checker.diagnostics.is_empty()) {
            checker.hir.spawn_batches.insert(function.index(), recipes);
        } else {
            checker.hir.constants.truncate(constants);
            checker.hir.constant_fields.truncate(fields);
            checker.diagnostics = Diagnostics::default();
        }
    }
}

impl Calls {
    fn spawn_sequence(
        &mut self,
        checker: &mut Checker<'_, '_>,
        mut flow: FlowId,
    ) -> Option<Vec<SpawnRecipe>> {
        let mut recipes = Vec::new();
        let mut root = None;
        loop {
            match checker.hir.flows[flow.index()].kind {
                Flow::Bind(local, value, next) => {
                    if let Operation::Spawn(_, ref entries) = checker.get(value).operation {
                        let mut inputs = Vec::new();
                        for index in entries.clone() {
                            let entry = checker.hir.entries[index as usize];
                            if let Key::Pair { target, .. } = entry.key {
                                let input = match checker.get(target).operation {
                                    Operation::Local(local) if Some(local) == root => {
                                        SpawnInput::Root
                                    }
                                    _ => SpawnInput::Constant(self.spawn_value(checker, target)?),
                                };
                                inputs.push(input);
                            }
                            if let Some(value) = entry.value {
                                inputs
                                    .push(SpawnInput::Constant(self.spawn_value(checker, value)?));
                            }
                        }
                        recipes.push(SpawnRecipe {
                            site: value,
                            inputs,
                        });
                        root.get_or_insert(local);
                    } else if root.is_none() {
                        let value = self.spawn_value(checker, value)?;
                        self.frames[0].locals.insert(local, value);
                    } else {
                        return None;
                    }
                    flow = next;
                }
                Flow::Return(Some(value), _) if matches!(checker.get(value).operation, Operation::Local(local) if Some(local) == root) =>
                {
                    return Some(recipes);
                }
                _ => return None,
            }
        }
    }

    fn spawn_value(&mut self, checker: &mut Checker<'_, '_>, value: ValueId) -> Option<ConstantId> {
        self.tasks.push(Task::Evaluate(value, Scope::Call));
        self.run(checker)?;
        let value = self.results.pop()?;
        plain_value(&checker.hir, value).then_some(value)
    }
}

fn plain_value(hir: &Hir, value: ConstantId) -> bool {
    match &hir.constants[value.index()] {
        Constant::String(_) | Constant::EmptyBuffer => false,
        Constant::Record { fields, .. } | Constant::Array { items: fields, .. } => hir
            .constant_fields[fields.start as usize..fields.end as usize]
            .iter()
            .all(|&value| plain_value(hir, value)),
        _ => true,
    }
}
