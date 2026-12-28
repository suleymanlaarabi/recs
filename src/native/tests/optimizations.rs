use super::*;
use crate::native::oracle::host::Time;

#[test]
fn consecutive_systems_keep_both_query_domains() {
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

    // The second program has an observable publication boundary.
    for (text, expected) in [
        (text.clone(), "966 202\n"),
        (
            text.replace(
                "system Integrate after Accelerate",
                "system Fence after Accelerate { print(\"|\"); }\nsystem Integrate after Fence",
            )
            .replace(
                "mut total = 0.0;",
                "if let p = positionOnly[Position] { let whole = copy(p); println(whole.unused); }\n    mut total = 0.0;",
            ),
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

    for output in run_llvm(source.text(), &["--ticks", "4"]) {
        assert_eq!(output.stdout, machine.stdout.as_bytes());
        assert_fault(&source, &fault, output);
    }
}

#[test]
fn constant_functions_compute_what_native_code_computes() {
    let source = r#"
struct P(x: f32, y: f32, n: i32)
struct Q(p: P, k: u32)
enum Kind { Low, Mid, High }
const T: [i32; 5] = [3, 1, 4, 1, 5];
const BASE: i32 = sum(5);
const fn sum(n: u32) -> i32 { mut s: i32 = 0; mut i: u32 = 0; while i < n { s += T[i]; i += 1; } return s; }
const fn fib(n: u32) -> u32 { if n < 2 { return n; } return fib(n - 1) + fib(n - 2); }
const fn edit(a: f32) -> Q {
    mut q = Q {p: P {x: a, y: 2, n: 7}, k: 1};
    let old = q;
    q.p.x += 3;
    q.p.n *= q.p.n;
    q.p.y = q.p.x - q.p.y * old.p.x;
    q.k <<= 4u32;
    return q;
}
const fn swap(a: bool, b: bool) -> bool {
    mut x = a;
    x = b && (x || !x);
    x = (x && a) || (x && b);
    return x != a;
}
const fn choose(i: i32) -> i32 {
    mut x = i;
    x = if x > 2 { x - 1 } else if x == 0 { BASE } else { x * -3 };
    return x - (if x < 0 { x / 2 } else { x % 4 }) * 3;
}
const fn kind(i: u32) -> Kind { return (i % 3) as Kind; }
const fn nested(n: u32) -> u32 {
    mut t: u32 = 0;
    mut i: u32 = 0;
    while i < n {
        i += 1;
        if i == 3 { continue; }
        if i == 8 { break; }
        mut j: u32 = 0;
        while j < i { t += i * j; j += 1; }
    }
    return t;
}
const fn wave(i: u32) -> f32 { return floor(sqrt(i as f32) * 100) + clamp(i as f32, 2, 5) + min(i as f32, 3); }
const A = fib(12);
const B = edit(1.25);
const C = [for i in 0..6 { choose(i as i32) }];
const D = nested(10);
const E = [swap(true, false), swap(false, true), swap(true, true)];
const F = [kind(5), kind(3)];
const G = wave(17);
mut one: u32 = 1;
system Show {
    println("{A} {B.p.x} {B.p.y} {B.p.n} {B.k} {D} {G}");
    let q = edit(one as f32 * 1.25);
    println("{fib(one * 12)} {q.p.x} {q.p.y} {q.p.n} {q.k} {nested(one * 10)} {wave(one * 17)}");
    mut i: u32 = 0;
    while i < 6 { println("{C[i] == choose((i * one) as i32)}"); i += 1; }
    println("{E[0] == swap(one == 1, one == 2)} {E[1] == swap(one == 2, one == 1)} {E[2] == swap(one == 1, one == 1)}");
    println("{F[0]} {F[1]} {kind(one * 5)} {kind(one * 3)}");
}
"#;
    for output in run_llvm(source, &["--ticks", "1"]) {
        let text = String::from_utf8(output.stdout).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 10, "{text}");
        assert!(lines[0].starts_with("144 4.25 1.75 49 16 "), "{text}");
        assert_eq!(lines[0], lines[1]);
        assert!(lines[2..8].iter().all(|line| *line == "true"), "{text}");
        assert_eq!(lines[8..], ["true true true", "High Low High Low"]);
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
fn projection_publication_reports_only_changed_rows() {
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
    for output in run_llvm(source.text(), &["--ticks", "3"]) {
        assert_eq!(success(output), machine.stdout.as_bytes());
    }
}

#[test]
fn immutable_search_preserves_first_match_and_point_writes() {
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

#[test]
fn dense_bindings_follow_swapped_rows_and_preserve_borrowed_flags() {
    let text = r#"
struct Data(value: u32)
tag Extra()
prefab Row(n: u32) { Data: {n} }
first : Row(n: 0) {}
for i in 1..10 { Row(n: i) {} }
last : Row(n: 10) { Extra }
query Rows(id: entity, d: Data) {
    local flag: bool = true;
    local score: u32 = 0;
    local borrowed: bool = false;
}
fn flip(v: &mut bool) { v = !v; }
mut tick: u32 = 0;
system Check {
    mut valid = true;
    for ordinal, e, d, row: index, flag: flag, n: score in Rows {
        if Rows.nth(row) != e || row != Rows.index(e) { valid = false; }
        if tick == 0 {
            if !flag { valid = false; }
            flag = d.value % 2 == 1;
            n = d.value;
            flip(&mut Rows.borrowed[row]);
        } else if d.value == 11 {
            if !flag || n != 0 || Rows.borrowed[row] { valid = false; }
        } else if flag != (d.value % 2 == 1) || n != d.value || !Rows.borrowed[row] { valid = false; }
    }
    println("{valid} {Rows.count} {Rows.index(first)} {Rows.index(last)}");
    if tick == 0 { despawn first; spawn Row(n: 11) {}; }
    tick += 1;
}
"#;
    let input = source(text);
    let hir = crate::lower(&input).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let low = lower::lower(&module).unwrap();
    assert_eq!(low.buffers.packed.len(), 1);
    assert_eq!(low.buffers.members.len(), 2);
    for output in run_llvm(text, &["--ticks", "2"]) {
        assert_eq!(success(output), b"true 11 0 10\ntrue 11 4294967295 0\n");
    }
}

#[test]
fn parallel_loops_never_share_a_packed_byte() {
    let text = r#"
struct Data(value: u32)
first { Data: {5} }
query Rows(id: entity, d: Data) { local written: bool = false; local serial: bool = false; }
system Check {
    parallel for i in 0..Rows.count { Rows.written[i] = true; }
    Rows.serial[0] = true;
    println("{Rows.written[0]} {Rows.serial[0]}");
}
"#;
    let input = source(text);
    let hir = crate::lower(&input).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let low = lower::lower(&module).unwrap();
    assert_eq!(low.buffers.packed.len(), 1);
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"true true\n");
    }
}

#[test]
fn parallel_loops_ignore_buffers_of_dead_branches() {
    let text = r#"
const TRACK = false;
mut unused: Buffer<u32> = [];
mut kept: Buffer<u32> = [];
system Check {
    kept.push(1u32);
    kept.push(2u32);
    parallel for i in 0..kept.count {
        if TRACK { unused[i] = 1; }
        kept[i] += 1;
    }
    println("{kept[1]}");
}
"#;
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"3\n");
    }
}

