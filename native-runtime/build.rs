//! Compiles the C runtime into the archives that `lib.rs` embeds.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
};

/// Includes that cross a folder of the runtime start here.
const RUNTIME: &str = "../src/native/runtime";

const MACHINE: [&str; 3] = ["--target=x86_64-pc-linux-gnu", "-march=x86-64-v3", "-fPIC"];

const FLAGS: [&str; 9] = [
    "-std=c11",
    "-O3",
    "-flto=thin",
    "-fvisibility=hidden",
    "-ffunction-sections",
    "-fdata-sections",
    "-fno-fast-math",
    "-fno-math-errno",
    "-ffp-contract=off",
];

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let runtime = Path::new(RUNTIME);
    println!("cargo:rerun-if-changed={}", runtime.display());
    core(runtime, &out);

    let audio = out.join("libaudio.a");
    if let Some(flags) = pkg_config(&["--cflags", "sdl3 >= 3.2"]) {
        let object = out.join("audio.o");
        compile(&runtime.join("audio/audio.c"), &object, &flags);
        let spatial = out.join("audio_spatial.o");
        compile(&runtime.join("audio/spatial.c"), &spatial, &flags);
        publish(&audio, &[object, spatial]);
    } else {
        fs::write(&audio, b"").unwrap();
        fs::write(native_library(&audio), b"").unwrap();
    }

    // Eight engine archives: bloom item layout, compact motion layout and
    // UI. Every other feature is runtime configuration in `eng_scene`.
    // A variant whose system libraries are missing stays empty.
    let graphics = pkg_config(&["--cflags", "sdl3 >= 3.2", "vulkan >= 1.3"]);
    let ui = pkg_config(&[
        "--cflags",
        "sdl3 >= 3.2",
        "vulkan >= 1.3",
        "pangocairo",
        "atk",
        "atk-bridge-2.0",
        "gdk-pixbuf-2.0",
        "gio-2.0",
    ]);
    thread::scope(|scope| {
        for variant in 0..8u8 {
            let out = &out;
            let flags = if variant & 4 != 0 { &ui } else { &graphics };
            scope.spawn(move || {
                let library = out.join(format!("libengine{variant}.a"));
                let Some(flags) = flags else {
                    empty_engine(out, variant);
                    return;
                };
                let object = out.join(format!("engine{variant}.o"));
                let args = [flags.as_slice(), &engine_layout(variant)].concat();
                compile(&runtime.join("engine/engine.c"), &object, &args);
                publish_engine(&library, &object);
            });
        }
    });
}

/// The units every program can use, whatever its engine.
fn core(runtime: &Path, out: &Path) {
    let units: [(&str, &str, &[String]); 12] = [
        ("core/core.c", "core.o", &[]),
        ("core/transition_unit.c", "edges.o", &[]),
        (
            "core/transition_unit.c",
            "tracked_edges.o",
            &["-DRECS_MIGRATING_CHANGES".into()],
        ),
        ("core/change_unit.c", "changes.o", &[]),
        ("core/batch_unit.c", "batches.o", &[]),
        ("core/profile.c", "profile.o", &[]),
        ("core/workers.c", "workers.o", &[]),
        ("meshes/query.c", "mesh_query.o", &[]),
        ("meshes/tools.c", "mesh_tools.o", &[]),
        ("core/texture.c", "texture.o", &[]),
        ("persist/toml.c", "persist_toml.o", &[]),
        ("persist/storage.c", "persist_storage.o", &[]),
    ];
    let objects = units.map(|(source, object, extra)| {
        let object = out.join(object);
        compile(&runtime.join(source), &object, extra);
        object
    });
    publish(&out.join("librecs.a"), &objects);
}

/// A variant that this compiler cannot link.
fn empty_engine(out: &Path, variant: u8) {
    let library = out.join(format!("libengine{variant}.a"));
    fs::write(&library, b"").unwrap();
    fs::write(native_library(&library), b"").unwrap();
    fs::write(library.with_extension("hot.bc"), b"").unwrap();
}

