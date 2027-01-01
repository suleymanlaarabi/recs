//! Order of phases, systems and publications.
use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::*;

#[derive(Clone, Copy)]
struct Edge {
    from: usize,
    to: usize,
    span: Span,
}

/// Phases and work on their way to an order. The nodes of phases are
/// `Startup`, `Update`, `Shutdown`, then the declarations.
#[derive(Default)]
struct Draft {
    phases: Vec<usize>,
    phase_edges: Vec<Edge>,
    /// Phases with work between them.
    adjacent: Vec<Edge>,
    /// Systems and handlers, in source order.
    work: Vec<usize>,
    work_edges: Vec<Edge>,
    /// For each declaration, whether it is a state hook, and one that enters.
    hook: Vec<Option<bool>>,
    /// The phase that contains the work.
    placements: Vec<Option<usize>>,
    /// The phases that the work runs just after and just before.
    anchors: Vec<Option<(Anchor, Anchor)>>,
    /// Repeated phases. They take a place among the work of another phase.
    repeats: Vec<usize>,
}

/// What takes a place in the order of a phase.
#[derive(Clone, Copy)]
enum Place {
    Slot(SlotKind),
    Repeat(usize),
}

type Anchor = Option<(usize, Span)>;

fn phase_node(phase: Phase) -> usize {
    match phase {
        Phase::Startup => 0,
        Phase::Update => 1,
        Phase::Shutdown => 2,
        Phase::Custom(id) => id.index() + 3,
    }
}

fn node_phase(node: usize) -> Phase {
    match node {
        0 => Phase::Startup,
        1 => Phase::Update,
        2 => Phase::Shutdown,
        _ => Phase::Custom(DeclId::from_index(node - 3)),
    }
}