#[test]
fn dense_bounds_cover_the_guarded_row_only() {
    let text = r#"
struct Data(x: u32)
first { Data: {5} }
other {}
last { Data: {7} }
query Rows(id: entity, d: Data) {
    local flag: bool = false;
    local score: u32 = 1;
}
system Test in Startup {
    mut i: u32 = 0;
    while i < Rows.count {
        Rows.flag[i] = true;
        Rows.score[i] += 1;
        i += 1;
    }
    println("{Rows.index(other)} {Rows.index(last)}");
}
"#;
    let code = unoptimized(&source(text));
    assert!(!code.contains("buffer index out of bounds"));
    assert!(!code.contains("call i32 @recs_dense_index"));
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"4294967295 1\n");
    }
    let invalid = text.replace("i += 1;", "i = Rows.count; Rows.flag[i] = false;");
    for output in run_llvm(&invalid, &["--ticks", "1"]) {
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("N111"));
    }
}

#[test]
fn dense_lookup_rejects_recycled_entity_generations() {
    let text = r#"
struct Data(x: u32)
first { Data: {5} }
query Rows(id: entity, d: Data) { local score: u32 = 1; }
mut tick: u32 = 0;
system Test {
    if tick == 0 { despawn first; }
    if tick == 1 { spawn { Data: {8} }; }
    if tick == 2 {
        let row = Rows.index(first);
        println("{row} {Rows.count}");
    }
    tick += 1;
}
"#;
    for output in run_llvm(text, &["--ticks", "3"]) {
        assert_eq!(success(output), b"4294967295 1\n");
    }
}

#[test]
fn dense_lookup_proof_is_scoped_to_the_non_missing_branch() {
    let text = r#"
struct Data(x: u32)
first { Data: {5} }
other {}
query Rows(id: entity, d: Data) { local score: u32 = 1; }
fn score(id: entity) -> u32 {
    let row = Rows.index(id);
    if row == 4294967295u32 || Rows.score[row] == 0 { return 0; }
    Rows.score[row] += 1;
    return Rows.score[row];
}
system Test in Startup {
    println("{score(first)} {score(other)}");
}
"#;
    let code = unoptimized(&source(text));
    assert!(!code.contains("buffer index out of bounds"));
    for output in run_llvm(text, &["--ticks", "0"]) {
        assert_eq!(success(output), b"2 0\n");
    }
    let invalid = text.replace("return 0;", "return Rows.score[row];");
    for output in run_llvm(&invalid, &["--ticks", "0"]) {
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("N111"));
    }
}

