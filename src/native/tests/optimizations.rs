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
fn system_graph_separates_domains_fields_and_transitive_effects() {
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
    let (_, hir) = lowered(text);
    let module = ecs::Module::from_hir(&hir);
    let low = lower::lower(&module).unwrap();
    let graph = low.execution.systems.values().next().unwrap();
    assert_eq!(graph.roots, 7, "{graph:?}");
    assert_eq!(graph.tasks[3].predecessors, 7);
    assert_eq!(graph.tasks[4].predecessors, 8);
    assert!(unoptimized(&source(text)).contains("call i32 @recs_parallel_systems"));
    for output in run_llvm(text, &["--ticks", "2"]) {
        assert_eq!(success(output), b"3584\n");
    }
}

#[test]
fn system_graph_shares_parallel_ranges_and_joins_before_publication() {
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
    assert!(unoptimized(&source(text)).contains("call i32 @recs_parallel_systems"));
    for output in run_llvm(text, &["--ticks", "16"]) {
        assert_eq!(success(output), b"196608\n");
    }
}

#[test]
fn system_graph_keeps_conflicts_and_publication_boundaries() {
    let text = r#"
struct Pos(x: f32, y: f32)
prefab Row { Pos: {0, 0} }
for i in 0..512 { Row {} }
fn add(x: &mut f32) { x += 1; }
system X { for p: Pos { add(&mut p.x); } }
system Y { for p: Pos { add(&mut p.y); } }
system XAgain { for p: Pos { add(&mut p.x); } }
system Fence { print("|"); }
system Finish { for p: Pos { add(&mut p.x); } }
"#;
    let (_, hir) = lowered(text);
    let module = ecs::Module::from_hir(&hir);
    let low = lower::lower(&module).unwrap();
    let graph = low.execution.systems.values().next().unwrap();
    assert_eq!(graph.tasks.len(), 3);
    assert_eq!(graph.roots, 3);
    assert_eq!(graph.tasks[2].predecessors, 1);
    let ordered = text
        .replace("system Y {", "system Y after X {")
        .replace("system XAgain {", "system XAgain after Y {");
    assert!(!unoptimized(&source(&ordered)).contains("recs_parallel_systems"));
}

#[test]
fn system_graph_separates_buffer_fields_and_clipped_ranges() {
    let text = r#"
struct Pair(x: f32, y: f32)
mut xs: Buffer<Pair> = [];
system Init in Startup { while xs.count < 4096 { xs.push(Pair {0,0}); } }
system X { parallel for i in 0..min(xs.count,2048u32) { xs[i].x += 1; } }
system Y { parallel for i in 2048u32..xs.count { xs[i].x += 2; } }
system Show in Shutdown { println(xs[0].x + xs[4095].x + xs[4095].y); }
"#;
    let overlap = text.replace("2048u32..", "2047u32..");
    let fields = overlap.replace("xs[i].x += 2", "xs[i].y += 2");
    let dispatched = |s: &str| unoptimized(&source(s)).contains("call i32 @recs_parallel_systems");
    assert!(dispatched(text));
    assert!(!dispatched(&overlap));
    assert!(dispatched(&fields));
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"3\n");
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
    assert!(ir.contains("recs_fused_"));
    assert!(ir.contains("recs_rows_") && ir.contains("_dynamic("));
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(success(output), b"32772\n");
    }
}

#[test]
fn system_graph_orders_writes_to_shared_relation_targets() {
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
    let (_, hir) = lowered(text);
    let ecs = ecs::Module::from_hir(&hir);
    let module = lower::lower(&ecs).unwrap();
    let graph = module.execution.systems.values().next().unwrap();
    assert_eq!(graph.roots, 3);
    assert_eq!(graph.tasks[2].predecessors, 3);
    for output in run_llvm(text, &["--ticks", "2"]) {
        assert_eq!(success(output), b"2048\n");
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
    assert!(kernel.contains("vector.body") && kernel.contains("select <"), "{kernel}");
    assert!(ir.contains("call void @recs_parallel_rows"));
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
    assert_eq!(low.execution.parallel.len(), 1, "{:?}", low.execution.parallel);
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
