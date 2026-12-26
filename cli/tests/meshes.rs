#![cfg(target_os = "linux")]
//! A mesh renders like the entities it is made of, and `recs mesh` shows it.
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
mut n: u32 = 0;
system more {
    if n < 12 { spawn Thing { Turn position: {n as f32 - 6, 0, n as f32 * -0.5} }; n += 1; }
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
fn a_sheet_and_a_report_describe_each_mesh() {
    let fixture = fixture("mesh-sheet");
    let source = format!(
        "{SCENE}const SIZE: f32 = 0.4;\nmesh Lamp(const arms: u32 = 3) {{ Cylinder {{ scale: {{0.1, 2, 0.1}} }} \
         for i in 0..arms {{ Sphere {{ position: {{i as f32, 1, 0}} scale: SIZE }} }} }}\n\
         mesh Rack(const n: u32) {{ for i in 0..n {{ Cube {{ position: {{i as f32 * 2, 0, 0}} }} }} }}\n\
         Lamp {{}}\nmissing : Lamp {{ position: {{0, Lamp.size.y, 0}} }}\n"
    );
    fs::write(fixture.0.join("lamp.ecs"), source).unwrap();
    let report = recs(&fixture.0, &["mesh", "lamp.ecs"]);
    let text = String::from_utf8_lossy(&report.stdout).into_owned();
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );
    assert!(text.contains("Lamp: size 2.400 x 2.200 x 0.400"), "{text}");
    assert!(text.contains("most expensive parts: Sphere"), "{text}");
    assert!(text.contains("Rack: needs arguments"), "{text}");
    let unknown = recs(&fixture.0, &["mesh", "lamp.ecs", "Lump"]);
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("no mesh is named `Lump`"));

    let sheet = recs(
        &fixture.0,
        &["mesh", "lamp.ecs", "Rack(n: 3)", "-o", "sheet.png"],
    );
    if rendered(&sheet) {
        let image = pixels(&fs::read(fixture.0.join("sheet.png")).unwrap());
        assert_eq!(image.len(), 1360 * 250 * 3);
        let background = image[..3].to_vec();
        let drawn = image.chunks(3).filter(|p| **p != *background).count();
        assert!(drawn > 5_000, "{drawn} pixels drawn");
    }

    let state = recs(
        &fixture.0,
        &["run", "lamp.ecs", "-O1", "--ticks", "1", "--state", "Lamp"],
    );
    if rendered(&state) {
        let text = String::from_utf8_lossy(&state.stdout).into_owned();
        assert!(
            text.contains("position 0 2.2 0") && text.contains("total 2"),
            "{text}"
        );
    }
}

#[test]
fn a_mesh_argument_keeps_what_its_constants_read() {
    let fixture = fixture("mesh-argument");
    fs::write(
        fixture.0.join("rack.ecs"),
        "use engine;\nconst BASE: u32 = 2;\nconst COUNT: u32 = BASE * 2;\n\
         mesh Rack(const n: u32) { for i in 0..n { Cube { position: {i as f32 * 2, 0, 0} } } }\n",
    )
    .unwrap();
    let report = recs(&fixture.0, &["mesh", "rack.ecs", "Rack(n: COUNT)"]);
    let errors = String::from_utf8_lossy(&report.stderr);
    assert!(report.status.success(), "{errors}");
    let text = String::from_utf8_lossy(&report.stdout);
    assert!(text.contains("size 7.000 x 1.000 x 1.000"), "{text}");
}

#[test]
fn state_lists_the_entities_of_one_mesh() {
    let fixture = fixture("mesh-state");
    // Crate and Block are one box, like Cube. Post and Pole share a geometry.
    fs::write(
        fixture.0.join("main.ecs"),
        "use engine;
mesh Crate { Cube {} }
mesh Block { Cube {} }
mesh Post { Cylinder {} }
mesh Pole { Cylinder {} }
Cube {}
Crate { position: {1, 0, 0} }
Block { position: {2, 0, 0} }
Post { position: {3, 0, 0} }
Pole { position: {4, 0, 0} }
for i in 0..2 { Crate { position: {i as f32 + 5, 0, 0} } }
mut done = false;
system more { if !done { spawn Crate { position: {9, 0, 0} }; done = true; } }
",
    )
    .unwrap();
    let state = recs(
        &fixture.0,
        &["run", "main.ecs", "--ticks", "2", "--state", "Crate,Post"],
    );
    let errors = String::from_utf8_lossy(&state.stderr);
    assert!(state.status.success(), "{errors}");
    let text = String::from_utf8_lossy(&state.stdout);
    let (crates, posts) = text.split_once("Post:").expect("both meshes are printed");
    for x in [1, 5, 6, 9] {
        assert!(crates.contains(&format!("position {x} 0 0")), "{text}");
    }
    assert!(crates.contains("total 4"), "{text}");
    assert!(
        posts.contains("position 3 0 0") && posts.contains("total 1"),
        "{text}"
    );
}