#[test]
fn parallel_range_proves_only_the_matching_buffer() {
    let text = r#"
mut xs: Buffer<u32> = [];
mut ys: Buffer<u32> = [];
system Test in Startup {
    xs.push(1);
    parallel for i in 0..xs.count { xs[i] += 1; }
}
"#;
    assert!(!unoptimized(&source(text)).contains("buffer index out of bounds"));
    let invalid = text.replace("xs[i] += 1", "ys[i] += 1");
    for output in run_llvm(&invalid, &["--ticks", "0"]) {
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("N111"));
    }
}

#[test]
fn partition_preserves_both_row_and_interval_bounds() {
    let text = r#"
mut xs: Buffer<u32> = [];
mut rows: Buffer<[u32; 1]> = [];
mut ends: Buffer<u32> = [];
mut dst: Buffer<u32> = [];
system Test in Startup {
    xs.push(3);
    rows.push([0u32]);
    ends.push(1);
    dst.push(0);
    parallel for i in 0..xs.count partition(rows,ends,dst) {
        dst[rows[i][0]] = xs[i];
    }
}
"#;
    let input = source(text);
    let hir = crate::lower(&input).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let low = lower::lower(&module).unwrap();
    assert_eq!(low.buffers.in_range.len(), 2);
    assert_eq!(low.buffers.partition_entries.len(), 1);
}

#[test]
fn reserve_covers_one_push_per_source_row() {
    let text = r#"
mut a: Buffer<u32> = [];
mut b: Buffer<u32> = [];
system Init in Startup {
    a.push(7);
    b.clear();
    b.reserve(a.count);
    mut i: u32 = 0;
    while i < a.count {
        b.push(a[i]);
        i += 1;
    }
    println(b.count);
}
"#;
    for (body, expected) in [
        ("b.push(a[i]);", 1),
        ("b.push(a[i]); b.push(i);", 0),
        ("a.push(i); b.push(i);", 0),
        ("b.push(i); i = 0;", 0),
    ] {
        let program = text.replace("b.push(a[i]);", body);
        let input = source(&program);
        let hir = crate::lower(&input).unwrap();
        let module = ecs::Module::from_hir(&hir);
        let low = lower::lower(&module).unwrap();
        assert_eq!(low.buffers.reserved.len(), expected, "{body}");
    }
}

#[test]
fn baked_spawns_preserve_payload_order_and_parent_lifetime() {
    let text = r#"
use engine;
struct Item(value: u32)
anchor: Spatial {}
mut parent = anchor;
mut frame = 0u32;

prefab Part(value: u32) : Spatial { Item: {value} }
prefab Batch : Spatial {
    for i in 0..300 {
        Part(value: i as u32) {}
    }
}

system Build in Startup { parent = spawn Batch {}; }

system Inspect before Reset {
    mut index = 0u32;
    mut ordered = true;
    for part: Item {
        ordered = ordered && part.value == index;
        index += 1u32;
    }
    println("{index} {ordered}");
}

system Reset {
    if frame == 0u32 {
        for child: entity, (ChildOf, as target) {
            if target == parent { despawn child; }
        }
        despawn parent;
        parent = spawn Batch {};
    }
    frame += 1u32;
}
"#;
    assert!(unoptimized(&source(text)).contains("@recs_spawn_"));
    for output in run_llvm(text, &["--ticks", "2"]) {
        assert_eq!(success(output), b"300 true\n300 true\n");
    }
}

#[test]
fn baked_spawns_keep_triangular_ranges_compact() {
    let text = r#"
use engine;
const LAYERS: u32 = 190;
struct Tile(r: u32, c: u32, p: Vec3, shade: u32)
const SHADES: [u32; 3] = [7, 11, 23];
prefab TileNode(r: u32, c: u32, pos: Vec3, paint: u32) : Spatial {
    Tile: {r, c, pos, paint}
}
prefab Stack : Spatial {
    for row in 0..LAYERS {
        for col in 0..(LAYERS - row as u32) {
            TileNode(r: row as u32, c: col as u32, pos: {col as f32 * 0.5, row as f32, -1}, paint: SHADES[(row + col) % 3]) {}
        }
    }
}
system Init in Startup { spawn Stack {}; }
system Check {
    mut row = 0u32;
    mut col = 0u32;
    mut valid = true;
    for t: Tile {
        valid = valid && t.r == row && t.c == col && t.p.x == col as f32 * 0.5 && t.p.y == row as f32 && t.p.z == -1 && t.shade == SHADES[(row + col) % 3u32];
        col += 1u32;
        if col == LAYERS - row { col = 0u32; row += 1u32; }
    }
    println("{row} {col} {valid}");
}
"#;
    let input = source(text);
    let hir = crate::lower_compact(&input).unwrap();
    let recipes = hir.spawn_batches.values().next().unwrap();
    assert_eq!(recipes.len(), 2);
    assert_eq!(recipes[1].count, 18145);
    assert_eq!(recipes[1].columns.len(), 5);
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"190 0 true\n");
    }
}

