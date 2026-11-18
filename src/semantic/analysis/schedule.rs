use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Edge {
    pub from: usize,
    pub to: usize,
    span: Span,
}

pub(super) struct Schedule {
    pub phase: Vec<Option<usize>>,
    pub periodic: Vec<bool>,
    pub edges: Vec<Edge>,
    pub hook: Vec<Option<bool>>,
}

impl Pass<'_> {
    pub(super) fn schedule(&mut self) -> Schedule {
        let count = self.hir.declarations.len();
        let builtin = |phase| match phase {
            Phase::Startup => 0,
            Phase::Update => 1,
            Phase::Shutdown => 2,
            Phase::Custom(id) => id.index() + 3,
        };
        let declarations = &self.hir.declaration_info;
        let resolve_phase = |target| match target {
            OrderTarget::Startup => Some(0),
            OrderTarget::Update => Some(1),
            OrderTarget::Shutdown => Some(2),
            OrderTarget::Declaration(id)
                if matches!(declarations[id.index()].kind, DeclarationKind::Phase) =>
            {
                Some(id.index() + 3)
            }
            _ => None,
        };
        let mut phases = vec![0, 1, 2];
        let mut phase_edges = Vec::new();
        let mut work = Vec::new();
        let mut hook = vec![None; count];
        self.out.cadences.resize(count, None);
        self.out.work_slots.resize(count, None);
        let source = self.hir.declaration_info.first().map(|node| node.span);
        if let Some(span) = source {
            phase_edges.extend([
                Edge {
                    from: 0,
                    to: 1,
                    span,
                },
                Edge {
                    from: 1,
                    to: 2,
                    span,
                },
            ]);
        }
        for (index, declaration) in self.hir.declarations.iter().enumerate() {
            let id = DeclId::from_index(index);
            let span = self.span(Site::Declaration(id));
            if let Some(constant) = declaration.prepared_period
                && let Constant::Duration(period_ns) = self.hir.constants[constant.index()]
            {
                if period_ns == 0 {
                    self.diagnostics.push(Diagnostic::new(
                        "E322",
                        self.hir.values[declaration.period.unwrap().index()].span,
                        "a cadence needs a positive period",
                    ));
                }
                self.out.cadences[index] = Some(Cadence {
                    clock: if declaration.real_time {
                        Clock::RealTime
                    } else {
                        Clock::Simulation
                    },
                    period_ns,
                });
            }
            if matches!(self.kind(id), DeclarationKind::Phase) {
                let node = index + 3;
                phases.push(node);
                phase_edges.extend([
                    Edge {
                        from: 0,
                        to: node,
                        span,
                    },
                    Edge {
                        from: node,
                        to: 2,
                        span,
                    },
                ]);
                for order in slice(&self.hir.orders, declaration.order.clone()) {
                    if let Some(target) = resolve_phase(order.kind.1) {
                        phase_edges.push(directed(node, target, order.kind.0, order.span));
                    } else {
                        self.diagnostics.push(Diagnostic::new(
                            "E323",
                            order.span,
                            "a phase can only order other phases",
                        ));
                    }
                }
            } else if matches!(
                self.kind(id),
                DeclarationKind::System | DeclarationKind::Handler
            ) {
                work.push(index);
                if let Some(Trigger::State { entering, .. }) = declaration.trigger {
                    hook[index] = Some(entering);
                }
            }
        }
        let mut placements = vec![None; count];
        let mut anchors = vec![None; count];
        let mut work_edges = Vec::new();
        let mut adjacent = Vec::new();
        for &index in &work {
            let declaration = &self.hir.declarations[index];
            let mut before = None;
            let mut after = None;
            for order in slice(&self.hir.orders, declaration.order.clone()) {
                let (direction, target) = order.kind;
                if let Some(phase) = resolve_phase(target) {
                    if hook[index].is_some() {
                        self.diagnostics.push(Diagnostic::new(
                            "E323",
                            order.span,
                            "state hooks have no phase placement",
                        ));
                        continue;
                    }
                    if let Some(placement) = declaration.phase {
                        phase_edges.push(directed(
                            builtin(placement),
                            phase,
                            direction,
                            order.span,
                        ));
                    } else {
                        let anchor: &mut Option<(usize, Span)> = if direction == Direction::Before {
                            &mut before
                        } else {
                            &mut after
                        };
                        if let Some((previous, span)) = *anchor
                            && previous != phase
                        {
                            self.diagnostics.push(
                                Diagnostic::new(
                                    "E323",
                                    order.span,
                                    "incompatible adjacent phase placements",
                                )
                                .note(span, "other placement is here"),
                            );
                        }
                        *anchor = Some((phase, order.span));
                    }
                } else if let OrderTarget::Declaration(target) = target {
                    let edge = directed(index, target.index(), direction, order.span);
                    match (hook[edge.from], hook[edge.to]) {
                        (None, None) | (Some(false), Some(false)) | (Some(true), Some(true)) => {
                            work_edges.push(edge);
                        }
                        (Some(false), Some(true)) => {}
                        _ => self.diagnostics.push(Diagnostic::new(
                            "E323",
                            order.span,
                            "order crosses incompatible execution contexts",
                        )),
                    }
                }
            }
            if let (Some((after, _)), Some((before, span))) = (after, before) {
                let edge = Edge {
                    from: after,
                    to: before,
                    span,
                };
                phase_edges.push(edge);
                adjacent.push(edge);
            }
            anchors[index] = Some((after, before));
            if hook[index].is_none() && before.is_none() && after.is_none() {
                placements[index] = Some(declaration.phase.map_or(1, builtin));
            }
        }
        for edge in &work_edges {
            if let (Some(from), Some(to)) = (placements[edge.from], placements[edge.to])
                && from != to
            {
                phase_edges.push(Edge {
                    from,
                    to,
                    span: edge.span,
                });
            }
        }
        let phase_order = order_phases(
            &phases,
            count + 3,
            &phase_edges,
            &adjacent,
            self.diagnostics,
        );
        let mut ranks = vec![0; count + 3];
        for (rank, &phase) in phase_order.iter().enumerate() {
            ranks[phase] = rank * 2 + 1;
        }
        let mut phase = vec![None; count];
        let mut periodic = vec![false; count];
        self.out.cadence_owner.resize(count, None);
        let mut phase_work = vec![Vec::new(); phase_order.len() * 2 + 1];
        for &index in &work {
            if hook[index].is_some() {
                continue;
            }
            let declaration = &self.hir.declarations[index];
            let (after, before) = anchors[index].unwrap();
            let rank = if let Some(placement) = placements[index] {
                periodic[index] = self.out.cadences[index].is_some()
                    || placement
                        .checked_sub(3)
                        .is_some_and(|id| self.out.cadences[id].is_some());
                if self.out.cadences[index].is_some()
                    && (placement == 0
                        || placement == 2
                        || placement
                            .checked_sub(3)
                            .is_some_and(|id| self.out.cadences[id].is_some()))
                {
                    self.diagnostics.push(Diagnostic::new(
                        "E322",
                        self.hir.values[declaration.period.unwrap().index()].span,
                        "a system cadence is forbidden in a lifecycle or periodic phase",
                    ));
                }
                ranks[placement]
            } else {
                periodic[index] = self.out.cadences[index].is_some();
                let lower = after.map(|(id, span)| (ranks[id] + 1, span));
                let upper = before.map(|(id, span)| (ranks[id] - 1, span));
                if let (Some((a, prior)), Some((b, span))) = (lower, upper)
                    && a != b
                {
                    self.diagnostics.push(
                        Diagnostic::new(
                            "E323",
                            span,
                            "phase constraints require different adjacent slots",
                        )
                        .note(prior, "other adjacent slot selected here"),
                    );
                }
                let (rank, span) = lower.or(upper).unwrap();
                if rank == 0 || rank + 1 == phase_work.len() {
                    self.diagnostics.push(Diagnostic::new(
                        "E323",
                        span,
                        "work must run between Startup and Shutdown",
                    ));
                }
                rank
            };
            self.out.cadence_owner[index] = if self.out.cadences[index].is_some() {
                Some(DeclId::from_index(index))
            } else {
                placements[index]
                    .and_then(|phase| phase.checked_sub(3))
                    .filter(|&id| self.out.cadences[id].is_some())
                    .map(DeclId::from_index)
            };
            phase[index] = Some(rank);
            phase_work[rank].push(index);
        }

        let mut by_phase = vec![Vec::new(); phase_work.len()];
        let mut hook_edges = [Vec::new(), Vec::new()];
        for &edge in &work_edges {
            match (phase[edge.from], phase[edge.to]) {
                (Some(a), Some(b)) if a == b => by_phase[a].push(edge),
                (Some(a), Some(b)) if a > b => self.diagnostics.push(Diagnostic::new(
                    "E323",
                    edge.span,
                    "order contradicts phase placement",
                )),
                (None, None) => hook_edges[usize::from(hook[edge.from].unwrap())].push(edge),
                _ => {}
            }
            self.out.orders.push(OrderEdge {
                before: DeclId::from_index(edge.from),
                after: DeclId::from_index(edge.to),
                span: edge.span,
            });
        }

        for (rank, members) in phase_work.iter().enumerate() {
            let start = self.out.slots.len() as u32;
            self.phase_slots(members, &by_phase[rank]);
            let slots = start..self.out.slots.len() as u32;
            let as_phase = |node| match node {
                0 => Phase::Startup,
                1 => Phase::Update,
                2 => Phase::Shutdown,
                _ => Phase::Custom(DeclId::from_index(node - 3)),
            };
            if rank % 2 == 1 {
                self.out.phases.push(PhaseSchedule {
                    phase: as_phase(phase_order[rank / 2]),
                    slots,
                });
            } else if !slots.is_empty() && rank > 0 && rank / 2 < phase_order.len() {
                self.out
                    .adjacent
                    .push((as_phase(phase_order[rank / 2 - 1]), slots));
            }
        }

        for entering in [false, true] {
            let members: Vec<_> = work
                .iter()
                .copied()
                .filter(|&id| hook[id] == Some(entering))
                .collect();
            let ordered = topo(
                &members,
                count,
                &hook_edges[usize::from(entering)],
                self.diagnostics,
                "cyclic hook order",
                "reorder the hook constraints",
            );
            let result: Vec<_> = ordered.into_iter().map(DeclId::from_index).collect();
            if entering {
                self.out
                    .initial_hooks
                    .extend(result.iter().copied().filter(|id| {
                        matches!(
                            self.hir.declarations[id.index()].trigger,
                            Some(Trigger::State { variant: 0, .. })
                        )
                    }));
                self.out.enter_hooks = result;
            } else {
                self.out.exit_hooks = result;
            }
        }
        for hooks in [&self.out.exit_hooks, &self.out.enter_hooks] {
            for (rank, &hook) in hooks.iter().enumerate() {
                if let Some(Trigger::State {
                    state,
                    variant,
                    entering,
                }) = self.hir.declarations[hook.index()].trigger
                {
                    self.out.hook_routes.push(HookRoute {
                        state,
                        variant,
                        entering,
                        hook,
                        rank: rank as u32,
                    });
                }
            }
        }
        self.out.hook_routes.sort_unstable_by_key(|route| {
            (
                route.state.index(),
                route.variant,
                route.entering,
                route.rank,
            )
        });
        self.out.event_routes.extend(work.iter().filter_map(|&id| {
            if let Some(Trigger::Event(event, _)) = self.hir.declarations[id].trigger {
                Some((event, DeclId::from_index(id)))
            } else {
                None
            }
        }));
        self.out
            .event_routes
            .sort_unstable_by_key(|&(event, handler)| (event.index(), handler.index()));
        Schedule {
            phase,
            periodic,
            edges: work_edges,
            hook,
        }
    }

    fn phase_slots(&mut self, members: &[usize], edges: &[Edge]) {
        if members.is_empty() {
            return;
        }
        if edges.is_empty()
            && members
                .iter()
                .all(|&member| self.out.cadences[member].is_none())
        {
            for &member in members {
                let work = DeclId::from_index(member);
                let start = self.out.members.len() as u32;
                self.out.work_slots[member] = Some(SlotId(self.out.slots.len() as u32));
                self.out.members.push(work);
                self.out.slots.push(Slot {
                    kind: SlotKind::Work(work),
                    members: start..start + 1,
                });
            }
            return;
        }
        let mut group = [None, None];
        let mut groups = Vec::new();
        let mut timed_members = [Vec::new(), Vec::new()];
        let mut slot_of = HashMap::new();
        for &member in members {
            let id = DeclId::from_index(member);
            let slot = if let Some(cadence) = self.out.cadences[member] {
                let index = usize::from(cadence.clock == Clock::RealTime);
                timed_members[index].push(member);
                *group[index].get_or_insert_with(|| {
                    groups.push(SlotKind::CadenceGroup(cadence.clock));
                    groups.len() - 1
                })
            } else {
                groups.push(SlotKind::Work(id));
                groups.len() - 1
            };
            slot_of.insert(member, slot);
        }
        let mut outer = Vec::new();
        let mut inner = [Vec::new(), Vec::new()];
        for &edge in edges {
            let (from, to) = (slot_of[&edge.from], slot_of[&edge.to]);
            if from == to && matches!(groups[from], SlotKind::CadenceGroup(_)) {
                let index = usize::from(matches!(
                    groups[from],
                    SlotKind::CadenceGroup(Clock::RealTime)
                ));
                inner[index].push(edge);
            } else {
                outer.push(Edge {
                    from,
                    to,
                    span: edge.span,
                });
            }
        }
        let nodes: Vec<_> = (0..groups.len()).collect();
        let (message, help) = if group.iter().any(Option::is_some) {
            (
                "cyclic order or split cadence group",
                "break the cycle or place the work entirely before or after the cadence group",
            )
        } else {
            (
                "cyclic work order",
                "change or remove one of the constraints in the cycle",
            )
        };
        let order = topo(&nodes, nodes.len(), &outer, self.diagnostics, message, help);
        for slot in order {
            let kind = groups[slot];
            let start = self.out.members.len() as u32;
            let id = SlotId(self.out.slots.len() as u32);
            match kind {
                SlotKind::CadenceGroup(clock) => {
                    let index = usize::from(clock == Clock::RealTime);
                    for member in
                        topo_sparse(&timed_members[index], &inner[index], self.diagnostics)
                    {
                        self.out.members.push(DeclId::from_index(member));
                        self.out.work_slots[member] = Some(id);
                    }
                }
                SlotKind::Work(member) => {
                    self.out.members.push(member);
                    self.out.work_slots[member.index()] = Some(id);
                }
            }
            self.out.slots.push(Slot {
                kind,
                members: start..self.out.members.len() as u32,
            });
        }
    }
}