/// The colors of an 8-bit PNG without interlacing, three bytes per pixel.
fn pixels(png: &[u8]) -> Vec<u8> {
    let number = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
    let (width, height, depth, kind) = (number(16), number(20), png[24], png[25]);
    assert_eq!(depth, 8);
    let size = match kind {
        2 => 3,
        6 => 4,
        _ => panic!("unexpected color type {kind}"),
    };
    let mut data = Vec::new();
    let mut at = 8;
    while at < png.len() {
        let length = number(at);
        if &png[at + 4..at + 8] == b"IDAT" {
            data.extend(&png[at + 8..at + 8 + length]);
        }
        at += length + 12;
    }
    let rows = inflate(&data[2..]);
    let stride = width * size;
    let mut out = vec![0u8; stride * height];
    for y in 0..height {
        let filter = rows[y * (stride + 1)];
        for x in 0..stride {
            let get = |ok: bool, back: usize| {
                if ok {
                    i32::from(out[y * stride + x - back])
                } else {
                    0
                }
            };
            let left = get(x >= size, size);
            let up = get(y > 0, stride);
            let corner = get(x >= size && y > 0, stride + size);
            let guess = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => (left + up) / 2,
                _ => {
                    let p = left + up - corner;
                    let (a, b, c) = ((p - left).abs(), (p - up).abs(), (p - corner).abs());
                    if a <= b && a <= c {
                        left
                    } else if b <= c {
                        up
                    } else {
                        corner
                    }
                }
            };
            out[y * stride + x] = rows[y * (stride + 1) + 1 + x].wrapping_add(guess as u8);
        }
    }
    out.chunks(size).flat_map(|p| [p[0], p[1], p[2]]).collect()
}

/// Decompress a DEFLATE stream.
fn inflate(data: &[u8]) -> Vec<u8> {
    struct Bits<'a>(&'a [u8], usize);
    impl Bits<'_> {
        fn take(&mut self, count: u32) -> usize {
            (0..count).fold(0, |value, i| {
                let bit = self.0[self.1 / 8] >> (self.1 % 8) & 1;
                self.1 += 1;
                value | usize::from(bit) << i
            })
        }
    }
    struct Code([usize; 16], Vec<usize>);
    impl Code {
        fn new(lengths: &[usize]) -> Self {
            let mut counts = [0; 16];
            lengths.iter().for_each(|&l| counts[l] += 1);
            counts[0] = 0;
            let mut symbols: Vec<usize> = (0..lengths.len()).filter(|&s| lengths[s] > 0).collect();
            symbols.sort_by_key(|&s| (lengths[s], s));
            Self(counts, symbols)
        }
        fn read(&self, bits: &mut Bits<'_>) -> usize {
            let (mut code, mut first, mut index) = (0, 0, 0);
            for &count in &self.0[1..] {
                code |= bits.take(1);
                if code < first + count {
                    return self.1[index + code - first];
                }
                index += count;
                first = (first + count) << 1;
                code <<= 1;
            }
            panic!("bad code");
        }
    }
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut bits = Bits(data, 0);
    let mut out: Vec<u8> = Vec::new();
    loop {
        let last = bits.take(1) == 1;
        let (literals, distances) = match bits.take(2) {
            0 => {
                let start = bits.1.div_ceil(8);
                let length = usize::from(u16::from_le_bytes([data[start], data[start + 1]]));
                out.extend(&data[start + 4..start + 4 + length]);
                bits.1 = (start + 4 + length) * 8;
                if last {
                    return out;
                }
                continue;
            }
            1 => {
                let mut lengths = vec![8; 288];
                lengths[144..256].fill(9);
                lengths[256..280].fill(7);
                (Code::new(&lengths), Code::new(&[5; 30]))
            }
            _ => {
                let (literals, distances) = (bits.take(5) + 257, bits.take(5) + 1);
                let mut lengths = vec![0; 19];
                for &slot in &ORDER[..bits.take(4) + 4] {
                    lengths[slot] = bits.take(3);
                }
                let code = Code::new(&lengths);
                let mut lengths = Vec::new();
                while lengths.len() < literals + distances {
                    match code.read(&mut bits) {
                        16 => {
                            let value = *lengths.last().unwrap();
                            lengths.extend(vec![value; bits.take(2) + 3]);
                        }
                        17 => lengths.extend(vec![0; bits.take(3) + 3]),
                        18 => lengths.extend(vec![0; bits.take(7) + 11]),
                        length => lengths.push(length),
                    }
                }
                (
                    Code::new(&lengths[..literals]),
                    Code::new(&lengths[literals..]),
                )
            }
        };
        loop {
            let symbol = literals.read(&mut bits);
            match symbol {
                0..256 => out.push(symbol as u8),
                256 => break,
                _ => {
                    let length = match symbol - 257 {
                        n @ 0..8 => n + 3,
                        28 => 258,
                        n => {
                            let extra = n / 4 - 1;
                            ((4 + n % 4) << extra) + 3 + bits.take(extra as u32)
                        }
                    };
                    let distance = match distances.read(&mut bits) {
                        n @ 0..4 => n + 1,
                        n => {
                            let extra = n / 2 - 1;
                            ((2 + n % 2) << extra) + 1 + bits.take(extra as u32)
                        }
                    };
                    for _ in 0..length {
                        out.push(out[out.len() - distance]);
                    }
                }
            }
        }
        if last {
            return out;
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
mut clicks: u32 = 0;
mut reach: f32 = 0;
Sign { Pickable on PointerClick(e) { clicks += 1; reach = e.distance; } }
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
            "clicks,reach",
        ],
    );
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "clicks = 1\nreach = 9.8\n"
    );
}
