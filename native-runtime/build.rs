use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
};

const FLAGS: [&str; 12] = [
    "--target=x86_64-pc-linux-gnu",
    "-march=x86-64-v3",
    "-std=c11",
    "-O3",
    "-flto=thin",
    "-fPIC",
    "-fvisibility=hidden",
    "-ffunction-sections",
    "-fdata-sections",
    "-fno-fast-math",
    "-fno-math-errno",
    "-ffp-contract=off",
];

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let runtime = PathBuf::from("../src/native/runtime");
    println!("cargo:rerun-if-changed={}", runtime.display());
    compile(&runtime.join("core.c"), &out.join("core.o"), &[]);
    compile(&runtime.join("tween_unit.c"), &out.join("tween.o"), &[]);
    compile(
        &runtime.join("transition_unit.c"),
        &out.join("edges.o"),
        &[],
    );
    compile(
        &runtime.join("transition_unit.c"),
        &out.join("tracked_edges.o"),
        &["-DRECS_MIGRATING_CHANGES".into()],
    );
    compile(&runtime.join("change_unit.c"), &out.join("changes.o"), &[]);
    compile(&runtime.join("batch_unit.c"), &out.join("batches.o"), &[]);
    compile(&runtime.join("profile.c"), &out.join("profile.o"), &[]);
    compile(&runtime.join("workers.c"), &out.join("workers.o"), &[]);
    compile(
        &runtime.join("mesh_query.c"),
        &out.join("mesh_query.o"),
        &[],
    );
    compile(
        &runtime.join("mesh_tools.c"),
        &out.join("mesh_tools.o"),
        &[],
    );
    compile(&runtime.join("texture.c"), &out.join("texture.o"), &[]);
    for unit in ["toml", "storage"] {
        compile(
            &runtime.join(format!("persist/{unit}.c")),
            &out.join(format!("persist_{unit}.o")),
            &[],
        );
    }
    publish(
        &out.join("librecs.a"),
        &[
            out.join("core.o"),
            out.join("tween.o"),
            out.join("edges.o"),
            out.join("tracked_edges.o"),
            out.join("changes.o"),
            out.join("batches.o"),
            out.join("profile.o"),
            out.join("workers.o"),
            out.join("mesh_query.o"),
            out.join("mesh_tools.o"),
            out.join("texture.o"),
            out.join("persist_toml.o"),
            out.join("persist_storage.o"),
        ],
    );

    let audio = out.join("libaudio.a");
    if let Some(flags) = pkg_config(&["--cflags", "sdl3 >= 3.2"]) {
        let object = out.join("audio.o");
        compile(&runtime.join("audio.c"), &object, &flags);
        let spatial = out.join("audio_spatial.o");
        compile(&runtime.join("audio_spatial.c"), &spatial, &flags);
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
            let (out, runtime) = (&out, &runtime);
            let flags = if variant & 4 != 0 { &ui } else { &graphics };
            scope.spawn(move || {
                let library = out.join(format!("libengine{variant}.a"));
                let Some(flags) = flags else {
                    fs::write(&library, b"").unwrap();
                    fs::write(native_library(&library), b"").unwrap();
                    fs::write(library.with_extension("hot.bc"), b"").unwrap();
                    return;
                };
                let source = out.join(format!("engine{variant}.c"));
                fs::write(&source, engine_source(runtime, variant)).unwrap();
                let object = out.join(format!("engine{variant}.o"));
                let mut args = flags.clone();
                args.push(format!("-I{}", runtime.canonicalize().unwrap().display()));
                compile(&source, &object, &args);
                publish_engine(&library, &object);
            });
        }
    });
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
        .args(FLAGS)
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
        assert!(status.success(), "the hot engine functions have changed names");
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
                    .args(["--target=x86_64-pc-linux-gnu", "-march=x86-64-v3", "-O3"])
                    .args(["-fPIC", "-ffunction-sections", "-fdata-sections"])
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