fn order_phases(
    nodes: &[usize],
    count: usize,
    edges: &[Edge],
    adjacency: &[Edge],
    diagnostics: &mut Diagnostics,
) -> Vec<usize> {
    let fallback = |diagnostics: &mut Diagnostics| {
        topo(
            nodes,
            count,
            edges,
            diagnostics,
            "cyclic phase order",
            "reorder the phase constraints",
        )
    };
    if adjacency.is_empty() {
        return fallback(diagnostics);
    }
    let mut next = vec![None::<Edge>; count];
    let mut previous = vec![None::<Edge>; count];
    for &edge in adjacency {
        if let Some(prior) = next[edge.from]
            .filter(|prior| prior.to != edge.to)
            .or(previous[edge.to].filter(|prior| prior.from != edge.from))
        {
            diagnostics.push(
                Diagnostic::new(
                    "E323",
                    edge.span,
                    "phase cannot have two different adjacent phases on the same side",
                )
                .note(prior.span, "conflicting adjacency requested here"),
            );
            return fallback(diagnostics);
        }
        next[edge.from] = Some(edge);
        previous[edge.to] = Some(edge);
    }
    let mut chains = Vec::new();
    let mut members = Vec::new();
    let mut chain = vec![None; count];
    let mut position = vec![0; count];
    for &head in nodes {
        if previous[head].is_some() {
            continue;
        }
        let start = members.len();
        let mut node = head;
        loop {
            chain[node] = Some(chains.len());
            position[node] = members.len();
            members.push(node);
            let Some(edge) = next[node] else { break };
            node = edge.to;
        }
        chains.push(start..members.len());
    }
    if members.len() != nodes.len() {
        return fallback(diagnostics);
    }
    let mut outer = Vec::new();
    for &edge in edges {
        let (from, to) = (chain[edge.from].unwrap(), chain[edge.to].unwrap());
        if from != to {
            outer.push(Edge {
                from,
                to,
                span: edge.span,
            });
        } else if position[edge.from] >= position[edge.to] {
            return fallback(diagnostics);
        }
    }
    let ids: Vec<_> = (0..chains.len()).collect();
    topo(
        &ids,
        chains.len(),
        &outer,
        diagnostics,
        "phase order splits an adjacent placement",
        "move the other phase outside the adjacent pair",
    )
    .into_iter()
    .flat_map(|id| members[chains[id].clone()].iter().copied())
    .collect()
}

