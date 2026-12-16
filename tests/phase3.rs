use recs::ir::*;
use recs::source::{Diagnostic, FileId, Source};
use recs::syntax::ast::Assign;

fn lower(text: &str) -> Result<Hir, Vec<Diagnostic>> {
    recs::lower(&Source::new(FileId(3), "analysis.ecs", text).unwrap())
}

fn valid(text: &str) -> Hir {
    lower(text).unwrap_or_else(|errors| panic!("{text}\n{errors:?}"))
}

fn rejects(text: &str, code: &str, token: &str) -> Diagnostic {
    let errors = lower(text).err().expect("program should be rejected");
    let start = text.find(token).unwrap();
    let index = errors
        .iter()
        .position(|error| {
            error.code == code
                && error.primary.start as usize == start
                && error.primary.file == FileId(3)
        })
        .unwrap_or_else(|| panic!("expected {code} at {token}, got {errors:?}"));
    errors.into_iter().nth(index).unwrap()
}

#[test]
fn loans_follow_paths_and_argument_evaluation_order() {
    let declarations = "struct Data(x: i32, y: i32) player { Data: {1, 2} }";
    valid(&format!(
        "{declarations}
        fn both(x: &mut i32, y: &mut i32) {{ x = 0; y = 0; }}
        system Run {{
            if let a = player[Data] {{
                both(&mut a.x, &mut a.y);
                if let b = player[Data] {{ b.x = 3; }}
            }}
        }}"
    ));
    let error = rejects(
        &format!(
            "{declarations}
        fn borrow(x: &mut i32, y: i32) {{ x = y; }}
        system Run {{ if let a = player[Data] {{ borrow(&mut a.x, a.x); }} }}"
        ),
        "E320",
        "a.x);",
    );
    assert_eq!(error.notes.len(), 1);
    let error = rejects(
        &format!(
            "{declarations}
        system Run {{ if let a = player[Data] {{
            if let b = player[Data] {{ b.x = 2; }}
            a.y = 3;
        }} }}"
        ),
        "E320",
        "if let b",
    );
    assert_eq!(error.notes.len(), 1);
    valid(&format!(
        "{declarations}
        state Mode {{ A, B }}
        system Run {{ if let a = player[Data] {{
            if Mode.A {{ a.x = 3; }}
            else {{ if let b = player[Data] {{ b.x = 2; }} }}
        }} }}"
    ));
}

#[test]
fn dynamic_loan_check_is_conditioned_on_the_second_binding() {
    let hir = valid(
        "
        struct Data(x: i32)
        relation Link()
        player { Data: {1} }
        system Run {
            if let a = player[Data] {
                for (Link, as target) {
                    if let b = target[Data] { b.x = 3; }
                    a.x = 4;
                }
            }
        }
    ",
    );
    let [check] = hir.analysis.alias_checks.as_slice() else {
        panic!("{:?}", hir.analysis.alias_checks)
    };
    assert!(check.when_present);
    let Site::Flow(site) = check.second.start else {
        panic!("expected the binding site")
    };
    assert!(matches!(hir.flows[site.index()].kind, Flow::Present { .. }));
}

#[test]
fn arithmetic_check_uses_reaching_values_and_keeps_calls_observable() {
    let hir = valid(
        "
        mut score: u32 = 0;
        fn damage() -> u32 { score = 20; return 1; }
        system Run {
            mut local: u32 = 10;
            local += 2;
            score -= min(score, damage());
            score -= min(score, local);
        }
    ",
    );
    let assignments: Vec<_> = hir
        .analysis
        .proven_arithmetic
        .iter()
        .map(|id| &hir.flows[id.index()].kind)
        .collect();
    assert!(matches!(
        assignments.as_slice(),
        [
            Flow::Assign {
                op: Assign::Add,
                ..
            },
            Flow::Assign {
                op: Assign::Subtract,
                ..
            }
        ]
    ));
    assert!(
        hir.effects(hir.analysis.bodies[2].effects.clone())
            .any(|effect| matches!(
                effect.kind,
                EffectKind::Check(RuntimeCheck::CheckedArithmetic)
            ))
    );
}

