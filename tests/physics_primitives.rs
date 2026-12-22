#![cfg(all(feature = "native", target_os = "linux"))]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("recs-phys-{name}-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, file: &str, content: &str) {
        fs::write(self.0.join(file), content).unwrap();
    }

    fn run(&self, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_recs"))
            .args(arguments)
            .current_dir(&self.0)
            .env("XDG_CACHE_HOME", self.0.join("cache"))
            .output()
            .unwrap()
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "stderr:\n{}\nstdout:\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn time_since_periodic_phase_tracks_interpolation_remainder() {
    let fixture = Fixture::new("time-since-phase");
    fixture.write(
        "game.ecs",
        r#"
phase Physics every 16ms after Update
phase Render after Physics

mut steps: u32 = 0;

system Step in Physics {
    steps += 1;
}

system Draw in Render {
    let rem = time.since(Physics);
    println("{steps}:{rem}");
}
"#,
    );
    for opt in ["-O0", "-O3"] {
        let out = stdout(fixture.run(&[
            "run",
            "game.ecs",
            opt,
            "--ticks",
            "6",
            "--tick-period",
            "4ms",
        ]));
        assert_eq!(
            out, "0:4000000ns\n0:8000000ns\n0:12000000ns\n1:0ns\n1:4000000ns\n1:8000000ns\n",
            "failed at {opt}"
        );
    }
}

#[test]
fn hash_entity_is_deterministic_and_distinguishes_entities() {
    let fixture = Fixture::new("hash-entity");
    fixture.write(
        "game.ecs",
        r#"
struct TagA(v: u32 = 0)
a { TagA: {1} }
b { TagA: {2} }

system Check in Startup {
    let ha1 = hash(a);
    let ha2 = hash(a);
    let hb = hash(b);
    let dyn1 = spawn { TagA: {3} };
    let dyn2 = spawn { TagA: {4} };
    let hd1 = hash(dyn1);
    let hd2 = hash(dyn2);
    println("{ha1 == ha2} {ha1 != hb} {hd1 != hd2} {hd1 != ha1}");
}
"#,
    );
    for opt in ["-O0", "-O3"] {
        let out = stdout(fixture.run(&["run", "game.ecs", opt, "--ticks", "0"]));
        assert_eq!(out, "true true true true\n", "failed at {opt}");
    }
}

#[test]
fn bitwise_operators_precedence_bit_counts_and_shift_checks() {
    let fixture = Fixture::new("bitwise");
    fixture.write(
        "game.ecs",
        r#"
const MASK_A: u64 = (1u64 << 0) | (1u64 << 3) | (1u64 << 42);
const MASK_B: u64 = (1u64 << 1) | (1u64 << 3);
const FREE: u32 = trailing_zeros(~(MASK_A | MASK_B));
const ONES: u32 = count_ones(MASK_A);
const LEAD_ZERO: u32 = leading_zeros(0u64);
const TRAIL_ZERO: u32 = trailing_zeros(0u8);
const NEG_ONES: u32 = count_ones(-1i8);

fn match_pipe(x: i32) -> i32 {
    match x {
        1 | 2 => return 10,
        3 => return 20,
        _ => return 0,
    }
}

system Check in Startup {
    mut m: u64 = MASK_A;
    m |= MASK_B;
    let has3 = (m & (1u64 << 3)) != 0;
    let has2 = m & (1u64 << 2) != 0;
    m ^= 1u64 << 3;
    let cleared3 = m & (1u64 << 3) == 0;
    mut s: i32 = -16;
    s >>= 2;
    mut u: u32 = 1;
    u <<= 5;
    u &= 63;
    let free_rt = trailing_zeros(~(MASK_A | MASK_B));
    let ones_rt = count_ones(MASK_A);
    let lead_rt = leading_zeros(1u32 << 31);
    let mp = match_pipe(2);
    println("{FREE} {free_rt} {ONES} {ones_rt} {LEAD_ZERO} {TRAIL_ZERO} {NEG_ONES} {lead_rt} {has3} {has2} {cleared3} {s} {u} {mp}");
}
"#,
    );
    for opt in ["-O0", "-O3"] {
        let out = stdout(fixture.run(&["run", "game.ecs", opt, "--ticks", "0"]));
        assert_eq!(
            out, "2 2 3 3 64 8 8 0 true false true -4 32 10\n",
            "failed at {opt}"
        );
    }

    // Shift out of range must trap cleanly with N101.
    fixture.write(
        "bad_shift.ecs",
        r#"
mut amount: u32 = 32;
system Trap in Startup {
    let x: u32 = 1u32 << amount;
    println(x);
}
"#,
    );
    let fail = fixture.run(&["run", "bad_shift.ecs", "-O3", "--ticks", "0"]);
    assert!(!fail.status.success());
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert!(stderr.contains("N101"), "expected N101, got: {stderr}");
}

