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
