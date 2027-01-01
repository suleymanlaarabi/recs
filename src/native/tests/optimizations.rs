use super::*;

#[test]
fn count_uses_published_membership_and_reports_the_original_overflow() {
    let text = r#"
tag Live()
tag Hidden()
prefab Row { Live }
seed: Row {}
excluded: Row { Hidden }
resource Var(ticks: i32 = 0, initial: i8 = -1i8, Total: i8 = bind count())
fn count() -> i8 {
    mut result = Var.initial;
    for e: entity, Live, !Hidden { result += 1; }
    return result;
}
query Visible(e: entity, Live, !Hidden)
system Show {
    if Var.ticks == 0 { println(Visible.nth(0) == seed); }
    println("{Var.Total} {Visible.count}");
}
system Change after Show {
    if Var.ticks == 0 { spawn Row {}; excluded.remove(Hidden); }
    if Var.ticks == 1 { seed.despawn(); }
    if Var.ticks == 2 { Var.initial = 126i8; }
    Var.ticks += 1;
}
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    let fault = machine.run(&module, 4, 1, 8, |_, _| {}).unwrap_err();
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
resource Var(one: u32 = 1)
system Show {
    println("{A} {B.p.x} {B.p.y} {B.p.n} {B.k} {D} {G}");
    let q = edit(Var.one as f32 * 1.25);
    println("{fib(Var.one * 12)} {q.p.x} {q.p.y} {q.p.n} {q.k} {nested(Var.one * 10)} {wave(Var.one * 17)}");
    mut i: u32 = 0;
    while i < 6 { println("{C[i] == choose((i * Var.one) as i32)}"); i += 1; }
    println("{E[0] == swap(Var.one == 1, Var.one == 2)} {E[1] == swap(Var.one == 2, Var.one == 1)} {E[2] == swap(Var.one == 1, Var.one == 1)}");
    println("{F[0]} {F[1]} {kind(Var.one * 5)} {kind(Var.one * 3)}");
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
resource Var(calls: i32 = 0, sample: f32 = -1.5)
fn next() -> i32 { Var.calls += 1; return -Var.calls; }
system Show {
    let choice = if Var.calls == 0 { abs(next()) } else { 12 };
    let text = if choice == 1 { "chosen {picked}" } else { "wrong {Var.calls}" };
    println("{text} {Var.calls} {floor(Var.sample)} {fract(Var.sample as f32)} {hash(0)} {rand01(0)}");
    for i, id in Rows {
        if i == 0 { continue; }
        println("{i} {id == second}");
    }
}
"#,
    );
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine.run(&module, 1, 1, 8, |_, _| {}).unwrap();
    assert_eq!(machine.stdout, "chosen 6 1 -2 0.5 0 0\n1 true\n");

    for output in run_llvm(source.text(), &["--ticks", "1"]) {
        assert_eq!(success(output), machine.stdout.as_bytes());
    }
}