#[test]
fn baked_spawns_preserve_shared_outer_loops_and_empty_rows() {
    let text = r#"
use engine;
struct Item(value: u32)
prefab Part(value: u32) : Spatial { Item: {value} }
prefab Batch : Spatial {
    for a in 1..4 {
        for b in 0..5 {
            for c in 0..(b as u32) {
                Part(value: (100 * a + 10 * b + c) as u32) {}
            }
        }
    }
    for i in 0..16 { Part(value: i as u32) {} }
}
system Build in Startup { spawn Batch {}; }
system Check {
    mut n = 0u32;
    for item: Item {
        if n == 0u32 || n == 10u32 || n == 29u32 || n == 30u32 || n == 45u32 {
            println("{item.value}");
        }
        n += 1u32;
    }
    println("{n}");
}
"#;
    let hir = crate::lower_compact(&source(text)).unwrap();
    let recipes = hir.spawn_batches.values().next().unwrap();
    assert_eq!(
        recipes.iter().map(|r| r.count).collect::<Vec<_>>(),
        [1, 30, 16]
    );
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"110\n210\n343\n0\n15\n46\n");
    }
}

#[test]
fn baked_spawns_retry_when_later_literals_do_not_fit() {
    let text = r#"
use engine;
struct Item(value: u8)
prefab Batch : Spatial {
    for i in 230..260 { Spatial { Item: {i} } }
}
system Build in Startup { spawn Batch {}; }
"#;
    let input = source(text);
    let diagnostics = crate::lower_compact(&input).err().unwrap();
    assert!(diagnostics.iter().any(|d| d.code == "E307"));
}

#[test]
fn baked_spawns_leave_runtime_inputs_dynamic() {
    let text = r#"
use engine;
mut base = 1u32;
struct Item(value: u32)
prefab Batch : Spatial {
    for i in 0..16 { Spatial { Item: {base + i as u32} } }
}
system Build in Startup { base = 10u32; spawn Batch {}; }
system Check {
    mut sum = 0u32;
    for item: Item { sum += item.value; }
    println("{sum}");
}
"#;
    let hir = crate::lower_compact(&source(text)).unwrap();
    assert!(hir.spawn_batches.is_empty());
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"280\n");
    }
}

#[test]
fn row_kernels_follow_filters_and_transitive_reads() {
    let text = r#"
struct Pos(x: f32, y: f32)
tag Blue()
prefab Row { Pos: {0, 0} }
for i in 0..256 { Row {} Row { Blue } }
mut dx: f32 = 1;
fn delta() -> f32 { return dx; }
system Plain { for p: Pos, !Blue { p.x += delta(); } }
system Colored { for p: Pos, Blue { p.x += delta(); } }
fn raise(value: &mut f32) { value += delta(); }
system Vertical { for p: Pos { raise(&mut p.y); } }
system Set { dx = 2; }
system Join after Set { for p: Pos { p.x += p.y; } }
system Show in Shutdown {
    mut sum: f32 = 0;
    for p: Pos { sum += p.x; }
    println(sum);
}
"#;
    for output in run_llvm(text, &["--ticks", "2"]) {
        assert_eq!(success(output), b"3584\n");
    }
}

#[test]
fn parallel_ranges_join_before_publication() {
    let text = r#"
mut xs: Buffer<f32> = [];
mut ys: Buffer<f32> = [];
system Init in Startup {
    mut n = 0;
    while n < 4096 { xs.push(0); ys.push(0); n += 1; }
}
system X { parallel for i in 0..xs.count { xs[i] += 1; } }
system Y { parallel for i in 0..ys.count { ys[i] += 2; } }
system Show in Shutdown {
    mut sum: f32 = 0;
    mut i = 0u32;
    while i < xs.count { sum += xs[i] + ys[i]; i += 1; }
    println(sum);
}
"#;
    for output in run_llvm(text, &["--ticks", "16"]) {
        assert_eq!(success(output), b"196608\n");
    }
}

#[test]
fn parallel_row_kernel_uses_published_archetypes() {
    let text = r#"
struct Position(x: f32, y: f32)
tag NewTable()
query Positions(p: Position)
prefab Row { Position: {1, 0} }
for i in 0..8193 { Row {} }
system Init in Startup { for p: entity, Position { p.add(NewTable); } }
system Advance { for p in Positions { p.y = p.x + 2; } }
system Finish after Advance { for p in Positions { p.y += 1; } }
system Show in Shutdown {
    mut sum: f32 = 0;
    for p: Position, NewTable { sum += p.y; }
    println(sum);
}
"#;
    let ir = unoptimized(&source(text));
    assert!(ir.contains("recs_rows_"));
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"32772\n");
    }
}

