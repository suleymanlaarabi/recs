use super::*;

impl Verify<'_, '_> {
    pub(super) fn schedule_facts(&self) -> Result {
        let hir = self.hir;
        let facts = &hir.analysis;
        row("schedule", 0, None).check(
            facts.work_slots.len() == hir.declarations.len()
                && facts.cadence_owner.len() == hir.declarations.len()
                && facts.cadences.len() == hir.declarations.len()
                && facts.defaults.tick_period_ns > 0
                && facts.defaults.max_catch_up > 0
                && facts.defaults.max_transition_waves > 0,
            "invalid schedule tables or execution defaults",
        )?;
        let mut expected_events = 0;
        let mut expected_hooks = 0;
        let mut placed_work = 0;
        let mut rank = vec![u32::MAX; hir.declarations.len()];
        for (index, declaration) in hir.declarations.iter().enumerate() {
            let at = row("schedule", index, hir.declaration_info[index].span);
            let owns_cadence = match (facts.cadences[index], declaration.prepared_period) {
                (Some(cadence), Some(id)) => {
                    at.check(matches!(hir.constants[id.index()], Constant::Duration(ns) if ns > 0 && ns == cadence.period_ns), "cadence differs from declaration")?;
                    true
                }
                (None, None) => false,
                _ => return Err(at.error("missing or unexpected cadence")),
            };
            if let Some(owner) = facts.cadence_owner[index] {
                at.check(
                    at.get(&facts.cadences, owner.index())?.is_some()
                        && (owner.index() == index) == owns_cadence,
                    "invalid cadence owner",
                )?;
            }
            let is_work = matches!(
                hir.declaration_info[index].kind,
                DeclarationKind::System | DeclarationKind::Handler
            );
            let is_hook = matches!(declaration.trigger, Some(Trigger::State { .. }));
            expected_events += usize::from(matches!(declaration.trigger, Some(Trigger::Event(..))));
            expected_hooks += usize::from(is_hook);
            if let Some(slot) = facts.work_slots[index] {
                at.get(&facts.slots, slot.index())?;
                placed_work += 1;
            }
            at.check(
                facts.work_slots[index].is_some() == (is_work && !is_hook),
                "missing or unexpected work slot",
            )?;
        }
        row("members", 0, None).check(
            placed_work == facts.members.len(),
            "wrong number of slot members",
        )?;
        row("event_routes", 0, None).check(
            expected_events == facts.event_routes.len(),
            "missing event route",
        )?;
        row("hook_routes", 0, None).check(
            expected_hooks == facts.hook_routes.len(),
            "missing hook route",
        )?;
        let mut seen_slots = vec![false; facts.slots.len()];
        for (index, (phase, slots)) in facts
            .phases
            .iter()
            .map(|phase| (phase.phase, &phase.slots))
            .chain(facts.adjacent.iter().map(|(phase, slots)| (*phase, slots)))
            .enumerate()
        {
            let at = row("phase_slots", index, None);
            self.phase(at, phase)?;
            let phase_slots = at.slice(&facts.slots, slots)?;
            let seen_slots = &mut seen_slots[slots.start as usize..slots.end as usize];
            let mut cadence_group = false;
            for (slot, seen) in phase_slots.iter().zip(seen_slots) {
                if slot.kind == SlotKind::CadenceGroup {
                    at.check(
                        !cadence_group,
                        "multiple cadence groups in a phase slot range",
                    )?;
                    cadence_group = true;
                }
                at.check(
                    !std::mem::replace(seen, true),
                    "slot belongs to multiple phases",
                )?;
            }
        }
        row("slots", 0, None).check(seen_slots.iter().all(|&seen| seen), "unplaced slot")?;
        for (index, slot) in facts.slots.iter().enumerate() {
            let at = row("slots", index, None);
            let members = at.slice(&facts.members, &slot.members)?;
            at.check(!members.is_empty(), "empty slot")?;
            for (member, &id) in slot.members.clone().zip(members) {
                self.work(at, id)?;
                let valid = match slot.kind {
                    SlotKind::Work(work) => work == id && members.len() == 1,
                    SlotKind::CadenceGroup => facts.cadences[id.index()].is_some(),
                };
                at.check(
                    valid
                        && facts.work_slots[id.index()].is_some_and(|slot| slot.index() == index)
                        && std::mem::replace(&mut rank[id.index()], member) == u32::MAX,
                    "invalid slot member",
                )?;
            }
        }
        self.routes()?;
        for (position, &id) in facts
            .exit_hooks
            .iter()
            .chain(&facts.enter_hooks)
            .enumerate()
        {
            let at = row("hook_routes", position, None);
            let entry = &mut rank[id.index()];
            at.check(*entry == u32::MAX, "duplicate hook placement")?;
            *entry = (placed_work + position) as u32;
        }
        for (index, order) in facts.orders.iter().enumerate() {
            let at = row("analysis.orders", index, order.span);
            self.span(at, order.span)?;
            self.work(at, order.before)?;
            self.work(at, order.after)?;
            at.check(
                rank[order.before.index()] < rank[order.after.index()],
                "order edge disagrees with schedule",
            )?;
        }
        for (index, check) in facts.order_checks.iter().enumerate() {
            let at = row("order_checks", index, None);
            self.work(at, check.first)?;
            self.work(at, check.second)?;
            self.kind(at, check.resource)?;
            at.check(
                check.first != check.second,
                "order check refers to a single body",
            )?;
            for id in [check.first_effect, check.second_effect]
                .into_iter()
                .flatten()
            {
                at.get(&facts.effects, id.index())?;
            }
            for id in [check.first_access, check.second_access]
                .into_iter()
                .flatten()
            {
                at.get(&facts.accesses, id.index())?;
            }
        }
        Ok(())
    }