#[test]
fn simd_vectors_alignment_builtins_and_avx2_emission() {
    let fixture = Fixture::new("simd");
    fixture.write(
        "game.ecs",
        r#"
struct Wide(a: f32x8 = f32x8(0), b: f32x8 = f32x8(1))
struct Marker(v: u32 = 0)
mut wides: Buffer<Wide> = [];
query Items(id: entity, m: Marker) {
    local acc: f32x8 = f32x8(0);
}
item0 { Marker: {1} }

const C4: f32x4 = f32x4(1, 2, 3, 4) + f32x4(10);

fn step_wide(a: f32x8, b: f32x8, c: f32x8) -> f32x8 {
    let f = fma(a, b, c);
    let lo = f32x8(0);
    let hi = f32x8(50);
    let clamped = clamp(f, lo, hi);
    return select(clamped - f32x8(10), sqrt(clamped), abs(-clamped));
}

system Test in Startup {
    // Push > 100 32-byte aligned Wide elements to exercise aligned buffer growth.
    mut i: u32 = 0;
    while i < 128 {
        let base = i as f32;
        wides.push(Wide {
            f32x8(base, base + 1, base + 2, base + 3, base + 4, base + 5, base + 6, base + 7),
            f32x8(2),
        });
        i += 1;
    }
    mut v = f32x4(1, 4, 9, 16);
    v[1] = 25;
    let s = sqrt(v);
    let eq_ok = C4 == f32x4(11, 12, 13, 14);
    let ne_ok = C4 != f32x4(0);
    let r = step_wide(wides[4].a, wides[4].b, f32x8(1));
    Items.acc[0] = r;
    Items.acc[0] += f32x8(1);
    let res = Items.acc[0];
    // wides[4].a = [4,5,6,7,8,9,10,11], *2 + 1 = [9,11,13,15,17,19,21,23]
    // lane 0: 9 <= 10 -> abs(-9) = 9, +1 = 10
    // lane 3: 15 > 10 -> sqrt(15)
    let fl = floor(f32x4(1.9, -1.1, 2.0, 3.7));
    let fr = fract(f32x4(1.25, 2.5, 3.75, 4.0));
    let mn = min(f32x4(1, 5, 3, 8), f32x4(4, 2, 3, 6));
    let mx = max(f32x4(1, 5, 3, 8), f32x4(4, 2, 3, 6));
    println("{eq_ok} {ne_ok} {s[0]} {s[1]} {s[2]} {s[3]} {res[0]} {fl[0]} {fl[1]} {fr[0]} {mn[1]} {mx[0]}");
}
"#,
    );
    for opt in ["-O0", "-O3"] {
        let out = stdout(fixture.run(&["run", "game.ecs", opt, "--ticks", "0"]));
        assert_eq!(
            out, "true true 1 5 3 4 10 1 -2 0.25 2 4\n",
            "failed at {opt}"
        );
    }

    // Verify AVX2/FMA packed FP arithmetic is emitted in -O3 explain report.
    stdout(fixture.run(&["build", "game.ecs", "-O3", "--explain", "plan.json"]));
    let plan = fixture.read("plan.json");
    assert!(
        plan.contains(r#""packed_fp_arithmetic":"#)
            && !plan.contains(r#""packed_fp_arithmetic":0,"packed_fp_arithmetic":0"#),
        "expected packed AVX2/FMA instructions in explain report: {plan}"
    );
    assert!(
        plan.split(r#""packed_fp_arithmetic":"#)
            .skip(1)
            .any(|rest| rest
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .is_some_and(|n| n > 0)),
        "expected at least one function with packed_fp_arithmetic > 0: {plan}"
    );

    // Dynamic out-of-bounds SIMD lane index must trap with N111.
    fixture.write(
        "bad_lane.ecs",
        r#"
mut idx: u32 = 4;
system Trap in Startup {
    let v = f32x4(1, 2, 3, 4);
    println(v[idx]);
}
"#,
    );
    let fail = fixture.run(&["run", "bad_lane.ecs", "-O3", "--ticks", "0"]);
    assert!(!fail.status.success());
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert!(stderr.contains("N111"), "expected N111, got: {stderr}");
}

#[test]
fn parallel_for_direct_indirect_conflict_and_compile_errors() {
    let fixture = Fixture::new("parallel-for");
    fixture.write(
        "game.ecs",
        r#"
struct Pair(a: u32, b: u32, impulse: f32)
mut srcA: Buffer<f32x8> = [];
mut srcB: Buffer<f32x8> = [];
mut dst: Buffer<f32x8> = [];
mut vel: Buffer<f32> = [];
mut pairs: Buffer<Pair> = [];

fn apply_pair(a: &mut f32, b: &mut f32, delta: f32) {
    a -= delta;
    b += delta;
}

system Run in Startup {
    mut i: u32 = 0;
    while i < 256 {
        let f = i as f32;
        srcA.push(f32x8(f));
        srcB.push(f32x8(1));
        dst.push(f32x8(0));
        vel.push(0);
        vel.push(0);
        pairs.push(Pair {i * 2, i * 2 + 1, 0.5});
        i += 1;
    }

    // 1. Direct indexed writes with outer local capture (zero claim overhead).
    let scale = f32x8(3);
    parallel for k in 0..256 {
        dst[k] = fma(srcA[k], scale, srcB[k]);
    }

    // 2. Indirect disjoint writes across multiple waves (graph coloring pattern).
    mut substep: u32 = 0;
    while substep < 4 {
        let factor: f32 = 2;
        parallel for k in 0..256 {
            let p = pairs[k];
            apply_pair(&mut vel[p.a], &mut vel[p.b], p.impulse * factor);
        }
        substep += 1;
    }

    mut ok = true;
    i = 0;
    while i < 256 {
        let expected = (i as f32) * 3 + 1;
        if dst[i][0] != expected || dst[i][7] != expected { ok = false; }
        if vel[i * 2] != -4 || vel[i * 2 + 1] != 4 { ok = false; }
        i += 1;
    }
    println(ok);
}
"#,
    );
    for opt in ["-O0", "-O3"] {
        let out = stdout(fixture.run(&["run", "game.ecs", opt, "--ticks", "0"]));
        assert_eq!(out, "true\n", "failed at {opt}");
    }

    // Conflicting indirect writes across iterations must trap deterministically with N105.
    fixture.write(
        "conflict.ecs",
        r#"
struct Pair(a: u32, b: u32)
mut vel: Buffer<f32> = [];
mut pairs: Buffer<Pair> = [];

system Run in Startup {
    mut i: u32 = 0;
    while i < 64 {
        vel.push(0);
        // Every iteration writes index 5 -> guaranteed conflict!
        pairs.push(Pair {5, i});
        i += 1;
    }
    parallel for k in 0..64 {
        let p = pairs[k];
        vel[p.a] += 1;
    }
}
"#,
    );
    let fail = fixture.run(&["run", "conflict.ecs", "-O3", "--ticks", "0"]);
    assert!(!fail.status.success());
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert!(stderr.contains("N105"), "expected N105, got: {stderr}");

    // Compile-time rejections inside parallel for.
    let bad_cases = [
        (
            "bad_outer_local.ecs",
            r#"
system S in Startup {
    mut total: u32 = 0;
    parallel for k in 0..10 { total += k; }
}
"#,
            "E315",
        ),
        (
            "bad_global.ecs",
            r#"
mut g: u32 = 0;
system S in Startup {
    parallel for k in 0..10 { g += 1; }
}
"#,
            "E315",
        ),
        (
            "bad_push.ecs",
            r#"
mut b: Buffer<u32> = [];
system S in Startup {
    parallel for k in 0..10 { b.push(k); }
}
"#,
            "E315",
        ),
        (
            "bad_break.ecs",
            r#"
mut b: Buffer<u32> = [];
system S in Startup {
    parallel for k in 0..10 { break; }
}
"#,
            "E310",
        ),
        (
            "bad_callee.ecs",
            r#"
mut g: u32 = 0;
fn touch() { g += 1; }
system S in Startup {
    parallel for k in 0..10 { touch(); }
}
"#,
            "E315",
        ),
    ];
    for (file, code, expected_err) in bad_cases {
        fixture.write(file, code);
        let out = fixture.run(&["check", file]);
        assert!(!out.status.success(), "{file} should fail check");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected_err),
            "{file}: expected {expected_err}, got:\n{stderr}"
        );
    }
}

fn check_owner_trap(fixture: &Fixture, source: &str, code: &str) {
    fixture.write("map.ecs", source);
    stdout(fixture.run(&["build", "map.ecs", "--emit=llvm-ir", "-o", "map.ll"]));
    let ir = fixture.read("map.ll");
    assert_eq!(
        ir.contains("call void @recs_claims_check"),
        code == "N105",
        "{source}"
    );
    let output = fixture.run(&["run", "map.ecs", "-O3", "--ticks", "0"]);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && error.contains(code),
        "{source}\n{error}"
    );
}