fn pkg_config(args: &[&str]) -> Option<Vec<String>> {
    let output = Command::new("pkg-config").args(args).output().ok()?;
    if !output.status.success() {
        println!(
            "cargo:warning=engine variant unavailable: pkg-config {}",
            args[1..].join(" ")
        );
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect(),
    )
}

fn compile(source: &Path, object: &Path, extra: &[String]) {
    let status = Command::new("clang")
        .args(MACHINE)
        .args(FLAGS)
        .args(["-I", RUNTIME])
        .args(extra)
        .arg("-c")
        .arg(source)
        .arg("-o")
        .arg(object)
        .status()
        .expect("cannot start clang to build the RECS runtime");
    assert!(
        status.success(),
        "RECS runtime compilation failed: {}",
        source.display()
    );
}

fn archive(library: &Path, objects: &[PathBuf]) {
    let _ = fs::remove_file(library);
    let status = Command::new("llvm-ar")
        .arg("rcsD")
        .arg(library)
        .args(objects)
        .status()
        .expect("cannot start llvm-ar");
    assert!(status.success(), "RECS runtime archive creation failed");
}

/// Loops over entities that run every frame. Fast builds still optimize them
/// with the constants of the scene.
const HOT: [&str; 5] = [
    "eng_move_branches",
    "eng_place_locals",
    "eng_glide_local",
    "eng_add_row",
    "eng_cull_geometry",
];

/// Split an engine object: the hot functions stay bitcode, the rest becomes
/// machine code. Both halves name the symbols they share.
fn publish_engine(library: &Path, object: &Path) {
    archive(library, &[object.to_owned()]);
    let extract = |output: &Path, delete: bool| {
        let status = Command::new("llvm-extract")
            .args(delete.then_some("--delete"))
            .args(HOT.map(|name| format!("--func={name}")))
            .arg(object)
            .arg("-o")
            .arg(output)
            .status()
            .expect("cannot start llvm-extract");
        assert!(
            status.success(),
            "the hot engine functions have changed names"
        );
    };
    extract(&library.with_extension("hot.bc"), false);
    let rest = object.with_extension("rest.o");
    extract(&rest, true);
    publish_native(library, &[rest]);
}

/// Archive bitcode for whole-program builds, and the machine code of the same
/// objects for fast builds.
fn publish(library: &Path, objects: &[PathBuf]) {
    archive(library, objects);
    publish_native(library, objects);
}

fn publish_native(library: &Path, objects: &[PathBuf]) {
    let native: Vec<_> = objects
        .iter()
        .map(|object| object.with_extension("native.o"))
        .collect();
    thread::scope(|scope| {
        for (object, native) in objects.iter().zip(&native) {
            scope.spawn(move || {
                let status = Command::new("clang")
                    .args(MACHINE)
                    .args(["-O3", "-ffunction-sections", "-fdata-sections"])
                    .args(["-x", "ir", "-c"])
                    .arg(object)
                    .arg("-o")
                    .arg(native)
                    .status()
                    .expect("cannot start clang to build the RECS runtime");
                assert!(status.success(), "RECS runtime code generation failed");
            });
        }
    });
    archive(&native_library(library), &native);
}

fn native_library(library: &Path) -> PathBuf {
    library.with_extension("native.a")
}

/// The layouts that select one variant of `engine/engine.c`. Bit 0 selects the
/// bloom item layout, bit 1 the compact motion layout and bit 2 the UI.
fn engine_layout(variant: u8) -> [String; 3] {
    [
        format!("-DENG_BLOOM_LAYOUT={}", variant & 1),
        format!("-DENG_COMPACT={}", (variant >> 1) & 1),
        format!("-DENG_UI={}", (variant >> 2) & 1),
    ]
}
