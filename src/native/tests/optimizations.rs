use super::*;
use crate::native::oracle::host::Time;

#[test]
fn fused_kernels_keep_both_query_domains_and_split_only_field_accesses() {
    let mut text = r#"
struct Position(x: f64, unused: string = "cold position field", padding: f64 = 0.0)
struct Velocity(x: f64, y: f64, z: f64)
prefab Both { Position: {10.0} Velocity: {1.0, 0.0, 0.0} }
positionOnly { Position: {5.0} }
velocityOnly { Velocity: {8.0, 0.0, 0.0} }

system Accelerate { for v: Velocity { v.x += 1.0; } }
system Integrate after Accelerate { for p: Position, v: Velocity { p.x += v.x; } }
system Coast after Integrate { for p: Position, !Velocity { p.x += 0.5; } }
system Finish in Shutdown {
    mut total = 0.0;
    for p: Position { total += p.x; }
    mut speed = 0.0;
    for v: Velocity { speed += v.x; }
    println("{total} {speed}");
}
"#
    .to_owned();
    for row in 0..64 {
        writeln!(text, "row{row}: Both {{}}").unwrap();
    }

    // Both paths must agree with the reference. The second program requires
    // the complete Position value and has an observable publication boundary.
    for (text, optimized, expected) in [
        (text.clone(), true, "966 202\n"),
        (
            text.replace(
                "system Integrate after Accelerate",
                "system Fence after Accelerate { print(\"|\"); }\nsystem Integrate after Fence",
            )
            .replace(
                "mut total = 0.0;",
                "if let p = positionOnly[Position] { let whole = copy(p); println(whole.unused); }\n    mut total = 0.0;",
            ),
            false,
            "||cold position field\n966 202\n",
        ),
    ] {
        let source = source(&text);
        let hir = crate::lower(&source).unwrap();
        let module = ecs::Module::from_hir(&hir);
        let mut machine = oracle::Machine::new(&module);
        machine.run(&module, Time::Finite(2), 1, 8, |_, _| {}).unwrap();
        assert_eq!(machine.stdout, expected);
        for output in run_llvm(&text, &["--ticks", "2"]) {
            assert_eq!(success(output), machine.stdout.as_bytes());
        }
        let code = unoptimized(&source);
        assert_eq!(code.contains("recs_fused_"), optimized);
        assert_eq!(code.contains("cold position field"), !optimized);
        assert!(code.contains("_field_"));

    }
}

#[test]
fn count_uses_published_membership_and_reports_the_original_overflow() {
    let text = r#"
tag Live()
tag Hidden()
prefab Row { Live }
seed: Row {}
excluded: Row { Hidden }
mut ticks = 0;
mut initial = -1i8;
fn count() -> i8 {
    mut result = initial;
    for e: entity, Live, !Hidden { result += 1; }
    return result;
}
derive Total = count();
query Visible(e: entity, Live, !Hidden)
system Show {
    if ticks == 0 { println(Visible.nth(0) == seed); }
    println("{Total} {Visible.count}");
}
system Change after Show {
    if ticks == 0 { spawn Row {}; excluded.remove(Hidden); }
    if ticks == 1 { despawn seed; }
    if ticks == 2 { initial = 126i8; }
    ticks += 1;
}
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    let fault = machine
        .run(&module, Time::Finite(4), 1, 8, |_, _| {})
        .unwrap_err();
    assert_eq!(machine.stdout, "true\n0 1\n2 3\n1 2\n");

    let low = lower::lower(&module).unwrap();
    assert_eq!(
        low.world_use
            .scans
            .iter()
            .filter(|s| s.cardinality.is_some())
            .count(),
        1
    );
    for output in run_llvm(source.text(), &["--ticks", "4"]) {
        assert_eq!(output.stdout, machine.stdout.as_bytes());
        assert_fault(&source, &fault, output);
    }
}

#[test]
fn conditional_values_evaluate_one_branch_in_native_and_constant_code() {
    let (source, hir) = lowered(
        r#"
const values = [for i in 1..4 { i * 2 }];
const picked = if false { 1u32 / 0 } else { values[2] };
tag Row()
first { Row }
second { Row }
query Rows(id: entity, Row)
mut calls = 0;
mut sample = -1.5;
fn next() -> i32 { calls += 1; return -calls; }
system Show {
    let choice = if calls == 0 { abs(next()) } else { 12 };
    let text = if choice == 1 { "chosen {picked}" } else { "wrong {calls}" };
    println("{text} {calls} {floor(sample)} {fract(sample as f32)} {hash(0)} {rand01(0)}");
    for i, id in Rows {
        if i == 0 { continue; }
        println("{i} {id == second}");
    }
}
"#,
    );
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(1), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "chosen 6 1 -2 0.5 0 0\n1 true\n");

    for output in run_llvm(source.text(), &["--ticks", "1"]) {
        assert_eq!(success(output), machine.stdout.as_bytes());
    }
}

