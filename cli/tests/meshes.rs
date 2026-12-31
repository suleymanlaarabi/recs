#![cfg(target_os = "linux")]
//! A mesh renders like the entities it is made of, and `recs mesh` shows it.
mod png;
use png::pixels;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture(name: &str) -> Fixture {
    let path = std::env::temp_dir().join(format!("recs-{name}-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    Fixture(path)
}

fn recs(folder: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recs"))
        .args(arguments)
        .current_dir(folder)
        .output()
        .unwrap()
}

/// Skip on machines that cannot render.
fn rendered(output: &Output) -> bool {
    let errors = String::from_utf8_lossy(&output.stderr);
    if errors.contains("Vulkan") || errors.contains("SDL 3.4") {
        eprintln!("skipped without a GPU or SDL 3.4: {errors}");
        return false;
    }
    assert!(output.status.success(), "{errors}");
    true
}

const SCENE: &str = "
use engine;
window : Window { size: {480, 270} clear: #202428 Camera3d { position: {0, 3, 8} look_at: {0, 0.6, 0} } }
DirectionalLight { rotation: {-50deg, 30deg, 0} shadows: true }
Cube { position: {0, -0.05, 0} scale: {30, 0.1, 30} color: #607060 }
";
const PARTS: &str = "
    Cube { position: {0.6, 0.5, 0} rotation: {0, 30deg, 0} scale: {0.8, 1, 0.6} color: #aa4433 }
    Cylinder { position: {-0.6, 0.5, 0} scale: {0.5, 1, 0.5} color: #ddcc55 }
    Sphere { position: {0, 1.4, 0} scale: {0.7, 0.5, 0.7} color: #33aa66 }
    Cone { position: {-0.6, 1.3, 0} scale: 0.6 color: #3366aa }
";
const PLACED: &str = "
Thing { position: {-3, 0, 0} }
Thing { position: {3, 0, -1} rotation: {0, 45deg, 0} scale: 1.3 }
for i in 0..6 { for j in 0..3 { Thing { position: {i as f32 * 2 - 5, 0, j as f32 * -2 - 3} } } }
prefab Pair : Spatial { Thing { position: {-0.7, 0, 0} scale: 0.6 } Thing { position: {0.7, 0, 0} scale: 0.6 } }
Pair { position: {0, 0, 2} }
";
const SPAWNED: &str = "
tag Turn() query turns(t: Transform3d, Turn)
resource Var(n: u32 = 0)
system more {
    if Var.n < 12 { spawn Thing { Turn position: {Var.n as f32 - 6, 0, Var.n as f32 * -0.5} }; Var.n += 1; }
    for &mut t in turns { t.rotation = rotation_euler(0, t.position.x, 0); }
}
";

#[test]
fn a_mesh_renders_like_its_parts() {
    let fixture = fixture("mesh-render");
    for (name, body) in [("placed", PLACED), ("spawned", SPAWNED)] {
        let mut images = Vec::new();
        for (kind, thing) in [
            ("mesh", format!("mesh Thing {{{PARTS}}}")),
            ("entities", format!("prefab Thing : Spatial {{{PARTS}}}")),
        ] {
            let file = format!("{name}-{kind}.ecs");
            fs::write(fixture.0.join(&file), format!("{SCENE}{thing}{body}")).unwrap();
            for level in ["-O0", "-O3"] {
                let shot = format!("{name}-{kind}{level}.png");
                let output = recs(
                    &fixture.0,
                    &["run", &file, level, "--ticks", "16", "--screenshot", &shot],
                );
                if !rendered(&output) {
                    return;
                }
                images.push(pixels(&fs::read(fixture.0.join(shot)).unwrap()));
            }
        }
        let entities = &images[3];
        // The scene shows the red box of the parts.
        let red = entities
            .chunks(3)
            .filter(|p| p[0] > 90 && p[1] < 80 && p[2] < 80);
        assert!(red.count() > 300, "{name}: the parts are out of view");
        for image in &images[..3] {
            let far = image
                .chunks(3)
                .zip(entities.chunks(3))
                .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 40));
            let far = far.count();
            assert!(far < 480 * 270 / 200, "{name}: {far} pixels differ");
        }
    }
}

#[test]
fn a_mesh_is_clicked_where_it_is_drawn() {
    let folder = fixture("mesh-pick");
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scenes/libs");
    std::os::unix::fs::symlink(libraries.canonicalize().unwrap(), folder.0.join("libs")).unwrap();
    fs::write(
        folder.0.join("main.ecs"),
        "use engine;
use \"./libs/picking/picking.ecs\";
mesh Sign { Cube { position: {0, 3, 0} scale: {2, 1, 0.2} } Cube { position: {0, 3.3, 0} scale: {1, 0.2, 0.4} } }
camera : Camera3d { position: {0, 3, 10} look_at: {0, 3, 0} }
screen : Window { size: {400, 300} (View, camera) }
resource Var(clicks: u32 = 0, reach: f32 = 0)
Sign { Pickable on PointerClick(e) { Var.clicks += 1; Var.reach = e.distance; } }
",
    )
    .unwrap();
    // The second click is on the pivot, where nothing is drawn.
    let output = recs(
        &folder.0,
        &[
            "run",
            "main.ecs",
            "--ticks",
            "20",
            "--input",
            "4:MouseLeft@200,150 10:MouseLeft@200,228",
            "--state",
            "Var.clicks,Var.reach",
        ],
    );
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "Var.clicks = 1\nVar.reach = 9.8\n"
    );
}