    fn routes(&self) -> Result {
        let hir = self.hir;
        let facts = &hir.analysis;
        let mut previous = None;
        for (index, &(event, work)) in facts.event_routes.iter().enumerate() {
            let at = row("event_routes", index, None);
            self.event(at, event)?;
            self.work(at, work)?;
            let key = (event.index(), work.index());
            at.check(previous.is_none_or(|prior| prior < key)
                && matches!(hir.declarations[work.index()].trigger, Some(Trigger::Event(id, _)) if id == event),
                "invalid or unsorted event route")?;
            previous = Some(key);
        }
        let mut previous = None;
        for (index, route) in facts.hook_routes.iter().enumerate() {
            let at = row("hook_routes", index, None);
            self.variant(at, route.state, route.variant)?;
            self.work(at, route.hook)?;
            let hooks = if route.entering {
                &facts.enter_hooks
            } else {
                &facts.exit_hooks
            };
            let key = (
                route.state.index(),
                route.variant,
                route.entering,
                route.rank,
            );
            at.check(previous.is_none_or(|prior| prior < key)
                && *at.get(hooks, route.rank as usize)? == route.hook
                && matches!(hir.declarations[route.hook.index()].trigger, Some(Trigger::State { state, variant, entering })
                    if (state, variant, entering) == (route.state, route.variant, route.entering)),
                "invalid or unsorted hook route")?;
            previous = Some(key);
        }
        row("hook_routes", 0, None).check(
            facts.hook_routes.len() == facts.enter_hooks.len() + facts.exit_hooks.len(),
            "missing hook route",
        )?;
        let mut initial = facts.initial_hooks.iter().copied();
        for &id in &facts.enter_hooks {
            let at = row("enter_hooks", id.index(), None);
            if matches!(
                at.get(&hir.declarations, id.index())?.trigger,
                Some(Trigger::State { variant: 0, .. })
            ) {
                at.check(
                    initial.next() == Some(id),
                    "initial hooks differ from entry order",
                )?;
            }
        }
        row("initial_hooks", 0, None).check(initial.next().is_none(), "unexpected initial hook")
    }
}