#[test]
fn call_effects_preserve_consumer_requirements_and_witnesses() {
    valid("fn sample() -> duration { return time.delta; } system Run { sample(); }");
    let time = "fn sample() -> duration { return time.elapsed; } fn sample_again() -> duration { return sample(); }";
    let error = rejects(
        &format!("{time} system Run {{ sample_again(); }}"),
        "E321",
        "time.elapsed",
    );
    assert_eq!(error.notes.len(), 3);
    let timed = valid(&format!(
        "{time} phase Timed every 4ms after Update system Run in Timed {{ sample_again(); }}"
    ));
    assert!(timed.analysis.bodies[3].requires_time);

    let query = "struct Data(x: i32) query Q(d: changed Data) fn scan() -> i32 { for d in Q { d.x; } return 1; }";
    let hir = valid(&format!("{query} system Run {{ scan(); }}"));
    assert_eq!(
        hir.analysis.changed_consumers,
        [(hir.analysis.members[0], hir.declarations[1].query.unwrap())]
    );
    rejects(&format!("{query} derive Read = scan();"), "E325", "for d");
    rejects(
        "mut source = 0; derive Copy = source; fn set() { source = 1; } system Run when changed Copy { set(); }",
        "E327",
        "source = 1",
    );
    let unused = valid("event Message(value: i32) system Send { emit Message(1 / 0); }");
    assert!(unused.analysis.bodies[1].publication_empty);
    assert!(
        unused
            .effects(unused.analysis.bodies[1].effects.clone())
            .any(|effect| matches!(
                effect.kind,
                EffectKind::Check(RuntimeCheck::CheckedArithmetic)
            ))
    );
}

#[test]
fn schedule_contracts_groups_and_respects_transitive_orders() {
    let hir = valid(
        "
        mut count = 0;
        system C { count = 2; }
        system B every 16ms before C {}
        system A every 10ms before B { count = 1; }
    ",
    );
    assert_eq!(hir.analysis.slots.len(), 2);
    assert_eq!(hir.analysis.slots[0].kind, SlotKind::CadenceGroup);
    assert_eq!(hir.analysis.slots[0].members, 0..2);
    assert_eq!(
        hir.analysis.members,
        [3, 2, 1].map(recs::syntax::ast::DeclId::from_index)
    );
    rejects(
        "system A every 1ms before B {} system B before C {} system C every 2ms {}",
        "E324",
        "before B",
    );
    rejects("system A in Startup every 1ms {}", "E322", "1ms");
    rejects(
        "phase Physics every 16ms after Update system Step in Physics every 1ms {}",
        "E322",
        "1ms",
    );
    let zero_period = rejects("system A every 0ms {}", "E322", "0ms");
    assert_eq!(zero_period.message, "a cadence needs a positive period");
}

#[test]
fn transition_waves_coalesce_noops_and_check_initial_hooks() {
    valid(
        "state Mode { A, B, C } system Run when Mode.A { transition Mode.A; transition Mode.B; transition Mode.B; }",
    );
    let error = rejects(
        "state Mode { A, B, C } system Run when Mode.A { transition Mode.B; transition Mode.C; }",
        "E329",
        "transition Mode.C",
    );
    assert_eq!(error.notes.len(), 1);
    rejects(
        "
        state A { Initial } state B { Initial } state Mode { Initial, Left, Right }
        on enter A.Initial as First { transition Mode.Left; }
        on enter B.Initial as Second after First { transition Mode.Right; }",
        "E329",
        "transition Mode.Right",
    );
    let hir = valid("state Mode { A, B, C } system Run { transition Mode.B; transition Mode.C; }");
    assert!(hir.analysis.bodies[1].transition_limit);
}

#[test]
fn cycle_checks_distinguish_membership_from_conditional_reads() {
    rejects(
        "derive A for (b: B) { result = b.seed; seed = 0; }
         derive B for (a: A) { result = a.seed; seed = 0; }",
        "E326",
        "derive B",
    );
    let hir = valid(
        "
        mut enabled = false;
        fn choose() -> i32 { if enabled { return Result; } return 0; }
        derive Result = choose();
    ",
    );
    assert!(
        matches!(hir.analysis.dynamic_cycles.as_slice(), [Calculation::Global(id)] if id.index() == 2)
    );
    valid(
        "
        const off = false;
        fn clock() -> duration { return time.delta; }
        system Run { if off { clock(); } }
    ",
    );
}

