#![cfg(target_os = "linux")]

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
            .output()
            .unwrap()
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
resource Var(amount: u32 = 32)
system Trap in Startup {
    let x: u32 = 1u32 << Var.amount;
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
fn parallel_for_direct_indirect_conflict_and_compile_errors() {
    let fixture = Fixture::new("parallel-for");
    fixture.write(
        "game.ecs",
        r#"
struct Pair(a: u32, b: u32, impulse: f32)
resource Var(srcA: Buffer<f32x8> = [], srcB: Buffer<f32x8> = [], dst: Buffer<f32x8> = [], vel: Buffer<f32> = [], pairs: Buffer<Pair> = [])

fn apply_pair(a: &mut f32, b: &mut f32, delta: f32) {
    a -= delta;
    b += delta;
}

system Run in Startup {
    mut i: u32 = 0;
    while i < 256 {
        let f = i as f32;
        Var.srcA.push(f32x8(f));
        Var.srcB.push(f32x8(1));
        Var.dst.push(f32x8(0));
        Var.vel.push(0);
        Var.vel.push(0);
        Var.pairs.push(Pair {i * 2, i * 2 + 1, 0.5});
        i += 1;
    }

    // 1. Direct indexed writes with outer local capture (zero claim overhead).
    let scale = f32x8(3);
    parallel for k in 0..256 {
        Var.dst[k] = fma(Var.srcA[k], scale, Var.srcB[k]);
    }

    // 2. Indirect disjoint writes across multiple waves (graph coloring pattern).
    mut substep: u32 = 0;
    while substep < 4 {
        let factor: f32 = 2;
        parallel for k in 0..256 {
            let p = Var.pairs[k];
            apply_pair(&mut Var.vel[p.a], &mut Var.vel[p.b], p.impulse * factor);
        }
        substep += 1;
    }

    mut ok = true;
    i = 0;
    while i < 256 {
        let expected = (i as f32) * 3 + 1;
        if Var.dst[i][0] != expected || Var.dst[i][7] != expected { ok = false; }
        if Var.vel[i * 2] != -4 || Var.vel[i * 2 + 1] != 4 { ok = false; }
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
resource Var(vel: Buffer<f32> = [], pairs: Buffer<Pair> = [])

system Run in Startup {
    mut i: u32 = 0;
    while i < 64 {
        Var.vel.push(0);
        // Every iteration writes index 5 -> guaranteed conflict!
        Var.pairs.push(Pair {5, i});
        i += 1;
    }
    parallel for k in 0..64 {
        let p = Var.pairs[k];
        Var.vel[p.a] += 1;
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
resource Var(g: u32 = 0)
system S in Startup {
    parallel for k in 0..10 { Var.g += 1; }
}
"#,
            "E315",
        ),
        (
            "bad_push.ecs",
            r#"
resource Var(b: Buffer<u32> = [])
system S in Startup {
    parallel for k in 0..10 { Var.b.push(k); }
}
"#,
            "E315",
        ),
        (
            "bad_break.ecs",
            r#"
resource Var(b: Buffer<u32> = [])
system S in Startup {
    parallel for k in 0..10 { break; }
}
"#,
            "E310",
        ),
        (
            "bad_callee.ecs",
            r#"
resource Var(g: u32 = 0)
fn touch() { Var.g += 1; }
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

/// Run a scene against the shared libraries. Rows are `name value...`.
fn physique(name: &str, source: &str, ticks: &str) -> impl Fn(&str) -> Vec<f32> {
    let fixture = Fixture::new(name);
    let libs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../scenes/libs");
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
resource Var(tick: u32 = 0)
system Report after Physics {
    Var.tick += 1;
    if Var.tick == 400 {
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
resource Var(tick: u32 = 0)
system Drive in Physics before StepPhysics {
    Var.tick += 1;
    if Var.tick > 60 && Var.tick <= 200 { if let c = cart[Transform3d] { c.position.x += 0.02; } }
}
phase Late after Physics
system Report in Late {
    if Var.tick == 100 {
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
    if Var.tick == 230 {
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
resource Var(tick: u32 = 0)
system Drive in Physics before StepPhysics {
    Var.tick += 1;
    walk(stairs,{4,0,0});
    walk(wall,{30,0,0});
    walk(steep,{2,0,0});
    if Var.tick == 30 { if let c = jumper[CharacterController] { c.jump = 6; } }
}
phase Late after Physics
system Report in Late {
    if Var.tick == 50 { show("air",jumper); }
    if Var.tick == 100 { show("stairs",stairs); }
    if Var.tick == 120 { show("landed",jumper); }
    if Var.tick == 200 { show("wall",wall); show("steep",steep); show("rider",rider); }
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