#[test]
fn reverse_map_requires_one_immutable_owner_for_every_access() {
    let fixture = Fixture::new("reverse-map");
    let source = r#"
const END: u32 = 4294967295;
mut owners: Buffer<u32> = [];
mut others: Buffer<u32> = [];
mut dst: Buffer<u32> = [];
system Run in Startup {
    owners.push(0);
    owners.push(1);
    others.push(1);
    dst.push(0);
    let base = 0u32;
    let second = 1u32;
    parallel for k in 0..2 {
        let row = 0u32;
        if k == 0 {
            dst[if owners[base + row] == k { row } else { END }] = 1;
        } else {
            dst[if LOOKUP == k { row } else { END }] = 2;
        }
    }
}
"#;
    for (lookup, code) in [
        ("owners[base + row]", "N111"),
        ("others[base + row]", "N105"),
        ("owners[second + row]", "N105"),
        ("owners[base + k]", "N105"),
    ] {
        check_owner_trap(&fixture, &source.replace("LOOKUP", lookup), code);
    }
    let dense = source.replace("LOOKUP", "owners[base + row]");
    let overflow = dense
        .replace("let base = 0u32", "let base = END")
        .replace("let row = 0u32", "let row = 1u32");
    check_owner_trap(&fixture, &overflow, "N101");
    let mutable = dense.replace("const END: u32 = 4294967295", "mut END: u32 = 0");
    check_owner_trap(&fixture, &mutable, "N105");
}