#[test]
fn state_dispatch_keeps_the_transition_boundary_between_slots() {
    let source = source(
        r#"
enum ModeState { First, Second, Third }
resource Mode(state: ModeState = First)
system A when Mode.state == First { print("A"); }
system B when Mode.state == Second after A { print("B"); }
system C when Mode.state == Third after B { print("C"); }
system Advance when Mode.state == First after C { transition Mode.state -> Second; }
system Continue when Mode.state == Second after Advance { print("next"); transition Mode.state -> Third; }
system Finish when Mode.state == Third after Continue { println("done"); }
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine.run(&module, 2, 1, 8, |_, _| {}).unwrap();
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
fn grouped_probes_capture_once_and_recheck_after_publication() {
    let source = source(
        r#"
struct Count(n: i32)
struct Delta(n: i32)
struct Limit(n: i32)
subject { Count: {2} Delta: {3} }
resource Var(calls: i32 = 0)
fn pick() -> entity { Var.calls += 1; return subject; }
system Step {
    if let &mut a, &b, limit = pick()[Count, Delta, Limit] {
        a.n += b.n;
        println("{Var.calls} {a.n} {limit.n}");
        subject.remove(Limit);
    } else {
        println("missing {Var.calls}");
        subject.add(Limit, {8});
    }
}
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine.run(&module, 3, 1, 8, |_, _| {}).unwrap();
    assert_eq!(machine.stdout, "missing 1\n2 5 8\nmissing 3\n");
    for output in run_llvm(source.text(), &["--ticks", "3"]) {
        assert_eq!(success(output), machine.stdout.as_bytes());
    }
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
resource Var(step: i32 = 0)
system Motion {
    Var.step += 1;
    for &mut p: Transform3d, Moving {
        p.position.x += 1;
        if Var.step == 3 { p.scale.x = 0; }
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
fn a_derive_can_be_the_last_function_beside_a_buffer() {
    let text = r#"
resource Var(night: u32 = 1, rows: Buffer<u32> = [], Goal: u32 = bind Var.night * 10)
system Go { Var.rows.push(1); if Var.rows.count > 0u32 { println("{Var.rows[0] + Var.Goal}"); } }
"#;
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"11\n");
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
fn dense_lookup_rejects_recycled_entity_generations() {
    let text = r#"
struct Data(x: u32)
first { Data: {5} }
query Rows(id: entity, d: Data) { local score: u32 = 1; }
resource Var(tick: u32 = 0)
system Test {
    if Var.tick == 0 { first.despawn(); }
    if Var.tick == 1 { spawn { Data: {8} }; }
    if Var.tick == 2 {
        let row = Rows.index(first);
        println("{row} {Rows.count}");
    }
    Var.tick += 1;
}
"#;
    for output in run_llvm(text, &["--ticks", "3"]) {
        assert_eq!(success(output), b"4294967295 1\n");
    }
}

#[test]
fn baked_spawns_preserve_payload_order_and_parent_lifetime() {
    let text = r#"
use engine;
struct Item(value: u32)
anchor: Spatial {}
resource Var(parent: entity = anchor, frame: u32 = 0u32)

prefab Part(value: u32) : Spatial { Item: {value} }
prefab Batch : Spatial {
    for i in 0..300 {
        Part(value: i as u32) {}
    }
}

system Build in Startup { Var.parent = spawn Batch {}; }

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
    if Var.frame == 0u32 {
        for child: entity, (ChildOf, as target) {
            if target == Var.parent { child.despawn(); }
        }
        Var.parent.despawn();
        Var.parent = spawn Batch {};
    }
    Var.frame += 1u32;
}
"#;
    assert!(unoptimized(&source(text)).contains("@recs_spawn_"));
    for output in run_llvm(text, &["--ticks", "2"]) {
        assert_eq!(success(output), b"300 true\n300 true\n");
    }
}

#[test]
fn parallel_ranges_join_before_publication() {
    let text = r#"
resource Var(xs: Buffer<f32> = [], ys: Buffer<f32> = [])
system Init in Startup {
    mut n = 0;
    while n < 4096 { Var.xs.push(0); Var.ys.push(0); n += 1; }
}
system X { parallel for i in 0..Var.xs.count { Var.xs[i] += 1; } }
system Y { parallel for i in 0..Var.ys.count { Var.ys[i] += 2; } }
system Show in Shutdown {
    mut sum: f32 = 0;
    mut i = 0u32;
    while i < Var.xs.count { sum += Var.xs[i] + Var.ys[i]; i += 1; }
    println(sum);
}
"#;
    for output in run_llvm(text, &["--ticks", "16"]) {
        assert_eq!(success(output), b"196608\n");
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
fn change_windows_follow_rows_through_migration_and_despawn() {
    // Two readers with different cadences, a joint window, sparse and dense
    // writes, and more rows than one block of the change bitmaps.
    let text = r#"
struct Id(n: u32)
struct Heat(v: u32)
struct Load(v: u32)
tag Hot()
resource Var(tick: u32 = 0)
system Seed in Startup {
    mut i: u32 = 0;
    while i < 200u32 {
        spawn { Id: {n: i} Heat: {v: 0u32} Load: {v: 0u32} };
        i += 1u32;
    }
}
system Edit {
    Var.tick += 1u32;
    for id: Id, heat: Heat { if Var.tick % 3u32 == 0u32 || id.n % 67u32 == Var.tick { heat.v += 1u32; } }
    for id: Id, load: Load { if id.n % 5u32 == Var.tick % 5u32 { load.v += 1u32; } }
}
system Move after Edit {
    for e: entity, id: Id, !Hot { if (id.n + Var.tick) % 7u32 == 0u32 { e.add(Hot); } }
    for e: entity, id: Id, Hot { if (id.n + Var.tick) % 4u32 == 0u32 { e.remove(Hot); } }
    for e: entity, id: Id { if id.n % 41u32 == Var.tick { e.despawn(); } }
    if Var.tick % 2u32 == 0u32 { spawn { Id: {n: 200u32 + Var.tick} Heat: {v: 0u32} Load: {v: 0u32} }; }
}
system Always after Move {
    mut n: u32 = 0; mut sum: u32 = 0;
    for id: Id, changed Heat { n += 1u32; sum += id.n; }
    println("heat {n} {sum}");
}
system Late when Var.tick % 4u32 == 0u32 after Move {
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
    machine.run(&module, 24, 1, 8, |_, _| {}).unwrap();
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
resource Var(tick: u32 = 0)
fn draw(e: entity, n: u32) -> bool {
    if let id = e[Id] { return (id.n * 7919u32 + Var.tick * 104729u32) / 16u32 % n == 0u32; }
    return false;
}
system Seed in Startup {
    mut i: u32 = 0;
    while i < 500u32 { spawn { Id: {n: i} A: {i, 2u32, 3u32} B: {v: 0.5} }; i += 1u32; }
}
system Edit { for id: Id, a: A { if id.n % 3u32 == Var.tick % 3u32 { a.x += 1u32; } } }
system Move after Edit {
    Var.tick += 1u32;
    let k = Var.tick % 5u32;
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
    println("{Var.tick} {n} {h}");
}
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine.run(&module, 20, 1, 8, |_, _| {}).unwrap();
    for output in run_llvm(text, &["--ticks", "20"]) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), machine.stdout);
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
tag Still()
tag Kicked()
struct Held(list: [entity; 2] = [far; 2])
event Kick(target: entity)
holder { Held }
still : Cube { Still position: {0, 0, 0} }
fn kick(e: entity) { e.add(Kicked); }
system Hold in Startup { for id: entity, Still { if let &mut h = holder[Held] { h.list[1] = id; } } }
on Kick(e) { kick(e.target); }
system Kicks for (&mut t: Transform3d, Kicked) { t.position.x = 10000; }
prefab Late() : Cube { position: {1000, 0, 0} }
resource Var(tick: i32 = 0)
system Move {
    Var.tick += 1;
    if Var.tick == 2 { if let &m, &mut t = root[Moving, Transform3d] { t.position.x = 10; } }
    if Var.tick == 3 { EXTRA }
    if Var.tick == 4 { if let h = holder[Held] { emit Kick {h.list[1]}; } }
    if Var.tick == 5 { if let &m, &mut t = far[Moving, Transform3d] { t.position.x = 200; } }
}
"#;
    for (extra, expected) in [
        ("", "101\n111\n111\n111\n10211\n"),
        ("spawn Late() {};", "101\n111\n1111\n1111\n11211\n"),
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
