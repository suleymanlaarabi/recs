#![cfg(target_os = "linux")]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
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

fn stdout(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn diagnostic_runs_preserve_output_and_count_only_visited_rows() {
    let path = std::env::temp_dir().join(format!("recs-diagnostics-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::write(
        fixture.0.join("game.ecs"),
        r#"
struct Number(value: u32)
tag Missing()
first { Number: {5} }
second { Number: {5} }
event Burst(value: u32)
fn show(n: u32) { println("{n}"); }
system Scan {
    for number: Number { show(number.value); break; }
    for Missing { println("unexpected"); }
    emit Burst {1};
    emit Burst {2};
}
on Burst(e) as First after Scan { println("first {e.value}"); }
on Burst(e) as Second after First { println("second {e.value}"); }
"#,
    )
    .unwrap();
    let base = ["run", "game.ecs", "-O3", "--ticks", "1"];
    let normal = stdout(fixture.run(&base));
    assert_eq!(normal, b"5\nfirst 1\nfirst 2\nsecond 1\nsecond 2\n");
    for destination in ["profile.json", "again.json"] {
        let mut arguments = base.to_vec();
        arguments.extend(["--profile", destination]);
        assert_eq!(stdout(fixture.run(&arguments)), normal);
        assert_eq!(stdout(fixture.run(&base)), normal);
        let report = fixture.read(destination);
        assert!(report.contains(r#""kind":"function","source":"#));
        assert!(report.contains(r#""caller":{"file":"game.ecs""#));
        assert!(report.contains(r#""declaration":"show"},"call_site":"#));
        let warmup = report.split_once("\"warmup\":").unwrap().1;
        let counts = warmup.split_once(",\"series\":").unwrap().0;
        assert!(counts.contains("\"candidate_rows\":1"), "{counts}");
        assert!(counts.contains("\"yielded_rows\":1"), "{counts}");
        assert!(counts.contains("\"published_events\":2"), "{counts}");
        assert!(counts.contains("\"event_deliveries\":4"), "{counts}");
    }
    for destination in ["explain.json", "explained-again.json"] {
        stdout(fixture.run(&[
            "build",
            "game.ecs",
            "-O3",
            "--explain",
            destination,
            "-o",
            "game",
        ]));
        let explain = fixture.read(destination);
        assert!(explain.contains("\"declaration\":\"Scan\""), "{explain}");
        assert!(explain.contains("\"parallel\":["), "{explain}");
    }
    stdout(fixture.run(&["build", "game.ecs", "--emit=llvm-ir", "-o", "game.ll"]));
    assert!(!fixture.read("game.ll").contains("recs_profile_"));
    assert_eq!(
        fixture
            .run(&["build", "game.ecs", "--profile", "wrong.json"])
            .status
            .code(),
        Some(2)
    );
    assert!(
        !fixture
            .run(&["run", "game.ecs", "--ticks", "1", "--profile", "game.ecs",])
            .status
            .success()
    );
}

#[test]
fn persistent_contacts_survive_sleep_and_row_changes_until_separation() {
    let path = std::env::temp_dir().join(format!("recs-contacts-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::create_dir(fixture.0.join("game")).unwrap();
    std::os::unix::fs::symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/libs"),
        fixture.0.join("libs"),
    )
    .unwrap();
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/physique/physique.ecs";
tag Charge()
sensor : Spatial { position: {10,0,0} RigidBody: {kind: BodyType.Static} Collider: {half: {1,1,1}, sensor: true} }
probe : Spatial { position: {9.9,0,0} RigidBody: {kind: BodyType.Kinematic} Collider: sphere(0.5) }
ground : Spatial { position: {0,-0.5,0} RigidBody: {kind: BodyType.Static} Collider: {half: {5,0.5,5}} }
ball : Spatial { Charge position: {0,0.499,0} RigidBody Collider: sphere(0.5) }
resource Var(step: u32 = 0, stays: u32 = 0)
system Drive in Physics before BeginPhysics {
    Var.step += 1;
    if Var.step == 2 { if let b = probe[Transform3d] { b.position.x = 10.1; } }
    if Var.step == 5 { sensor.despawn(); }
    if Var.step == 90 { if let b = ball[Motion] { b.velocity.y = -5; } }
    if Var.step == 100 { if let b = ball[Transform3d] { b.position.y = 3; } }
    if Var.step == 110 { if let b = ball[Transform3d] { b.position.y = 0.499; } }
    if Var.step == 120 { ball.despawn(); }
}
on CollisionStarted(hit) as AllStarts in Physics after EndPhysics { println("all {Var.step}"); }
on CollisionStarted(charge: Charge, other: RigidBody) as Start in Physics after AllStarts {
    if charge == ball && other == ground { println("start {Var.step}"); }
}
on CollisionStayed(hit, charge: Charge, other: RigidBody) as Stay in Physics after Start {
    Var.stays += 1;
    if hit.speed > 3 { println("fast {Var.step}"); }
    if Var.step >= 70 && Var.step < 90 { println("asleep"); }
}
on CollisionEnded(hit) as EndContact in Physics after Stay { println("end {Var.step}"); }
system Report in Shutdown { println("stays {Var.stays}"); }
"#,
    )
    .unwrap();
    let output = stdout(fixture.run(&[
        "run",
        "game/main.ecs",
        "--ticks",
        "120",
        "--tick-period",
        "16666667ns",
    ]));
    assert_eq!(
        output,
        b"all 1\nall 1\nstart 1\nend 5\nfast 90\nend 100\nall 110\nstart 110\nend 120\nstays 78\n"
    );
}

#[test]
fn sliding_box_refreshes_corner_offsets_and_depth() {
    let path = std::env::temp_dir().join(format!("recs-slide-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::create_dir(fixture.0.join("game")).unwrap();
    std::os::unix::fs::symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/libs"),
        fixture.0.join("libs"),
    )
    .unwrap();
    fs::write(fixture.0.join("game/main.ecs"), r#"
use "../libs/physique/physique.ecs";
floorBody : Spatial { position: {0,-0.5,0} RigidBody: {kind: BodyType.Static} Collider: {half: {5,0.5,5}, sensor: true} }
slider : Spatial { position: {0,0.499,0} RigidBody: {kind: BodyType.Kinematic} Motion: {velocity: {0.5,-0.25,0}} Collider: {half: {0.5,0.5,0.5}} }
resource Var(frames: u32 = 0)
system CheckContacts in Physics after EndPhysics {
    let m = Solver.manifolds[0];
    let dt = Var.frames as f32 * time.step.seconds() as f32;
    if m.count == 4 && abs(m.points[0].depth - (0.001 + dt * 0.25)) < 0.00001
        && abs(m.points[0].p.x - (-0.5 + dt * 0.5)) < 0.00001 { println("ok"); }
    Var.frames += 1;
}
"#).unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "--ticks",
            "3",
            "--tick-period",
            "16666667ns",
            "--profile",
            "profile.json"
        ])),
        b"ok\nok\nok\n"
    );
    assert!(
        fixture
            .read("profile.json")
            .contains(r#""declaration":"phyRefreshFace""#)
    );
}

fn physics_fixture(name: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("recs-{name}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::create_dir(fixture.0.join("game")).unwrap();
    std::os::unix::fs::symlink(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/libs"),
        fixture.0.join("libs"),
    )
    .unwrap();
    fixture
}

#[test]
fn picking_shares_physics_leaves_and_tracks_removals() {
    let fixture = physics_fixture("test-picking");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/physique/physique.ecs";
use "../libs/picking/picking.ecs";
ball : PhysicsBall(at: {0,0,-6}, radius: 1, kind: BodyType.Static) { Pickable }
nearBox : Cube { Pickable position: {0,0,-2} RenderLayers: {2} }
for i in 0..30 { Cube { Pickable position: {i as f32 + 3,0,-2} } }
resource Var(frame: u32 = 0)
fn leaves(tree: u32) -> u32 {
    mut found: u32 = 0;
    for node in 0..SpatialIndex.tree.count {
        if SpatialIndex.tree[node].count > 0 { continue; }
        mut top = node;
        while SpatialIndex.tree[top].parent != PHY_END { top = SpatialIndex.tree[top].parent; }
        if top == SpatialIndex.roots[tree] { found += 1; }
    }
    return found;
}
system Check {
    Var.frame += 1;
    let h = raycast(Vec3 {},Vec3 {0,0,-2},20);
    let far = raycastLayers(Vec3 {},Vec3 {0,0,-1},0,20,1);
    println("{Var.frame} {leaves(PICK_TREE)} {leaves(BODY_TREE)} {h.target == nearBox} {h.distance} {far.target == ball} {far.distance} {h.normal.z}");
    if Var.frame == 1 { nearBox.remove(Pickable); }
    if Var.frame == 2 { nearBox.add(Pickable); }
    if Var.frame == 3 {
        if let t = nearBox[Transform3d] { t.position.x = 9; }
        ball.remove(RigidBody);
    }
    if Var.frame == 4 { ball.despawn(); }
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "-O3",
            "--ticks",
            "5",
            "--tick-period",
            "17ms",
        ])),
        b"1 32 0 true 1.5 true 5 1\n2 30 1 false 5 true 5 1\n3 31 1 true 1.5 true 5 1\n4 32 0 false 5 true 5 1\n5 31 0 false 20 false 20 0\n"
    );
}

#[test]
fn picking_viewport_click_drag_and_focus_loss() {
    let fixture = physics_fixture("pointertest-picking");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/picking/picking.ecs";
targetBox : Cube {
    Pickable
    position: {0,0,-5}
    on PointerClick(e) { println("clicked {e.distance}"); }
}
resource Var(entered: u32 = 0, left: u32 = 0, downs: u32 = 0, ups: u32 = 0, starts: u32 = 0, drags: u32 = 0, ends: u32 = 0, cancels: u32 = 0)
on PointerEnter(e) { Var.entered += 1; }
on PointerLeave(e) { Var.left += 1; }
on PointerDown(e) { Var.downs += 1; }
on PointerUp(e) { Var.ups += 1; }
on PointerDragStart(e) { Var.starts += 1; }
on PointerDrag(e) { Var.drags += 1; }
on PointerDragEnd(e) { Var.ends += 1; }
on PointerCancel(e) { Var.cancels += 1; }
system Check in Picking after IndexPicks {
    let center = Vec2 {600,200};
    let size = WindowSize {400,200,800,400};
    let view = View {x: 0.5,width: 0.5};
    let h = pointerRay(center,size,view,Transform3d {},Camera3d {});
    let miss = pointerRay(Vec2 {100,200},size,view,Transform3d {},Camera3d {});
    mut s = PointerState {RayHit {noPick,0},noPick,RayHit {noPick,0},noPick};
    pointerStep(noPick,noPick,h,center,false,true,1,true,&mut s);
    pointerStep(noPick,noPick,h,center,false,true,1,false,&mut s);
    pointerStep(noPick,noPick,miss,Vec2 {},true,true,0,true,&mut s);
    pointerStep(noPick,noPick,h,center,false,true,1,false,&mut s);
    pointerStep(noPick,noPick,miss,center,false,false,0,false,&mut s);
}
system Report in Shutdown {
    println("{Var.entered} {Var.left} {Var.downs} {Var.ups} {Var.starts} {Var.drags} {Var.ends} {Var.cancels}");
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "-O3",
            "--ticks",
            "1",
            "--tick-period",
            "17ms",
        ])),
        b"clicked 4.5\n2 2 3 2 1 1 1 1\n"
    );
}

#[test]
fn prefab_pointer_handlers_restore_each_instances_paint() {
    let fixture = physics_fixture("prefab-paint");
    fs::write(
        fixture.0.join("game/main.ecs"),
        r#"
use "../libs/picking/picking.ecs";
prefab Brick(at: Vec3, paint: Color = #110000) : Cube {
    Pickable
    position: at
    color: paint
    on PointerClick(e) { println("{self} {e.target}"); }
    on PointerEnter(e) {
        if let color = e.target[Color] { color = Color {255,255,255}; }
    }
    on PointerLeave(e) {
        if let color = e.target[Color] { color = paint; }
    }
}
first : Brick(at: {}) {}
resource Var(second: entity = noPick, frame: u32 = 0)
system Create in Startup {
    let tint = Color {34,0,0};
    Var.second = spawn Brick(at: {1,0,0}, paint: tint) {};
}
system Check in Picking {
    if Var.frame == 0 {
        emit PointerClick {first,noPick,noPick,Vec2 {},1,Vec3 {},Vec3 {},0};
        emit PointerEnter {first,noPick,noPick,Vec2 {},0,Vec3 {},Vec3 {},0};
        emit PointerEnter {Var.second,noPick,noPick,Vec2 {},0,Vec3 {},Vec3 {},0};
    } else {
        if let a = first[Color] { println("{a.r}"); }
        if let b = Var.second[Color] { println("{b.r}"); }
        emit PointerLeave {Var.second,noPick,noPick,Vec2 {},0,Vec3 {},Vec3 {},0};
        emit PointerLeave {first,noPick,noPick,Vec2 {},0,Vec3 {},Vec3 {},0};
    }
    Var.frame += 1;
}
"#,
    )
    .unwrap();
    assert_eq!(
        stdout(fixture.run(&[
            "run",
            "game/main.ecs",
            "-O3",
            "--ticks",
            "3",
            "--tick-period",
            "17ms",
        ])),
        b"4294967296 4294967296\n255\n255\n17\n34\n"
    );
}

#[test]
fn builds_are_reproducible_and_keep_no_cache() {
    let path = std::env::temp_dir().join(format!("recs-rebuild-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    // Mono 16-bit PCM at 48 kHz.
    let clip = |sample: i16| {
        let mut wav = b"RIFF\x2c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend(48_000u32.to_le_bytes());
        wav.extend(96_000u32.to_le_bytes());
        wav.extend(b"\x02\0\x10\0data\x08\0\0\0");
        wav.extend([sample; 4].iter().flat_map(|s| s.to_le_bytes()));
        fs::write(fixture.0.join("tone.wav"), wav).unwrap();
    };
    fs::write(
        fixture.0.join("game.ecs"),
        "use engine;\nsystem Start in Startup { emit PlaySound {\"tone.wav\"}; }\n",
    )
    .unwrap();
    let build = || {
        stdout(fixture.run(&["build", "game.ecs", "-o", "game"]));
        fs::read(fixture.0.join("game")).unwrap()
    };
    clip(1);
    let first = build();
    assert!(first == build());
    clip(2);
    assert!(first != build());
    stdout(fixture.run(&["run", "game.ecs", "--ticks", "1"]));
    assert!(!fixture.0.join("cache").exists());
}

/// The smallest character the checker accepts: one triangle per level of detail.
fn tiny_character() -> Vec<u8> {
    let mut words = vec![0u32; 396];
    words[0] = u32::from_le_bytes(*b"RCHR");
    // Version, atlas side, mip levels, vertices, indices, texture bytes.
    words[1..7].copy_from_slice(&[6, 4, 1, 12, 12, 16]);
    words[12..15].fill(1f32.to_bits());
    words[288] = 27f32.to_bits();
    words[289] = 1f32.to_bits();
    words[292..368].fill(0.1f32.to_bits());
    for level in 0..4 {
        let first = 3 * level as u32;
        words[376 + 4 * level..380 + 4 * level].copy_from_slice(&[first, first, 3, 0]);
        words[392 + level] = 3;
    }
    let mut bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    // Skin with a contour, bound to the first bone.
    let mut vertex = [0u8; 28];
    vertex[6] = 4;
    vertex[20] = 255;
    bytes.extend(vertex.repeat(12));
    bytes.extend([0u32, 1, 2].repeat(4).iter().flat_map(|i| i.to_le_bytes()));
    bytes.extend([0; 16]);
    bytes
}

#[test]
fn avatars_build_at_every_optimization_level() {
    let path = std::env::temp_dir().join(format!("recs-avatar-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let fixture = Fixture(path);
    fs::write(fixture.0.join("hero.rchar"), tiny_character()).unwrap();
    fs::write(
        fixture.0.join("game.ecs"),
        "use engine;\nwindow : Window { size: {64, 64} (View, camera) }\ncamera : Camera3d { position: {0, 1, 3} }\n\
         sun : DirectionalLight { shadows: true }\nhero : Spatial { Avatar: {\"hero.rchar\"} }\n",
    )
    .unwrap();
    std::thread::scope(|scope| {
        for level in ["-O0", "-O1", "-O3"] {
            let fixture = &fixture;
            scope.spawn(move || {
                let output = format!("game{level}");
                stdout(fixture.run(&["build", "game.ecs", level, "-o", &output]));
            });
        }
    });
}