#[test]
fn ranked_reverse_map_requires_identical_read_only_inputs() {
    let fixture = Fixture::new("ranked-map");
    let source = r#"
mut owners: Buffer<u32> = [];
mut offsets: Buffer<u32> = [];
mut masks: Buffer<u64> = [];
mut other: Buffer<u64> = [];
mut dst: Buffer<u32> = [];
system Run in Startup {
    owners.push(0);
    owners.push(1);
    offsets.push(0);
    masks.push(0);
    other.push(1);
    dst.push(0);
    let start = 3u32;
    let lower = 1u64;
    parallel for k in start..5 {
        let row = 0u32;
        if k == start {
            dst[if owners[offsets[row] + count_ones(masks[row] & lower)] == k-start { row } else { 4294967295u32 }] = 3;
        } else {
            dst[if owners[offsets[row] + count_ones(MAP[row] & lower)] == k-start { row } else { 4294967295u32 }] = 4;
        }
    }
}
"#;
    for (map, code) in [("masks", "N111"), ("other", "N105")] {
        check_owner_trap(&fixture, &source.replace("MAP", map), code);
    }
    let overflow = source
        .replace("MAP", "masks")
        .replace("offsets.push(0)", "offsets.push(4294967295)")
        .replace("masks.push(0)", "masks.push(1)");
    check_owner_trap(&fixture, &overflow, "N101");
}