#[test]
fn row_kernels_read_shared_relation_targets_in_order() {
    let text = r#"
struct Signal(value: f32)
struct Position(x: f32, y: f32)
relation DrivenBy() exclusive
driver { Signal: {1} }
prefab Row { Position: {0, 0} (DrivenBy, driver) }
for i in 0..512 { Row {} }
system ReadX { for p: Position, s: Signal of DrivenBy { p.x = s.value; } }
system ReadY { for p: Position, s: Signal of DrivenBy { p.y = s.value; } }
system Change { for s: Signal { s.value += 1; } }
system Show in Shutdown {
    mut sum: f32 = 0;
    for p: Position { sum += p.x + p.y; }
    println(sum);
}
"#;
    for output in run_llvm(text, &["--ticks", "2"]) {
        assert_eq!(success(output), b"2048\n");
    }
}

#[test]
fn row_kernels_divide_relation_scans() {
    let text = r#"
struct Signal(value: i32)
struct Position(x: i32, y: i32, z: i32)
struct Depth(value: i32)
tag Loose()
relation DrivenBy() exclusive
relation Near()
a { Signal: {1} Depth: {1} }
b { Signal: {10} Depth: {2} }
prefab Row { Position: {0, 0, 0} Depth: {0} }
for i in 0..20000 { Row { (DrivenBy, a) (Near, a) } }
for i in 0..10000 { Row { (DrivenBy, b) } }
for i in 0..5000 { Row { Loose } }
system Seed in Startup { spawn { Position: {0, 0, 0} Loose }; }
system Follow { for p: Position, s: Signal of DrivenBy { p.x += s.value; } }
system Maybe { for p: Position, ?(DrivenBy, as d) { if let to = d { p.y += 2; } else { p.y += 3; } } }
system Several { for p: Position, s: Signal of Near { p.z += s.value; } }
system Chain { for d: Depth, up: Depth of DrivenBy { d.value = up.value + 1; } }
system Change { for s: Signal { s.value += 1; } }
system Show in Shutdown {
    mut x = 0; mut y = 0; mut z = 0; mut depth = 0;
    for p: Position { x += p.x; y += p.y; z += p.z; }
    for d: Depth { depth += d.value; }
    println("{x} {y} {z} {depth}");
}
"#;
    let (_, hir) = lowered(text);
    let module = ecs::Module::from_hir(&hir);
    let low = lower::lower(&module).unwrap();
    // Follow and Change. Near can link a row twice, and a chain reads depths
    // that other rows write.
    assert_eq!(
        low.execution.parallel.len(),
        2,
        "{:?}",
        low.execution.parallel
    );
    // x: 20000*(1+2) + 10000*(10+11). y: 2*(30000*2 + 5001*3).
    for output in run_llvm(text, &["--ticks", "2"]) {
        assert_eq!(success(output), b"270000 150006 60000 70003\n");
    }
}

#[test]
fn conditional_row_kernel_vectorizes_and_repeats_setup() {
    let text = r#"
struct Velocity(x: f32, y: f32)
prefab Row(x: f32) { Velocity: {x, 1} }
for i in 0..20000 { Row(x: (i % 4) as f32) {} }
mut limit: f32 = 1.5;
system Damp {
    let top = limit * 1;
    for v: Velocity {
        if v.x > top { v.x *= 0.5; } else { v.y += 1; }
    }
}
system Show in Shutdown {
    mut sum: f32 = 0;
    for v: Velocity { sum += v.x + v.y; }
    println(sum);
}
"#;
    let ir = crate::native::codegen::inspect_source(text, Optimization::O3);
    let kernel = ir.split("define internal void @recs_rows_").nth(1).unwrap();
    let kernel = kernel.split("\n}").next().unwrap();
    assert!(
        kernel.contains("vector.body") && kernel.contains("select <"),
        "{kernel}"
    );
    assert!(ir.contains("call void @recs_parallel_range"));
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"47500\n");
    }
}

#[test]
fn row_kernels_reject_shared_and_accumulated_state() {
    let text = r#"
struct Cell(value: f32)
prefab Row { Cell: {1} }
for i in 0..20000 { Row {} }
mut last: f32 = 0;
mut first: f32 = 0;
system Global { for c: Cell { last = c.value; } }
system Sum { mut s: f32 = 0; for c: Cell { s += c.value; c.value = s; } }
system Early { for c: Cell { if c.value > 3 { break; } c.value += 1; } }
system Guarded when first < 1 { for c: Cell { c.value += first; } }
"#;
    let (_, hir) = lowered(text);
    let module = ecs::Module::from_hir(&hir);
    let low = lower::lower(&module).unwrap();
    assert_eq!(
        low.execution.parallel.len(),
        1,
        "{:?}",
        low.execution.parallel
    );
}

#[test]
fn local_float_sums_reassociate() {
    let text = r#"
mut xs: Buffer<f32> = [];
system Fill in Startup { while xs.count < 4096 { xs.push(0.5); } }
system Show in Shutdown {
    mut sum: f32 = 0;
    let n = xs.checked_end(xs.count);
    mut i = 0u32;
    while i < n { sum += xs[i]; i += 1; }
    println(sum);
}
"#;
    let ir = crate::native::codegen::inspect_source(text, Optimization::O3);
    assert!(ir.contains("fadd reassoc <"), "{ir}");
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"2048\n");
    }
}