#[test]
fn unreachable_derivations_and_event_cycles_emit_no_storage() {
    let source = source(
        r#"
tag Unused()
row { Unused }
event Unreachable(value: i32)
event Ignore(value: i32)
event Reachable()
mut divisor = 0;
derive Broken = 1 / divisor;
derive UnusedView for (e: entity, Unused) { broken = Broken; }
on Unreachable(message) {
    emit Unreachable(Broken + message.value);
    despawn row;
    println("UNREACHABLE BODY");
}

on Reachable(_) as Handler { println("received"); }
fn effect() -> i32 { println("argument"); return 0; }
mut text = "first";
derive Caption = "{text}{""}";
system Send in Startup {
    let saved = Caption;
    text = "second";
    println("{saved} {Caption}");
    emit Ignore(effect());
    emit Reachable();
}
"#,
    );
    let code = unoptimized(&source);
    for dead in [
        "UNREACHABLE BODY",
        "recs_projection_rows",
        "recs_command_count",
        "recs_find_",
        "call void @recs_join(",
        "integer division by zero",
    ] {
        assert!(!code.contains(dead), "{dead}");
    }
    for output in run_llvm(source.text(), &["--ticks", "1"]) {
        assert_eq!(success(output), b"first second\nargument\nreceived\n");
    }
}

#[test]
fn structural_noops_keep_deferred_liveness_checks_when_needed() {
    let text = r#"
tag PresentTag()
tag Absent()
row { PresentTag }
system Start in Startup {
    row.add(PresentTag);
    row.remove(Absent);
    println("live");
}
"#;
    for (text, live) in [
        (text.to_owned(), true),
        (
            format!("{text}\nsystem Retire in Startup before Start {{ despawn row; }}"),
            false,
        ),
    ] {
        let source = source(&text);
        let hir = crate::lower(&source).unwrap();
        let module = ecs::Module::from_hir(&hir);
        let mut machine = oracle::Machine::new(&module);
        let result = machine.startup(&module);
        assert_eq!(result.is_ok(), live);
        let code = unoptimized(&source);
        assert_eq!(code.contains("recs_command_count"), !live);
        for output in run_llvm(source.text(), &["--ticks", "0"]) {
            assert_eq!(output.stdout, b"live\n");
            if let Err(fault) = &result {
                assert_fault(&source, fault, output);
            } else {
                success(output);
            }
        }
    }
}

#[test]
fn state_dispatch_keeps_the_transition_boundary_between_slots() {
    let source = source(
        r#"
state Mode { First, Second, Third }
system A when Mode.First { print("A"); }
system B when Mode.Second after A { print("B"); }
system C when Mode.Third after B { print("C"); }
system Advance when Mode.First after C { transition Mode.Second; }
system Continue when Mode.Second after Advance { print("next"); transition Mode.Third; }
system Finish when Mode.Third after Continue { println("done"); }
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(2), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "Anextdone\nCdone\n");
    let code = unoptimized(&source);
    assert!(
        code.lines()
            .filter(|l| l.starts_with("@recs_active_"))
            .count()
            == 3
            && !lower::lower(&module)
                .unwrap()
                .execution
                .state_dispatch
                .groups
                .is_empty()
    );
    for output in run_llvm(source.text(), &["--ticks", "2"]) {
        assert_eq!(success(output), machine.stdout.as_bytes());
    }
}