#[test]
fn partitions_validate_membership_and_order_shared_rows() {
    let fixture = Fixture::new("partition");
    let source = r#"
mut rows: Buffer<[u32; 2]> = [];
mut ends: Buffer<u32> = [];
mut dst: Buffer<u32> = [];
fn peek() -> u32 { return dst[0]; }
fn change(row: &mut u32) { row = 128; }
fn sweep() {
    parallel for i in 0..rows.count partition(rows,ends,dst) {
        dst[rows[i][0]] = dst[rows[i][0]] * 3 + i;
    }
}
system Test in Startup {
    mut k: u32 = 0;
    while k < 128 {
        dst.push(0);
        rows.push([k,4294967295u32]);
        k += 1;
    }
    ends.push(128);
    while k < 256 {
        rows.push([255u32-k,4294967295u32]);
        k += 1;
    }
    ends.push(256);
    sweep();
    sweep();
    rows[128][0] = 0;
    rows[255][0] = 127;
    sweep();
    println("{dst[0]} {dst[127]}");
}
"#;
    fixture.write("graph.ecs", source);
    let output = stdout(fixture.run(&[
        "run",
        "graph.ecs",
        "-O3",
        "--ticks",
        "0",
        "--profile",
        "profile.json",
    ]));
    assert_eq!(output, "23078 46446\n");
    // Three sweeps, with one edit between the second and third.
    assert!(
        fixture
            .read("profile.json")
            .contains(r#""partition":{"builds":2,"#)
    );
    for (from, to, code) in [
        ("rows[255][0] = 127;", "", "N105"),
        (
            "rows[128][0] = 0;",
            "change(&mut rows[255][0]); sweep();",
            "N111",
        ),
        ("rows[128][0] = 0;", "ends[0] = 0; sweep();", "N111"),
        ("rows[128][0] = 0;", "dst.truncate(127); sweep();", "N111"),
        (
            "rows[128][0] = 0;",
            "rows.truncate(255); rows.push([128u32,0u32]); sweep();",
            "N111",
        ),
        (
            "rows[128][0] = 0;",
            "parallel for j in 0..rows.count { rows[j][0] = 128; } sweep();",
            "N111",
        ),
        ("dst[rows[i][0]] =", "dst[rows[i][1]] =", "N111"),
        ("rows[255][0] = 127;", "rows[255][0] = 128;", "N111"),
        ("ends.push(256)", "ends.push(255)", "N111"),
        ("dst[rows[i][0]] =", "dst[i] =", "E315"),
        ("* 3 + i", "* 3 + peek()", "E315"),
        (
            "dst[rows[i][0]] =",
            "rows[i][0] = i; dst[rows[i][0]] =",
            "E315",
        ),
    ] {
        fixture.write("bad.ecs", &source.replace(from, to));
        let out = fixture.run(&["run", "bad.ecs", "-O3", "--ticks", "0"]);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && error.contains(code),
            "{to}: {error}"
        );
    }
}

#[test]
fn virtual_window_retains_every_due_step() {
    let fixture = Fixture::new("virtual-deadlines");
    fixture.write(
        "game.ecs",
        r#"
use engine;
screen : Window {}
phase Fixed every 1ms after Update
mut steps: u32 = 0;
system Step in Fixed { steps += 1; }
system Draw after Fixed { println("{steps} {time.since(Fixed)}"); }
"#,
    );
    let out = stdout(fixture.run(&["run", "game.ecs", "--ticks", "2", "--tick-period", "5500us"]));
    assert_eq!(out, "5 500000ns\n11 0ns\n");
}