/// The engine translation unit of one variant, in the order of the former
/// per-program composition. Bit 0 selects the bloom item layout, bit 1 the
/// compact motion layout and bit 2 the UI.
fn engine_source(runtime: &Path, variant: u8) -> String {
    let read = |name: &str| fs::read_to_string(runtime.join(name)).unwrap();
    // Point diagnostics at the runtime sources.
    let push = |out: &mut String, name: &str, file: &str, piece: &str| {
        let offset = piece.as_ptr() as usize - file.as_ptr() as usize;
        let line = file[..offset].matches('\n').count() + 1;
        out.push_str(&format!(
            "#line {line} \"{}\"\n",
            runtime.join(name).display()
        ));
        out.push_str(piece);
        if !piece.ends_with('\n') {
            out.push('\n');
        }
    };
    let whole = |out: &mut String, name: &str| {
        let file = read(name);
        push(out, name, &file, &file);
    };
    let (bloom, compact, ui) = (variant & 1, (variant >> 1) & 1, (variant >> 2) & 1);
    let mut out = format!(
        "#define _POSIX_C_SOURCE 200809L\n#define RECS_SPLIT_ENGINE\n\
         #define ENG_BLOOM_LAYOUT {bloom}\n#define ENG_COMPACT {compact}\n#define ENG_UI {ui}\n\
         #include \"engine_unit.h\"\n"
    );
    whole(&mut out, "engine_math.c");
    whole(&mut out, "engine_api.c");
    if ui != 0 {
        whole(&mut out, "ui_api.c");
    }
    out.push_str("#include <SDL3/SDL.h>\n#include <float.h>\n");
    whole(&mut out, "engine_gpu.c");
    for section in read("engine_shaders.inc").split("/* shader ").skip(1) {
        let (flags, code) = section.split_once(" */\n").unwrap();
        let (_, stride) = flags.split_once(' ').unwrap();
        let stride: u8 = stride.split(' ').next().unwrap().parse().unwrap();
        if stride == 2 || stride == bloom {
            out.push_str(code);
        }
    }
    if ui != 0 {
        whole(&mut out, "ui_shaders.inc");
    }
    let engine = read("engine.c");
    let (before, after) = engine
        .split_once("/* Engine lighting and bloom implementation. */")
        .unwrap();
    push(&mut out, "engine.c", &engine, before);
    whole(&mut out, "engine_avatars.c");
    whole(&mut out, "engine_simplify.c");
    whole(&mut out, "engine_dynamic.c");
    let effects = read("engine_effects.c");
    let (lighting, bloom_pass) = effects.split_once("/* Surface rendering. */").unwrap();
    let (before, after_cache) = lighting.split_once("/* Persistent geometry. */").unwrap();
    push(&mut out, "engine_effects.c", &effects, before);
    whole(&mut out, "engine_cache.c");
    push(&mut out, "engine_effects.c", &effects, after_cache);
    whole(&mut out, "engine_surfaces.c");
    push(&mut out, "engine_effects.c", &effects, bloom_pass);
    let (scene, present) = after.split_once("/* UI overlay */").unwrap();
    push(&mut out, "engine.c", &engine, scene);
    if ui != 0 {
        for name in [
            "ui.c",
            "ui_input.c",
            "ui_widgets.c",
            "ui_editor.c",
            "ui_rows.c",
            "ui_access.c",
        ] {
            whole(&mut out, name);
        }
        ui_icons(&mut out, &read("ui_icons.inc"), &read("lucide.LICENSE"));
        whole(&mut out, "ui_gpu.c");
    }
    push(&mut out, "engine.c", &engine, present);
    out
}

/// Every catalog icon. Tags follow `IconName`, whose tag zero is `None`.
fn ui_icons(out: &mut String, catalog: &str, license: &str) {
    out.push_str("static const char ui_lucide_license[] __attribute__((used, retain)) = \"");
    for byte in license.bytes() {
        out.push_str(&format!("\\x{byte:02x}"));
    }
    out.push_str(
        "\";\nstatic void ui_icon_path(cairo_t *cr, uint8_t name)\n{\n    switch (name) {\n",
    );
    for (tag, icon) in catalog.split("/* icon ").skip(1).enumerate() {
        let (name, path) = icon.split_once(" */\n").unwrap();
        out.push_str(&format!(
            "    case {}: /* {name} */\n{path}        break;\n",
            tag + 1
        ));
    }
    out.push_str("    }\n}\n");
}