#[test]
fn change_windows_follow_rows_through_migration_and_despawn() {
    // Two readers with different cadences, a joint window, sparse and dense
    // writes, and more rows than one block of the change bitmaps.
    let text = r#"
struct Id(n: u32)
struct Heat(v: u32)
struct Load(v: u32)
tag Hot()
mut tick: u32 = 0;
system Seed in Startup {
    mut i: u32 = 0;
    while i < 200u32 {
        spawn { Id: {n: i} Heat: {v: 0u32} Load: {v: 0u32} };
        i += 1u32;
    }
}
system Edit {
    tick += 1u32;
    for id: Id, heat: Heat { if tick % 3u32 == 0u32 || id.n % 67u32 == tick { heat.v += 1u32; } }
    for id: Id, load: Load { if id.n % 5u32 == tick % 5u32 { load.v += 1u32; } }
}
system Move after Edit {
    for e: entity, id: Id, !Hot { if (id.n + tick) % 7u32 == 0u32 { e.add(Hot); } }
    for e: entity, id: Id, Hot { if (id.n + tick) % 4u32 == 0u32 { e.remove(Hot); } }
    for e: entity, id: Id { if id.n % 41u32 == tick { despawn e; } }
    if tick % 2u32 == 0u32 { spawn { Id: {n: 200u32 + tick} Heat: {v: 0u32} Load: {v: 0u32} }; }
}
system Always after Move {
    mut n: u32 = 0; mut sum: u32 = 0;
    for id: Id, changed Heat { n += 1u32; sum += id.n; }
    println("heat {n} {sum}");
}
system Late when tick % 4u32 == 0u32 after Move {
    mut n: u32 = 0; mut sum: u32 = 0;
    for id: Id, changed Heat, Hot { n += 1u32; sum += id.n; }
    println("hot {n} {sum}");
}
system Joint after Move {
    mut n: u32 = 0; mut sum: u32 = 0;
    for id: Id, changed Heat, changed Load { n += 1u32; sum += id.n; }
    println("joint {n} {sum}");
}
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(24), 1, 8, |_, _| {})
        .unwrap();
    for output in run_llvm(text, &["--ticks", "24"]) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), machine.stdout);
    }
}

#[test]
fn row_kernels_report_the_first_overflow_in_serial_order() {
    let program = |first: u32, second: u32| {
        format!(
            r#"
struct Id(n: u32)
struct A(v: u32)
struct B(v: i32)
system Seed in Startup {{
    mut i: u32 = 0;
    while i < 100u32 {{
        spawn {{
            Id: {{n: i}}
            A: {{v: if i == {first}u32 {{ 4294967295u32 }} else {{ 1u32 }}}}
            B: {{v: if i == {second}u32 {{ -2147483648i32 }} else {{ 1i32 }}}}
        }};
        i += 1u32;
    }}
}}
system Step {{
    for a: A, b: B {{
        a.v += 1u32;
        b.v = b.v * 3i32 - 1i32;
    }}
}}
system Out in Shutdown {{
    mut total: u32 = 0; mut other: i32 = 0;
    for a: A, b: B {{ total += a.v; other += b.v; }}
    println("{{total}} {{other}}");
}}
"#
        )
    };
    // Row 200 does not exist.
    for (first, second, line) in [
        (200, 200, None),
        (70, 200, Some(18)),
        (70, 9, Some(19)),
        (9, 70, Some(18)),
        (33, 33, Some(18)),
    ] {
        let text = program(first, second);
        for output in run_llvm(&text, &["--ticks", "1"]) {
            match line {
                None => assert_eq!(success(output), b"200 200\n"),
                Some(line) => {
                    let error = String::from_utf8(output.stderr).unwrap();
                    assert!(error.contains("error[N101]"), "{error}");
                    assert!(error.contains(&format!(".ecs:{line}:")), "{error}");
                }
            }
        }
    }
}