/// Run a scene against the shared libraries. Rows are `name value...`.
fn physique(name: &str, source: &str, ticks: &str) -> impl Fn(&str) -> Vec<f32> {
    let fixture = Fixture::new(name);
    let libs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scenes/libs");
    std::os::unix::fs::symlink(libs, fixture.0.join("libs")).unwrap();
    fixture.write(
        "recs.toml",
        "[dependencies]\nphysique = \"libs/physique/physique.ecs\"\npicking = \"libs/picking/picking.ecs\"\nnavigation = \"libs/navigation/navigation.ecs\"\ninteraction = \"libs/interaction/interaction.ecs\"\n",
    );
    fixture.write("game.ecs", source);
    let text = stdout(fixture.run(&[
        "run",
        "game.ecs",
        "--ticks",
        ticks,
        "--tick-period",
        "16666667ns",
    ]));
    move |key| {
        let row = text
            .lines()
            .find_map(|line| line.strip_prefix(key)?.strip_prefix(' '))
            .unwrap_or_else(|| panic!("no {key} in\n{text}"));
        row.split(' ').map(|v| v.parse().unwrap()).collect()
    }
}

fn near(actual: &[f32], expected: &[f32], tolerance: f32) {
    assert!(
        actual.len() == expected.len()
            && actual
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() <= tolerance),
        "{actual:?} is not {expected:?}"
    );
}

#[test]
fn capsules_and_cylinders_stack_and_come_to_rest() {
    let rows = physique(
        "shapes",
        r#"
use physique;
struct Tag(n: u32)
prefab Thing(at: Vec3, rot: Quat = Quat {}, c: Collider, n: u32) : Spatial {
    Tag: {n}
    position: at
    RigidBody: {position: at, rotation: rot}
    Collider: c
}
const LYING = Quat {0,0,0.70710677,0.70710677};
PhysicsBox(at: {0,-0.5,0}, size: {60,1,60}, kind: BodyType.Static) {}
Thing(at: {0,1.5,0}, c: capsule(0.3,1.8), n: 0) {}
Thing(at: {3,1.5,0}, rot: LYING, c: capsule(0.3,1.8), n: 1) {}
Thing(at: {6,1.5,0}, c: cylinder(0.5,1), n: 2) {}
Thing(at: {9,1.5,0}, rot: LYING, c: cylinder(0.5,1), n: 3) {}
Thing(at: {15,0.52,0}, c: cylinder(0.5,1), n: 4) {}
Thing(at: {15.1,1.55,0}, c: cylinder(0.5,1), n: 5) {}
Thing(at: {21,0.52,0}, c: cuboid({1,1,1}), n: 6) {}
Thing(at: {21.1,1.55,0}, c: cylinder(0.4,1), n: 7) {}
mut tick: u32 = 0;
system Report after Physics {
    tick += 1;
    if tick == 400 {
        for item: Tag, b: RigidBody { println("{item.n} {b.position.y} {length(b.velocity)+length(b.angular)}"); }
    }
}
"#,
        "401",
    );
    for (n, height) in [0.9, 0.3, 0.5, 0.5, 0.5, 1.5, 0.5, 1.5]
        .into_iter()
        .enumerate()
    {
        near(&rows(&n.to_string()), &[height, 0.], 0.004);
    }
}