#[test]
fn projection_publication_visits_only_proved_writer_rows_after_initialization() {
    let mut text = r#"
struct Price(value: i32 = 1)
prefab Shop { Price }
first: Shop {}
last: Shop {}
derive View for (p: Price) { value = p.value; }
query Updated(v: changed View)
mut tick = 0;
system UpdatePrice {
    if tick == 1 {
        if let p = last[Price] { p.value = 6; p.value = 4; }
        if let p = first[Price] { p.value = 5; }
    }
    if tick == 2 {
        if let p = last[Price] { p.value = 1; p.value = 4; }
    }
    tick += 1;
}
system Read after UpdatePrice {
    mut seen = 0;
    mut value = 0;
    for v in Updated { seen += 1; value += v.value; }
    println("{seen}/{value}");
}
"#
    .to_owned();
    for row in 0..64 {
        writeln!(text, "row{row}: Shop {{}}").unwrap();
    }
    let source = source(&text);
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(3), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "66/66\n2/9\n0/0\n");
    let code = unoptimized(&source);
    let writers = lower::lower(&module).unwrap();
    assert!(
        writers
            .host
            .static_projection_changes
            .values()
            .any(|rows| rows.as_slice() == [0, 1])
    );
    assert!(code.contains("@recs_projection_writers_"));
    for output in run_llvm(source.text(), &["--ticks", "3"]) {
        assert_eq!(success(output), machine.stdout.as_bytes());
    }
}

#[test]
fn grouped_probes_capture_once_and_recheck_after_publication() {
    let source = source(
        r#"
struct Count(n: i32)
struct Delta(n: i32)
struct Limit(n: i32)
subject { Count: {2} Delta: {3} }
mut calls = 0;
fn pick() -> entity { calls += 1; return subject; }
system Step {
    if let &mut a, &b, limit = pick()[Count, Delta, Limit] {
        a.n += b.n;
        println("{calls} {a.n} {limit.n}");
        subject.remove(Limit);
    } else {
        println("missing {calls}");
        subject.add(Limit, {8});
    }
}
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(3), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "missing 1\n2 5 8\nmissing 3\n");
    let code = unoptimized(&source);
    let body = code
        .split("define internal void @f6(")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    assert_eq!(body.matches("call ptr @recs_live_slot(").count(), 1);
    for output in run_llvm(source.text(), &["--ticks", "3"]) {
        assert_eq!(success(output), machine.stdout.as_bytes());
    }
}

#[test]
fn immutable_search_preserves_first_match_and_split_point_writes() {
    let source = source(
        r#"
struct Cell(x: i32, z: i32)
struct Weight(n: i32, pad: string = "unused payload")
none {}
grid { for i in 0..40 { _ { Cell: {(i as i32) % 20 - 1, 3} Weight: {i as i32} } } }
fn find(x: i32, z: i32) -> entity {
    for id: entity, p: Cell { if p.x == x && p.z == z { return id; } }
    return none;
}
system Count {
    if let p = find(5,3)[Weight] { println(p.n); p.n += 1; }
    if let p = find(-2,3)[Weight] { println("unexpected"); }
    mut sum = 0;
    for w: Weight { sum += w.n; }
    println(sum);
}
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(1), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "6\n781\n");
    let code = unoptimized(&source);
    assert!(code.contains("_slots"));
    assert!(!code.contains("unused payload"));
    let output =
        super::super::codegen::run_source(source.text(), Optimization::O3, &["--ticks", "1"], None);
    assert_eq!(success(output), machine.stdout.as_bytes());
}

#[test]
fn retained_mesh_runs_follow_a_changing_prefix_and_moving_parents() {
    if !sdl_available() {
        return;
    }
    let input = source(
        r#"
use engine;
screen : Window { camera : Camera3d {} }
tag Moving()
root : Spatial {
    cart : Spatial { Moving Cube { position: {2,0,0} } }
    for i in 0..80 { Cube { position: {i as f32,0,0} } }
}
mut step = 0;
system Motion {
    step += 1;
    for &mut p: Transform3d, Moving {
        p.position.x += 1;
        if step == 3 { p.scale.x = 0; }
    }
}
"#,
    );
    let code = unoptimized(&input);
    assert!(code.contains("%eng_set { i32 80, i32 0,"));
    let output = engine_probe(input.text(), false, Optimization::O1, 4, |code| {
        code.replace(
        "/* probe */",
        r#"
        const eng_set *set = &eng_scene.sets[0];
        float last;
        memcpy(&last,set->columns[0]+(set->count-1)*sizeof(float),sizeof last);
        size_t visible=eng_instance_bounds[0].radius > 0;
        printf("%zu %.0f %.0f\n", set->count+visible, visible ? eng_instance_bounds[0].x : set->root.position.x, last);
"#,
    )
    });
    assert_eq!(success(output), b"81 3 79\n81 4 79\n80 0 79\n80 0 79\n");
}