#[test]
fn runs_of_mutations_move_rows_like_single_commands() {
    // Whole tables, scattered rows, repeated entities, payloads and tracked
    // columns, with runs longer than the batching threshold.
    let text = r#"
struct Id(n: u32)
struct A(x: u32, y: u32, z: u32)
struct B(v: f64)
struct Tint(r: u32)
tag Hot()
tag Cold()
mut tick: u32 = 0;
fn draw(e: entity, n: u32) -> bool {
    if let id = e[Id] { return (id.n * 7919u32 + tick * 104729u32) / 16u32 % n == 0u32; }
    return false;
}
system Seed in Startup {
    mut i: u32 = 0;
    while i < 500u32 { spawn { Id: {n: i} A: {i, 2u32, 3u32} B: {v: 0.5} }; i += 1u32; }
}
system Edit { for id: Id, a: A { if id.n % 3u32 == tick % 3u32 { a.x += 1u32; } } }
system Move after Edit {
    tick += 1u32;
    let k = tick % 5u32;
    if k == 0u32 { for e: entity, !Hot { e.add(Hot); } }
    if k == 1u32 { for e: entity, Hot { if draw(e, 2u32) { e.remove(Hot); } } }
    if k == 2u32 { for e: entity, id: Id { if !draw(e, 3u32) { e.add(Tint, {id.n}); } } }
    if k == 3u32 { for e: entity { if draw(e, 2u32) { e.add(Hot); } } for e: entity { e.add(Hot); } }
    if k == 4u32 { for e: entity, Tint { if !draw(e, 5u32) { e.remove(Tint); } } for e: entity, Hot { e.add(Cold); } for e: entity, Cold { if draw(e, 4u32) { e.remove(Cold); } } }
}
system Out after Move {
    mut h: u32 = 0; mut n: u32 = 0;
    for id: Id, a: A, b: B { h = (h + id.n * a.x) % 65521u32; n += 1u32; }
    for id: Id, Hot { h = (h + id.n * 3u32) % 65521u32; n += 1u32; }
    for id: Id, t: Tint { h = (h + id.n * 7u32 + t.r) % 65521u32; n += 1u32; }
    for id: Id, changed A { h = (h + id.n * id.n) % 65521u32; n += 1u32; }
    for id: Id, changed Tint, !Cold { h = (h + id.n * id.n) % 65521u32; n += 1u32; }
    println("{tick} {n} {h}");
}
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(20), 1, 8, |_, _| {})
        .unwrap();
    for output in run_llvm(text, &["--ticks", "20"]) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), machine.stdout);
    }
}

#[test]
fn transform_writes_through_lookups_reach_only_proved_tables() {
    let scene = r#"
use engine;
screen : Window { camera : Camera3d {} }
tag Aim()
tag Other()
relation Looks()
fixed : Cube {}
aimed : Cube { Aim }
other : Cube { Other }
both : Cube { Aim Other }
watcher { (Looks, aimed) }
query Views(id: entity, (Looks, as target))
fn nudge(e: entity) {
    if let &a, &mut t = e[Aim, Transform3d] { t.position.x += 1; }
    if let &o, &mut t = e[Other, Transform3d] { t.position.x += 1; }
}
fn shift(t: &mut Transform3d) { t.position.x += 1; }
mut held: entity = fixed;
"#;
    // fixed, aimed, other, both
    for (body, expected) in [
        (
            "if let &a, &mut t = target[Aim, Transform3d] { t.position.x += 1; }",
            [false, true, false, true],
        ),
        (
            "if let &a = target[Aim] { if let &mut t = target[Transform3d] { t.position.x += 1; } }",
            [false, true, false, true],
        ),
        (
            "if let &a, &o, &mut t = target[Aim, Other, Transform3d] { t.position.x += 1; }",
            [false, false, false, true],
        ),
        // The key does not hold on every path to the write.
        (
            "if let &a = target[Aim] { println(1); } if let &mut t = target[Transform3d] { t.position.x += 1; }",
            [true, true, true, true],
        ),
        (
            "if let &a = target[Aim] { println(1); } else { if let &mut t = target[Transform3d] { t.position.x += 1; } }",
            [true, true, true, true],
        ),
        // The key belongs to a previous value of the handle.
        (
            "mut e = target; if let &a = e[Aim] { e = fixed; if let &mut t = e[Transform3d] { t.position.x += 1; } }",
            [true, true, true, true],
        ),
        // Every write of a callee counts, not only the first.
        ("nudge(target);", [false, true, true, true]),
        (
            "if let &mut t = target[Transform3d] { shift(&mut t); }",
            [true, true, true, true],
        ),
        (
            "if let &a, &mut t = target[Aim, Transform3d] { shift(&mut t); }",
            [false, true, false, true],
        ),
        // A global handle names what it was assigned, even through a copy.
        (
            "for e: entity, Other { held = e; } let h = held; if let &mut t = h[Transform3d] { t.position.x += 1; }",
            [true, false, true, true],
        ),
        (
            "held = target; if let &mut t = held[Transform3d] { t.position.x += 1; }",
            [true, true, true, true],
        ),
        // Without its tag, the entity joins the table of `fixed`.
        (
            "if let &a, &mut t = aimed[Aim, Transform3d] { t.position.x += 1; } for e: entity, Aim, !Other { e.remove(Aim); held = e; }",
            [false, true, false, false],
        ),
    ] {
        let text = format!("{scene}system Edit {{ for id, target in Views {{ {body} }} }}");
        let input = source(&text);
        let hir = crate::lower(&input).unwrap_or_else(|e| panic!("{body}: {e:?}"));
        let module = ecs::Module::from_hir(&hir);
        let low = lower::lower(&module).unwrap();
        let written = low.pose_tables.as_ref().unwrap();
        let reached = ["fixed", "aimed", "other", "both"].map(|name| {
            let id = hir
                .declarations
                .iter()
                .position(|d| d.name.is_some_and(|n| &input.text()[n.range()] == name))
                .unwrap();
            written[low
                .world
                .location(crate::syntax::ast::DeclId::from_index(id))
                .table]
        });
        assert_eq!(reached, expected, "{body}");
    }
}