#[test]
fn colliders_filter_attach_and_reach_targets() {
    let rows = physique(
        "drive",
        r#"
use physique;
use picking;
PhysicsBox(at: {0,-0.5,0}, size: {200,1,60}, kind: BodyType.Static) {}
shelf : PhysicsBox(at: {0,2,0}, size: {2,0.2,2}, kind: BodyType.Static) {}
box : PhysicsBox(at: {0,2.4,0}, size: {0.5,0.5,0.5}) {}
ghost : PhysicsBox(at: {0.7,3.6,0.7}, size: {0.4,0.4,0.4}) { mask: 2 }
rig : Spatial {
    position: {10,0,0} rotation: {0,90deg,0} scale: 2
    arm : Solid(size: {1,1,0.2}) { position: {1,0.5,0} }
}
cart : Spatial {
    position: {20,0,0}
    hull : Solid(size: {1,1,1}, kind: BodyType.Kinematic) { position: {0,0.5,0} }
}
pushed : PhysicsBox(at: {22,0.25,0}, size: {0.5,0.5,0.5}) {}
lift : PhysicsBox(at: {30,5,0}, size: {2,0.2,2}, kind: BodyType.Kinematic) { MoveTo: {position: {30,7,0}} }
Spatial { Pickable position: {40,1,0} RigidBody: {kind: BodyType.Static, position: {40,1,0}} Collider: capsule(0.5,2) }
Spatial { Pickable position: {40,1,5} RigidBody: {kind: BodyType.Static, position: {40,1,5}} Collider: cylinder(0.5,2) }
fn show(name: string, id: entity) {
    if let &b = id[RigidBody] { println("{name} {b.position.x} {b.position.y} {b.position.z}"); }
}
fn ray(name: string, o: Vec3, d: Vec3) {
    let h = raycast(o,d,100);
    println("{name} {h.distance} {h.normal.x} {h.normal.y} {h.normal.z}");
}
mut tick: u32 = 0;
system Drive in Physics before StepPhysics {
    tick += 1;
    if tick > 60 && tick <= 200 { if let c = cart[Transform3d] { c.position.x += 0.02; } }
}
phase Late after Physics
system Report in Late {
    if tick == 100 {
        show("held",box);
        show("ghost",ghost);
        show("arm",rig.arm);
        show("lift",lift);
        ray("capsule-side",{35,1.2,0.3},{1,0,0});
        ray("capsule-top",{40,9,0.3},{0,-1,0});
        ray("cylinder-top",{40.2,9,5.3},{0,-1,0});
        ray("capsule-miss",{35,2.1,0},{1,0,0});
        if let c = shelf[Collider] { c.enabled = false; }
    }
    if tick == 230 {
        show("fallen",box);
        show("cart",cart.hull);
        show("pushed",pushed);
        if let w = cart.hull[Transform3d] { println("local {w.position.x} {w.position.y}"); }
    }
}
"#,
        "231",
    );
    near(&rows("held"), &[0., 2.35, 0.], 0.01);
    assert!(rows("ghost")[1] < -5.);
    near(&rows("arm"), &[10., 1., -2.], 0.001);
    near(&rows("lift"), &[30., 7., 0.], 0.001);
    near(&rows("capsule-side"), &[4.6, -0.8, 0., 0.6], 0.001);
    near(&rows("capsule-top"), &[7.1, 0., 0.8, 0.6], 0.001);
    near(&rows("cylinder-top"), &[7., 0., 1., 0.], 0.001);
    assert_eq!(rows("capsule-miss")[0], 100.);
    near(&rows("fallen"), &[0., 0.25, 0.], 0.03);
    near(&rows("cart"), &[22.8, 0.5, 0.], 0.001);
    assert!(rows("pushed")[0] > 23.5);
    near(&rows("local"), &[0., 0.5], 0.);
}