impl Pass<'_> {
    pub(super) fn schedule(&mut self) {
        let count = self.hir.declarations.len();
        self.out.cadences.resize(count, None);
        self.out.work_slots.resize(count, None);
        self.out.cadence_owner.resize(count, None);
        let mut plan = Draft {
            phases: vec![0, 1, 2],
            hook: vec![None; count],
            placements: vec![None; count],
            anchors: vec![None; count],
            ..Draft::default()
        };
        self.collect_work(&mut plan);
        self.place_work(&mut plan);
        let phase_order = order_phases(
            &plan.phases,
            count + 3,
            &plan.phase_edges,
            &plan.adjacent,
            self.diagnostics,
        );
        let (phase, phase_work) = self.rank_work(&plan, &phase_order);
        let (by_phase, hook_edges) = self.sort_orders(&plan, &phase, phase_work.len());
        self.phase_schedules(&phase_order, &phase_work, &by_phase);
        self.order_hooks(&plan, &hook_edges);
        self.route_events(&plan);
    }

    /// The node of a phase that an order names, if it names one.
    fn phase_target(&self, target: OrderTarget) -> Option<usize> {
        let declarations = &self.hir.declaration_info;
        match target {
            OrderTarget::Startup => Some(0),
            OrderTarget::Update => Some(1),
            OrderTarget::Shutdown => Some(2),
            OrderTarget::Declaration(id)
                if matches!(declarations[id.index()].kind, DeclarationKind::Phase)
                    && self.hir.declarations[id.index()].times.is_none() =>
            {
                Some(id.index() + 3)
            }
            _ => None,
        }
    }

    /// The repeated phase that contains the work.
    fn repeat_of(&self, work: usize) -> Option<usize> {
        match self.hir.declarations[work].phase {
            Some(Phase::Custom(id)) if self.hir.declarations[id.index()].times.is_some() => {
                Some(id.index())
            }
            _ => None,
        }
    }

    /// The phase of some work, outside of the repeated one that contains it.
    fn outer_phase(&self, work: usize) -> Option<Phase> {
        let work = self.repeat_of(work).unwrap_or(work);
        self.hir.declarations[work].phase
    }

    /// Finds the phases, the work and the periods.
    fn collect_work(&mut self, plan: &mut Draft) {
        let source = self.hir.declaration_info.first().map(|node| node.span);
        if let Some(span) = source {
            plan.phase_edges.extend([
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
                self.out.cadences[index] = Some(Cadence { period_ns });
            }
            if declaration.times.is_some() {
                plan.repeats.push(index);
            } else if matches!(self.kind(id), DeclarationKind::Phase) {
                let node = index + 3;
                plan.phases.push(node);
                plan.phase_edges.extend([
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
                    if let Some(target) = self.phase_target(order.kind.1) {
                        plan.phase_edges
                            .push(directed(node, target, order.kind.0, order.span));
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
                plan.work.push(index);
                if let Some(Trigger::State { entering, .. }) = declaration.trigger {
                    plan.hook[index] = Some(entering);
                }
            }
        }
    }

    /// Reads the orders: where work runs among the phases and other work.
    fn place_work(&mut self, plan: &mut Draft) {
        let works = plan.work.iter().chain(&plan.repeats).copied();
        for index in works.collect::<Vec<_>>() {
            let declaration = &self.hir.declarations[index];
            let mut before = None;
            let mut after = None;
            for order in slice(&self.hir.orders, declaration.order.clone()) {
                let (direction, target) = order.kind;
                if let Some(phase) = self.phase_target(target) {
                    if plan.hook[index].is_some() {
                        self.diagnostics.push(Diagnostic::new(
                            "E323",
                            order.span,
                            "state hooks have no phase placement",
                        ));
                        continue;
                    }
                    if let Some(placement) = self.outer_phase(index) {
                        plan.phase_edges.push(directed(
                            phase_node(placement),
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
                    match (plan.hook[edge.from], plan.hook[edge.to]) {
                        (None, None) | (Some(false), Some(false)) | (Some(true), Some(true)) => {
                            plan.work_edges.push(edge);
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
                plan.phase_edges.push(edge);
                plan.adjacent.push(edge);
            }
            plan.anchors[index] = Some((after, before));
            if plan.hook[index].is_none() && before.is_none() && after.is_none() {
                plan.placements[index] = Some(self.outer_phase(index).map_or(1, phase_node));
            }
        }
        for edge in &plan.work_edges {
            if let (Some(from), Some(to)) = (plan.placements[edge.from], plan.placements[edge.to])
                && from != to
            {
                plan.phase_edges.push(Edge {
                    from,
                    to,
                    span: edge.span,
                });
            }
        }
    }

    /// Gives each work its rank. A phase has an odd rank, the work between
    /// two phases an even one.
    fn rank_work(
        &mut self,
        plan: &Draft,
        phase_order: &[usize],
    ) -> (Vec<Option<usize>>, Vec<Vec<usize>>) {
        let count = plan.hook.len();
        let mut ranks = vec![0; count + 3];
        for (rank, &phase) in phase_order.iter().enumerate() {
            ranks[phase] = rank * 2 + 1;
        }
        let mut phase = vec![None; count];
        let mut phase_work = vec![Vec::new(); phase_order.len() * 2 + 1];
        for &index in &plan.repeats {
            if self.repeat_of(index).is_some() {
                self.diagnostics.push(Diagnostic::new(
                    "E323",
                    self.span(Site::Declaration(DeclId::from_index(index))),
                    "a repeated phase cannot contain another one",
                ));
            }
            if let Some(placement) = plan.placements[index] {
                phase[index] = Some(ranks[placement]);
            }
        }
        for &index in &plan.work {
            if plan.hook[index].is_some() {
                continue;
            }
            let declaration = &self.hir.declarations[index];
            let (after, before) = plan.anchors[index].unwrap();
            let rank = if let Some(placement) = plan.placements[index] {
                if self.out.cadences[index].is_some()
                    && (placement == 0
                        || self.repeat_of(index).is_some()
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
                plan.placements[index]
                    .and_then(|phase| phase.checked_sub(3))
                    .filter(|&id| self.out.cadences[id].is_some())
                    .map(DeclId::from_index)
            };
            phase[index] = Some(rank);
            phase_work[rank].push(index);
        }
        (phase, phase_work)
    }

    /// Splits the orders between the ranks and the two kinds of hooks.
    fn sort_orders(
        &mut self,
        plan: &Draft,
        phase: &[Option<usize>],
        ranks: usize,
    ) -> (Vec<Vec<Edge>>, [Vec<Edge>; 2]) {
        let mut by_phase = vec![Vec::new(); ranks];
        let mut hook_edges = [Vec::new(), Vec::new()];
        for &edge in &plan.work_edges {
            match (phase[edge.from], phase[edge.to]) {
                (Some(a), Some(b)) if a == b => by_phase[a].push(edge),
                (Some(a), Some(b)) if a > b => self.diagnostics.push(Diagnostic::new(
                    "E323",
                    edge.span,
                    "order contradicts phase placement",
                )),
                (None, None) => hook_edges[usize::from(plan.hook[edge.from].unwrap())].push(edge),
                _ => {}
            }
            if !plan.repeats.contains(&edge.from) && !plan.repeats.contains(&edge.to) {
                self.out.orders.push(OrderEdge {
                    before: DeclId::from_index(edge.from),
                    after: DeclId::from_index(edge.to),
                    span: edge.span,
                });
            }
        }
        (by_phase, hook_edges)
    }

    /// Orders the work of each rank.
    fn phase_schedules(
        &mut self,
        phase_order: &[usize],
        phase_work: &[Vec<usize>],
        by_phase: &[Vec<Edge>],
    ) {
        for (rank, members) in phase_work.iter().enumerate() {
            let start = self.out.slots.len() as u32;
            self.phase_slots(members, &by_phase[rank], false);
            let slots = start..self.out.slots.len() as u32;
            if rank % 2 == 1 {
                self.out.phases.push(PhaseSchedule {
                    phase: node_phase(phase_order[rank / 2]),
                    slots,
                });
            } else if !slots.is_empty() && rank > 0 && rank / 2 < phase_order.len() {
                self.out
                    .adjacent
                    .push((node_phase(phase_order[rank / 2 - 1]), slots));
            }
        }
    }

    /// Orders the hooks that leave a state, then those that enter one.
    fn order_hooks(&mut self, plan: &Draft, edges: &[Vec<Edge>; 2]) {
        for entering in [false, true] {
            let members: Vec<_> = plan
                .work
                .iter()
                .copied()
                .filter(|&id| plan.hook[id] == Some(entering))
                .collect();
            let ordered = topo(
                &members,
                plan.hook.len(),
                &edges[usize::from(entering)],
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
                            Some(Trigger::State { state, variant, .. })
                                if variant == self.hir.initial_variant(state)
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
    }

    fn route_events(&mut self, plan: &Draft) {
        self.out
            .event_routes
            .extend(plan.work.iter().filter_map(|&id| {
                if let Some(Trigger::Event(event, _)) = self.hir.declarations[id].trigger {
                    Some((event, DeclId::from_index(id)))
                } else {
                    None
                }
            }));
        self.out
            .event_routes
            .sort_unstable_by_key(|&(event, handler)| (event.index(), handler.index()));
    }

    fn is_repeat(&self, id: usize) -> bool {
        self.hir.declarations[id].times.is_some()
    }

    fn times(&self, repeat: usize) -> u32 {
        let constant = self.hir.declarations[repeat].prepared_times;
        match constant.map(|id| &self.hir.constants[id.index()]) {
            Some(&Constant::Int(times)) => times as u32,
            _ => 1,
        }
    }

    fn phase_slots(&mut self, members: &[usize], edges: &[Edge], inside: bool) {
        if members.is_empty() {
            return;
        }
        // A repeated phase holds one place, then orders its own work.
        let mut places: Vec<(usize, Vec<usize>)> = Vec::new();
        if !inside {
            for &member in members {
                let Some(repeat) = self.repeat_of(member) else {
                    continue;
                };
                match places.iter_mut().find(|(id, _)| *id == repeat) {
                    Some((_, works)) => works.push(member),
                    None => places.push((repeat, vec![member])),
                }
            }
        }
        if edges.is_empty()
            && places.is_empty()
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
        let mut group = None;
        let mut groups = Vec::new();
        let mut timed_members = Vec::new();
        let mut slot_of = HashMap::new();
        for (place, (repeat, works)) in places.iter().enumerate() {
            groups.push(Place::Repeat(place));
            slot_of.insert(*repeat, groups.len() - 1);
            slot_of.extend(works.iter().map(|&work| (work, groups.len() - 1)));
        }
        for &member in members {
            if slot_of.contains_key(&member) {
                continue;
            }
            let id = DeclId::from_index(member);
            let slot = if self.out.cadences[member].is_some() {
                timed_members.push(member);
                *group.get_or_insert_with(|| {
                    groups.push(Place::Slot(SlotKind::CadenceGroup));
                    groups.len() - 1
                })
            } else {
                groups.push(Place::Slot(SlotKind::Work(id)));
                groups.len() - 1
            };
            slot_of.insert(member, slot);
        }
        let mut outer = Vec::new();
        let mut inner = Vec::new();
        let mut within = Vec::new();
        for &edge in edges {
            // A repeated phase without work has no place.
            let (Some(&from), Some(&to)) = (slot_of.get(&edge.from), slot_of.get(&edge.to)) else {
                continue;
            };
            let repeated = matches!(groups[from], Place::Repeat(_));
            if from == to && repeated && !self.is_repeat(edge.from) && !self.is_repeat(edge.to) {
                within.push((from, edge));
            } else if from == to && group == Some(from) {
                inner.push(edge);
            } else {
                outer.push(Edge {
                    from,
                    to,
                    span: edge.span,
                });
            }
        }
        let nodes: Vec<_> = (0..groups.len()).collect();
        let (message, help) = if group.is_some() {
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
            let kind = match groups[slot] {
                Place::Slot(kind) => kind,
                Place::Repeat(place) => {
                    let (repeat, works) = &places[place];
                    let edges: Vec<_> = (within.iter())
                        .filter_map(|&(at, edge)| (at == slot).then_some(edge))
                        .collect();
                    let first = self.out.slots.len() as u32;
                    self.phase_slots(works, &edges, true);
                    self.out.repeats.push(Repeat {
                        phase: DeclId::from_index(*repeat),
                        slots: first..self.out.slots.len() as u32,
                        times: self.times(*repeat),
                    });
                    continue;
                }
            };
            let start = self.out.members.len() as u32;
            let id = SlotId(self.out.slots.len() as u32);
            match kind {
                SlotKind::CadenceGroup => {
                    for member in topo_sparse(&timed_members, &inner, self.diagnostics) {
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