#[test]
fn pose_refresh_visits_changed_rows_and_survives_a_relink() {
    if !sdl_available() {
        return;
    }
    let input = r#"
use engine;
screen : Window { camera : Camera3d { position: {0, 0, 8} } }
struct Moving(rate: f32 = 0)
root : Spatial { Moving: {} child : Cube { position: {1, 0, 0} } }
far : Cube { position: {100, 0, 0} Moving: {} }
prefab Late() : Cube { position: {1000, 0, 0} }
mut tick = 0;
system Move {
    tick += 1;
    if tick == 2 { if let &m, &mut t = root[Moving, Transform3d] { t.position.x = 10; } }
    if tick == 3 { EXTRA }
    if tick == 5 { if let &m, &mut t = far[Moving, Transform3d] { t.position.x = 200; } }
}
"#;
    for (extra, expected) in [
        ("", "101\n111\n111\n111\n211\n"),
        ("spawn Late() {};", "101\n111\n1111\n1111\n1211\n"),
    ] {
        let output = engine_probe(
            &input.replace("EXTRA", extra),
            false,
            Optimization::O3,
            5,
            |code| {
                code.replace(
                    "/* probe */",
                    r#"
    float x = 0;
    for (size_t i = 0; i < eng_instance_count; ++i) x += eng_instance_bounds[i].x;
    printf("%.0f\n", x);
"#,
                )
            },
        );
        assert_eq!(success(output), expected.as_bytes(), "{extra}");
    }
}

#[test]
fn drawn_rows_follow_entities_that_gain_and_lose_game_components() {
    if !sdl_available() {
        return;
    }
    // Every entity moves by one power of ten, so the sum names what moved.
    let input = r#"
use engine;
screen : Window { camera : Camera3d { position: {0, 0, 8} } }
struct Moving(rate: f32 = 0)
tag Marked()
root : Spatial { Moving: {} child : Cube { position: {1, 0, 0} } }
far : Cube { position: {100, 0, 0} Moving: {} }
still : Cube { position: {1000, 0, 0} }
mut tick = 0;
mut held: entity = root;
system Move {
    tick += 1;
    if tick == 2 { root.remove(Moving); held = far; }
    if tick == 3 { if let &mut t = root[Transform3d] { t.position.x = 10; } held.remove(Moving); held.add(Marked); }
    if tick == 4 { root.add(Moving, {}); if let &mut t = held[Transform3d] { t.position.x = 200; } }
    if tick == 5 { if let &m, &mut t = root[Moving, Transform3d] { t.position.x = 20; } }
}
"#;
    let output = engine_probe(input, false, Optimization::O3, 5, |code| {
        code.replace(
            "/* probe */",
            r#"
    float x = 0;
    for (size_t i = 0; i < eng_instance_count; ++i) x += eng_instance_bounds[i].x;
    printf("%.0f\n", x);
"#,
        )
    });
    assert_eq!(success(output), b"1101\n1101\n1111\n1211\n1221\n");
}

#[test]
fn tag_lookups_follow_membership_without_a_column() {
    let text = r#"
tag Moving()
struct Pos(x: i32)
relation See()
a { Moving Pos: {1} }
b { Pos: {2} Moving }
c { Pos: {3} }
w { (See, a) (See, c) }
query Seen(id: entity, (See, as target))
mut tick = 0;
system Check {
    if let &m = a[Moving] { println("static a"); }
    if let &m = c[Moving] { println("static c"); }
    if let &m, &p = b[Moving, Pos] { println("pair {p.x}"); }
    for id, target in Seen { if let &m = target[Moving] { println("seen {target == a}"); } }
    for id: entity, p: Pos { if let &m = id[Moving] { println("row {p.x}"); } }
    for id: entity, p: Pos, Moving { if let &m = id[Moving] { println("sure {p.x}"); } }
    for id: entity, p: Pos, !Moving { if let &m = id[Moving] { println("never"); } }
    tick += 1;
    EDIT
}
"#;
    let first = "static a\npair 2\nseen true\nrow 1\nrow 2\nsure 1\nsure 2\n";
    let moved = "static c\npair 2\nseen false\nrow 2\nrow 3\nsure 2\nsure 3\n";
    for (edit, second) in [
        ("", first),
        ("if tick == 1 { a.remove(Moving); c.add(Moving); }", moved),
    ] {
        for output in run_llvm(&text.replace("EDIT", edit), &["--ticks", "2"]) {
            assert_eq!(
                success(output),
                format!("{first}{second}").as_bytes(),
                "{edit}"
            );
        }
    }
}