#[test]
fn characters_climb_ride_jump_and_stop_at_walls() {
    let rows = physique(
        "walk",
        r#"
use physique;
PhysicsBox(at: {0,-0.5,0}, size: {200,1,90}, kind: BodyType.Static) {}
stairs : Character(at: {0,0.9,0}) {}
for i in 0..5 { PhysicsBox(at: {3+i*0.4,i*0.1+0.1,0}, size: {0.4,0.2*(i+1),2}, kind: BodyType.Static) {} }
PhysicsBox(at: {7,0.5,0}, size: {4.4,1,2}, kind: BodyType.Static) {}
wall : Character(at: {0,0.9,30}) {}
PhysicsBox(at: {3,2,30}, size: {0.05,4,8}, kind: BodyType.Static) {}
steep : Character(at: {0,0.9,20}) {}
PhysicsBox(at: {5,0,20}, size: {6,1,2}, kind: BodyType.Static) { orientation: {0,0,0.5,0.8660254} }
jumper : Character(at: {0,0.9,-10}) {}
rider : Character(at: {0,1.1,-20}) {}
PhysicsBox(at: {0,0.1,-20}, size: {3,0.2,3}, kind: BodyType.Kinematic) { linear_velocity: {1,0,0} }
fn walk(id: entity, v: Vec3) { if let c = id[CharacterController] { c.walk = v; } }
fn show(name: string, id: entity) {
    if let &b, &c = id[RigidBody, CharacterController] {
        println("{name} {b.position.x} {b.position.y-0.9} {if c.grounded { 1 } else { 0 }}");
    }
}
mut tick: u32 = 0;
system Drive in Physics before StepPhysics {
    tick += 1;
    walk(stairs,{4,0,0});
    walk(wall,{30,0,0});
    walk(steep,{2,0,0});
    if tick == 30 { if let c = jumper[CharacterController] { c.jump = 6; } }
}
phase Late after Physics
system Report in Late {
    if tick == 50 { show("air",jumper); }
    if tick == 100 { show("stairs",stairs); }
    if tick == 120 { show("landed",jumper); }
    if tick == 200 { show("wall",wall); show("steep",steep); show("rider",rider); }
}
"#,
        "201",
    );
    let air = rows("air");
    assert!(air[1] > 1. && air[2] == 0.);
    near(&rows("landed"), &[0., 0., 1.], 0.001);
    near(&rows("stairs"), &[6.667, 1., 1.], 0.01);
    near(&rows("wall"), &[2.675, 0., 1.], 0.01);
    assert!(rows("steep")[0] < 5. && rows("steep")[1] < 0.1);
    near(&rows("rider"), &[3.3, 0.2, 1.], 0.05);
}

#[test]
fn navigators_follow_areas_and_views_focus_the_aligned_item() {
    let rows = physique(
        "navigation",
        r#"
use engine;
use navigation;
use interaction;
// An L shape: the straight line to the goal leaves both areas.
Spatial {
    position: {100,0,0}
    Spatial { NavArea: {{10,2}} position: {5,0,0} }
    Spatial { NavArea: {{2,10}} position: {9,0,5} }
    guided : Spatial { Navigator: {goal: {9,9}, speed: 5} }
    direct : Spatial { Navigator: {goal: {9,9}, speed: 5, layers: 0} }
}
eye : Camera3d { FirstPerson }
ahead : Spatial { Interactable: {range: 3} position: {0.2,0,-2} }
Spatial { Interactable: {range: 3} position: {1,0,-1.5} }
Spatial { Interactable: {range: 3} position: {0,0,2} }
behind : Spatial { Interactable: {range: 6, enabled: false} position: {0,0,-1} }
mut tick: u32 = 0;
mut outside: u32 = 0;
system Report after Navigate after FocusInteraction {
    tick += 1;
    if let t = guided[Transform3d] {
        if t.position.z > 1.001 && t.position.x < 7.999 { outside += 1; }
    }
    if tick == 3 { println("ahead {if focus == ahead { 1 } else { 0 }}"); }
    if tick == 4 { if let look = eye[FirstPerson] { look.yaw = 1.5707964; } }
    if tick == 8 { println("none {if focus == nobody { 1 } else { 0 }}"); }
    if tick == 300 {
        if let &n, &t = guided[Navigator, Transform3d] {
            println("guided {t.position.x} {t.position.z} {n.walked} {outside}");
        }
        if let &n, &t = direct[Navigator, Transform3d] {
            println("direct {t.position.x} {t.position.z} {n.walked}");
        }
    }
}
"#,
        "301",
    );
    near(&rows("ahead"), &[1.], 0.);
    near(&rows("none"), &[1.], 0.);
    let guided = rows("guided");
    near(&guided[..2], &[9., 9.], 0.001);
    assert!(
        guided[2] > 13. && guided[2] < 18.1 && guided[3] == 0.,
        "{guided:?}"
    );
    near(&rows("direct"), &[9., 9., 12.728], 0.01);
}
