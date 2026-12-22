use super::*;

/// Bake straight-line constructors whose inputs can all be prepared without
/// observing the running world. Keep the original flows for effect analysis
/// and for constructors with dynamic inputs or failing arithmetic.
pub(in crate::semantic) fn bake_spawns(checker: &mut Checker<'_, '_>) {
    if !checker.diagnostics.is_empty() {
        return;
    }
    for (function, domains) in &checker.ast.spawn_constructors {
        let constants = checker.hir.constants.len();
        let fields = checker.hir.constant_fields.len();
        let root = checker.hir.declarations[function.index()].root.unwrap();
        let mut evaluator = Calls::new(0);
        evaluator.mode = Mode::Spawn;
        evaluator.frames.push(Frame {
            call: checker.hir.flows[root.index()].span,
            locals: HashMap::default(),
        });
        let recipes = evaluator.spawn_sequence(checker, root, domains);
        if let Some(recipes) = recipes.filter(|_| checker.diagnostics.is_empty()) {
            checker.hir.spawn_batches.insert(function.index(), recipes);
        } else {
            for domain in domains {
                checker.hir.needs_expansion = true;
                checker.hir.expansion_ranges.push(domain.span);
            }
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
        domains: &[SpawnDomain],
    ) -> Option<Vec<SpawnRecipe>> {
        let mut recipes = Vec::new();
        let mut bindings = Vec::new();
        let mut groups = Vec::new();
        let mut root = None;
        loop {
            match checker.hir.flows[flow.index()].kind {
                Flow::Bind(local, value, next) => {
                    if let Operation::Spawn(_, ref entries) = checker.get(value).operation {
                        let mut inputs = Vec::new();
                        let mut sources = Vec::new();
                        let repeated = domains
                            .get(groups.len())
                            .is_some_and(|d| d.child == recipes.len());
                        for index in entries.clone() {
                            let entry = checker.hir.entries[index as usize];
                            if let Key::Pair { target, .. } = entry.key {
                                let input = match checker.get(target).operation {
                                    Operation::Local(local) if Some(local) == root => {
                                        SpawnInput::Root
                                    }
                                    _ => SpawnInput::Constant(self.spawn_value(checker, target)?),
                                };
                                if repeated && input != SpawnInput::Root {
                                    sources.push((inputs.len(), target));
                                }
                                inputs.push(input);
                            }
                            if let Some(value) = entry.value {
                                if repeated {
                                    sources.push((inputs.len(), value));
                                }
                                inputs
                                    .push(SpawnInput::Constant(self.spawn_value(checker, value)?));
                            }
                        }
                        if repeated {
                            groups.push(sources);
                        }
                        recipes.push(SpawnRecipe {
                            site: value,
                            inputs,
                            count: 1,
                            columns: Vec::new(),
                        });
                        root.get_or_insert(local);
                    } else if root.is_none() {
                        if !domains.is_empty() {
                            bindings.push((local, value));
                        }
                        let value = self.spawn_value(checker, value)?;
                        self.frames[0].locals.insert(local, value);
                    } else {
                        return None;
                    }
                    flow = next;
                }
                Flow::Return(Some(value), _) if matches!(checker.get(value).operation, Operation::Local(local) if Some(local) == root) =>
                {
                    if groups.len() != domains.len() {
                        return None;
                    }
                    for (domain, sources) in domains.iter().zip(groups) {
                        self.fill_domain(
                            checker,
                            domain,
                            &mut recipes[domain.child],
                            &bindings,
                            sources,
                        )?;
                    }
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

/// A binding is evaluated again only if it reads an iteration literal or
/// a preceding varying binding. Never speculate about conditional operands.
fn varies(
    checker: &Checker<'_, '_>,
    value: ValueId,
    literals: &[(ValueId, usize, bool)],
    locals: &[(LocalId, ValueId)],
) -> bool {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match checker.get(value).operation {
            Operation::Literal(_) if literals.iter().any(|&(id, ..)| id == value) => return true,
            Operation::Local(id) if locals.iter().any(|&(local, _)| id == local) => return true,
            Operation::Global(_) | Operation::Default(_) => continue,
            Operation::ShortCircuit { .. } => return true,
            _ => {
                let mut index = 0;
                while let Some(child) = dependency(checker, value, index, |_| None) {
                    pending.push(child);
                    index += 1;
                }
            }
        }
    }
    false
}

impl Calls {
    fn fill_domain(
        &mut self,
        checker: &mut Checker<'_, '_>,
        domain: &SpawnDomain,
        recipe: &mut SpawnRecipe,
        bindings: &[(LocalId, ValueId)],
        sources: Vec<(usize, ValueId)>,
    ) -> Option<()> {
        let rank = domain.first.len();
        let literals: Vec<_> = checker
            .iterations
            .iter()
            .filter_map(|&(id, slot, negative)| {
                let axis = slot.checked_sub(domain.first_slot)? as usize;
                (axis < rank).then_some((id, axis, negative))
            })
            .collect();
        recipe.count = domain.count;
        if literals.is_empty() {
            return Some(());
        }
        let mut locals = Vec::new();
        for &(local, value) in bindings {
            if varies(checker, value, &literals, &locals) {
                locals.push((local, value));
            }
        }
        let mut outputs = Vec::new();
        let mut first = Vec::new();
        for (input, value) in sources {
            if !varies(checker, value, &literals, &locals) {
                continue;
            }
            let SpawnInput::Constant(id) = recipe.inputs[input] else {
                return None;
            };
            let start = first.len();
            checker.scalars(id, &mut first).then_some(())?;
            outputs.push((input, value, start..first.len()));
        }
        let mut columns = vec![None; first.len()];
        let marks = (
            checker.hir.constants.len(),
            checker.hir.constant_fields.len(),
        );
        let mut numbers = Vec::with_capacity(rank);
        let mut bits = Vec::with_capacity(first.len());
        let mut row = 0;
        let template = self.frames[0].locals.clone();
        // Keep only the first row in the constant arena. Later rows reuse
        // its typed expressions and temporary storage, even for const calls.
        let result = domain.range.visit(&mut numbers, &mut |numbers| {
            if row != 0 {
                self.remaining = INSTRUCTION_LIMIT;
                for &(id, axis, negative) in &literals {
                    let n = numeric::literal(
                        "",
                        Number::Generated(numbers[axis]),
                        checker.get(id).ty,
                        negative,
                    )?;
                    checker.hir.values[id.index()].operation = Operation::Literal(n);
                }
                for &(local, value) in &locals {
                    let result = self.spawn_value(checker, value)?;
                    self.frames[0].locals.insert(local, result);
                }
                for &(input, value, ref range) in &outputs {
                    bits.clear();
                    let id = self.spawn_value(checker, value)?;
                    checker.scalars(id, &mut bits).then_some(())?;
                    for (leaf, (offset, &n)) in range.clone().zip(&bits).enumerate() {
                        if columns[offset].is_none() && n != first[offset] {
                            let mut values = Vec::with_capacity(domain.count);
                            values.resize(row, first[offset]);
                            columns[offset] = Some(recipe.columns.len());
                            recipe.columns.push(SpawnColumn {
                                input,
                                leaf,
                                bits: values,
                            });
                        }
                        if let Some(index) = columns[offset] {
                            recipe.columns[index].bits.push(n);
                        }
                    }
                }
                checker.hir.constants.truncate(marks.0);
                checker.hir.constant_fields.truncate(marks.1);
            }
            row += 1;
            Some(())
        });
        self.frames[0].locals = template;
        for (id, axis, negative) in literals {
            let n = numeric::literal(
                "",
                Number::Generated(domain.first[axis]),
                checker.get(id).ty,
                negative,
            )?;
            checker.hir.values[id.index()].operation = Operation::Literal(n);
        }
        result?;
        debug_assert_eq!(row, domain.count);
        Some(())
    }
}