#[test]
fn adjacent_slots_constrain_unrelated_phases() {
    let hir = valid(
        "
        phase Later after Update
        phase Next after Update
        system Place after Update before Next {}
    ",
    );
    let phases: Vec<_> = hir
        .analysis
        .phases
        .iter()
        .map(|schedule| schedule.phase)
        .collect();
    assert!(
        matches!(&phases[2..4], [Phase::Custom(next), Phase::Custom(later)] if next.index() == 1 && later.index() == 0)
    );
    assert!(
        matches!(hir.analysis.adjacent.as_slice(), [(Phase::Update, slots)] if slots == &(0..1))
    );
}

#[test]
fn per_entity_system_binds_loans_before_its_guard_and_body() {
    let error = rejects(
        "struct Data(x: i32)
         system Run for (e: entity, d: Data) {
             if let other = e[Data] { other.x = 2; }
             d.x = 3;
         }",
        "E320",
        "if let other",
    );
    assert_eq!(error.notes.len(), 1);
}

#[test]
fn arithmetic_guard_proof_stops_after_a_write() {
    let hir = valid(
        "
        mut score: u32 = 0;
        mut damage: u32 = 0;
        system Run {
            if score >= damage { score -= damage; }
            if score >= damage { damage = 2; score -= damage; }
        }
    ",
    );
    assert_eq!(hir.analysis.proven_arithmetic.len(), 1);
}

#[test]
fn transition_conflicts_follow_known_cascades_from_initial_hooks() {
    rejects(
        "
        state Game { Initial, Loading, Ready }
        state Other { Initial, Left, Right }
        on enter Game.Initial { transition Game.Loading; }
        on enter Game.Loading { transition Game.Ready; }
        on enter Game.Ready as First { transition Other.Left; }
        on enter Game.Ready as Second after First { transition Other.Right; }
    ",
        "E329",
        "transition Other.Right",
    );
}

#[test]
fn shared_accesses_do_not_add_order_edges() {
    let hir = valid(
        "
        mut count = 0;
        derive sample = count;
        system First every 1ms { count = 1; }
        system Second every 1ms { count = 2; }
        system Reader { sample; }
        state Mode { Ready }
        on enter Mode.Ready { count = 3; }
        on enter Mode.Ready { count = 4; }
        ",
    );
    assert!(hir.analysis.orders.is_empty());
}

#[test]
fn structural_effects_allow_unspecified_order_and_validate_initial_relations() {
    valid(
        "
        relation Edge(value: i32 = 1) exclusive
        a {}
        b {}
        c {}
        mut selected = a;
        fn write(source: entity) { source.add((Edge, b)); }
        fn read(source: entity) -> i32 {
            if let edge = source[(Edge, c)] { return edge.value; }
            return 0;
        }
        system Writer { write(selected); }
        system Observer { read(selected); }
        ",
    );
    let cycle = "relation Path() acyclic a { (Path, b) } b { (Path, a) }";
    let diagnostic = rejects(cycle, "E316", "(Path, a)");
    assert!(
        diagnostic
            .notes
            .iter()
            .any(|note| note.span.start as usize == cycle.find("(Path, b)").unwrap())
    );

    valid(
        "
        relation Link() acyclic
        a {}
        b {}
        system First { a.add((Link, b)); }
        system Second { b.add((Link, a)); }
    ",
    );
}

#[test]
fn inherited_initial_relations_are_validated_in_the_completed_world() {
    let program = "relation Parent() exclusive
        prefab Seed { (Parent, first) }
        child : Seed { (Parent, second) }
        first {} second {}";
    let diagnostic = rejects(program, "E316", "(Parent, second)");
    assert!(
        diagnostic
            .notes
            .iter()
            .any(|note| &program[note.span.range()] == "(Parent, first)")
    );

    let program = "relation Path() acyclic
        prefab Seed { (Path, second) }
        first : Seed {} second { (Path, first) }";
    let diagnostic = rejects(program, "E316", "(Path, first)");
    assert!(
        diagnostic
            .notes
            .iter()
            .any(|note| &program[note.span.range()] == "(Path, second)")
    );
}