fn directed(node: usize, target: usize, direction: Direction, span: Span) -> Edge {
    let (from, to) = if direction == Direction::Before {
        (node, target)
    } else {
        (target, node)
    };
    Edge { from, to, span }
}

fn topo_sparse(nodes: &[usize], edges: &[Edge], diagnostics: &mut Diagnostics) -> Vec<usize> {
    if edges.is_empty() {
        return nodes.to_vec();
    }
    let ids: HashMap<_, _> = nodes
        .iter()
        .enumerate()
        .map(|(id, &node)| (node, id))
        .collect();
    let edges: Vec<_> = edges
        .iter()
        .map(|edge| Edge {
            from: ids[&edge.from],
            to: ids[&edge.to],
            span: edge.span,
        })
        .collect();
    topo(
        &(0..nodes.len()).collect::<Vec<_>>(),
        nodes.len(),
        &edges,
        diagnostics,
        "cyclic order at simultaneous deadlines",
        "reorder the constraints inside the cadence group",
    )
    .into_iter()
    .map(|id| nodes[id])
    .collect()
}

fn topo(
    nodes: &[usize],
    count: usize,
    edges: &[Edge],
    diagnostics: &mut Diagnostics,
    message: &'static str,
    help: &'static str,
) -> Vec<usize> {
    if edges.is_empty() {
        return nodes.to_vec();
    }
    let graph = Edges::from_pairs(
        count,
        edges
            .iter()
            .enumerate()
            .map(|(index, edge)| (edge.from, index)),
    );
    let mut indegree = vec![0; count];
    for edge in edges {
        indegree[edge.to] += 1;
    }
    let mut ready: BinaryHeap<_> = nodes
        .iter()
        .copied()
        .filter(|&id| indegree[id] == 0)
        .map(Reverse)
        .collect();
    let mut order = Vec::with_capacity(nodes.len());
    while let Some(Reverse(node)) = ready.pop() {
        order.push(node);
        for &id in graph.at(node) {
            let edge = edges[id];
            indegree[edge.to] -= 1;
            if indegree[edge.to] == 0 {
                ready.push(Reverse(edge.to));
            }
        }
    }
    if let Some(&blocked) = nodes.iter().find(|&&id| indegree[id] != 0) {
        let incoming = Edges::from_pairs(
            count,
            edges
                .iter()
                .enumerate()
                .map(|(index, edge)| (edge.to, index)),
        );
        let mut positions = vec![None; count];
        let mut path: Vec<usize> = Vec::new();
        let mut node = blocked;
        loop {
            if let Some(start) = positions[node] {
                let cycle = &path[start..];
                let primary = *cycle
                    .iter()
                    .min_by_key(|&&id| edges[id].span.start)
                    .unwrap();
                let first = edges[primary];
                let mut diagnostic = Diagnostic::new("E324", first.span, message).help(help);
                for &id in cycle.iter().filter(|&&id| id != primary) {
                    diagnostic = diagnostic.note(edges[id].span, "another constraint in the cycle");
                }
                diagnostics.push(diagnostic);
                break;
            }
            positions[node] = Some(path.len());
            let id = *incoming
                .at(node)
                .iter()
                .find(|&&id| indegree[edges[id].from] != 0)
                .unwrap();
            path.push(id);
            node = edges[id].from;
        }
        order.extend(nodes.iter().copied().filter(|&id| indegree[id] != 0));
    }
    order
}
