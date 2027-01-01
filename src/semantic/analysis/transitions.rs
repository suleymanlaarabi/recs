//! State transitions, and the proof that their waves end.
use super::*;

#[derive(Clone, Copy)]
struct Request {
    machine: DeclId,
    destination: u32,
    effect: EffectId,
}

impl Pass<'_> {
    pub(super) fn transitions(&mut self) {
        if self.hir.variants.is_empty()
            || !self
                .out
                .effects
                .iter()
                .any(|effect| matches!(effect.kind, EffectKind::Transition(..)))
        {
            return;
        }
        let count = self.hir.declarations.len();
        let mut requests = vec![Vec::new(); count];
        let mut exact = vec![true; count];
        let mut seen = vec![0; self.hir.flows.len()];
        let mut pending = Vec::new();
        let mut stamp = 0;
        for (owner, summary) in self.summaries[..count].iter().enumerate() {
            let declaration = &self.hir.declarations[owner];
            let Some(root) = declaration.root else {
                continue;
            };
            let mut destinations = HashSet::new();
            for &effect in &summary.effects {
                let entry = self.out.effects[effect.index()];
                if let EffectKind::Transition(machine, destination) = entry.kind
                    && !entry.conditional
                    && destinations.insert((machine, destination))
                {
                    requests[owner].push(Request {
                        machine,
                        destination,
                        effect,
                    });
                }
            }
            for &effect in &summary.effects {
                let EffectKind::Transition(machine, destination) =
                    self.out.effects[effect.index()].kind
                else {
                    continue;
                };
                if !destinations.insert((machine, destination)) {
                    continue;
                }
                stamp += 1;
                pending.push(root);
                let mut must = true;
                while let Some(flow) = pending.pop() {
                    if seen[flow.index()] == stamp {
                        continue;
                    }
                    seen[flow.index()] = stamp;
                    if matches!(self.hir.flows[flow.index()].kind, Flow::Transition(s, d, _) if s == machine && d == destination)
                    {
                        continue;
                    }
                    let before = pending.len();
                    pending.extend(self.hir.reachable_successors(flow).into_iter().flatten());
                    if pending.len() == before {
                        must = false;
                        pending.clear();
                        break;
                    }
                }
                if must {
                    requests[owner].push(Request {
                        machine,
                        destination,
                        effect,
                    });
                }
            }
            destinations.clear();
            destinations.extend(
                requests[owner]
                    .iter()
                    .map(|request| (request.machine, request.destination)),
            );
            exact[owner] =
                summary
                    .effects
                    .iter()
                    .all(|id| match self.out.effects[id.index()].kind {
                        EffectKind::Transition(machine, destination) => {
                            destinations.contains(&(machine, destination))
                        }
                        _ => true,
                    });
        }
        let initial: Vec<_> = self
            .out
            .initial_hooks
            .iter()
            .flat_map(|id| requests[id.index()].iter().copied())
            .collect();
        let initial_exact = self.out.initial_hooks.iter().all(|id| exact[id.index()]);
        self.prove_waves(
            initial,
            HashMap::new(),
            true,
            initial_exact,
            &requests,
            &exact,
        );
        for (owner, declaration) in self.hir.declarations.iter().enumerate() {
            if requests[owner].is_empty()
                || matches!(
                    self.hir.declaration_info[owner].kind,
                    DeclarationKind::Function
                )
            {
                continue;
            }
            let mut current = if matches!(declaration.trigger, Some(Trigger::Event(..))) {
                // Event guards were evaluated at publication, possibly in another tick.
                Vec::new()
            } else {
                self.state_guard(declaration.condition)
            };
            if let Some(Trigger::State {
                state,
                variant,
                entering: true,
            }) = declaration.trigger
            {
                current.push((state, variant));
            }
            self.prove_waves(
                requests[owner].clone(),
                current.into_iter().collect(),
                false,
                exact[owner],
                &requests,
                &exact,
            );
        }
    }

    fn state_guard(&self, condition: Option<ValueId>) -> Vec<(DeclId, u32)> {
        let mut facts = Vec::new();
        let mut pending = Vec::new();
        pending.extend(condition);
        while let Some(id) = pending.pop() {
            match self.hir.values[id.index()].operation {
                Operation::Variant { state, index } => facts.push((state, index)),
                Operation::ShortCircuit {
                    left,
                    right,
                    evaluate_right_on: true,
                    otherwise: None,
                } => pending.extend([left, right]),
                _ => {}
            }
        }
        facts
    }

    fn prove_waves(
        &mut self,
        mut wave: Vec<Request>,
        mut current: HashMap<DeclId, u32>,
        initial: bool,
        mut known: bool,
        by_hook: &[Vec<Request>],
        exact: &[bool],
    ) {
        let mut next = Vec::new();
        let mut seen = HashSet::new();
        let mut changed = HashSet::new();
        for _ in u32::from(initial)..self.out.defaults.max_transition_waves {
            if wave.is_empty() || self.check_wave(&wave, &current, initial) || !known {
                break;
            }
            changed.clear();
            for request in &wave {
                let old = current
                    .get(&request.machine)
                    .copied()
                    .or(initial.then(|| self.hir.initial_variant(request.machine)));
                let Some(old) = old else {
                    // An unknown old variant can select additional exit hooks.
                    return;
                };
                if old == request.destination || !changed.insert(request.machine) {
                    continue;
                }
                current.insert(request.machine, request.destination);
                let routes = &self.out.hook_routes;
                let start =
                    routes.partition_point(|route| route.state.index() < request.machine.index());
                for route in routes[start..]
                    .iter()
                    .take_while(|route| route.state == request.machine)
                {
                    if route.variant
                        == if route.entering {
                            request.destination
                        } else {
                            old
                        }
                    {
                        next.extend_from_slice(&by_hook[route.hook.index()]);
                        known &= exact[route.hook.index()];
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            let mut states: Vec<_> = current
                .iter()
                .map(|(&machine, &state)| (machine.index(), state))
                .collect();
            states.sort_unstable();
            let mut destinations: Vec<_> = next
                .iter()
                .map(|request| (request.machine.index(), request.destination))
                .collect();
            destinations.sort_unstable();
            destinations.dedup();
            if !seen.insert((states, destinations)) {
                break;
            }
            std::mem::swap(&mut next, &mut wave);
            next.clear();
        }
    }

    #[cold]
    fn check_wave(
        &mut self,
        requests: &[Request],
        current: &HashMap<DeclId, u32>,
        initial: bool,
    ) -> bool {
        // With an unknown current variant, any one destination may be a no-op.
        let mut remaining = HashMap::<DeclId, [Option<Request>; 3]>::new();
        let mut conflict = false;
        for &request in requests {
            let active = current
                .get(&request.machine)
                .copied()
                .or(initial.then(|| self.hir.initial_variant(request.machine)));
            if active == Some(request.destination) {
                continue;
            }
            let alternatives = remaining.entry(request.machine).or_default();
            if alternatives
                .iter()
                .flatten()
                .any(|other| other.destination == request.destination)
            {
                continue;
            }
            let limit = if active.is_some() { 2 } else { 3 };
            let Some(index) = alternatives.iter().position(Option::is_none) else {
                continue;
            };
            alternatives[index] = Some(request);
            if index + 1 == limit {
                conflict = true;
                let mut diagnostic = Diagnostic::new(
                    "E329",
                    self.out.effects[request.effect.index()].span,
                    "contradictory destinations in the same transition wave",
                );
                for other in alternatives[..index].iter().flatten() {
                    diagnostic = self.witness(
                        diagnostic.note(
                            self.out.effects[other.effect.index()].span,
                            "other transition request",
                        ),
                        other.effect,
                    );
                }
                self.diagnostics
                    .push(self.witness(diagnostic, request.effect));
            }
        }
        conflict
    }
}
