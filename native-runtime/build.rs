use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
};

struct Platform {
    machine: &'static [&'static str],
    pic: &'static [&'static str],
    sysroot: Option<PathBuf>,
}

const LINUX: Platform = Platform {
    machine: &["--target=x86_64-pc-linux-gnu", "-march=x86-64-v3"],
    pic: &["-fPIC"],
    sysroot: None,
};

/// Built by the same clang as the rest: the compiler merges this bitcode, and
/// the LLVM of Emscripten can be newer than its own.
const WEB: Platform = Platform {
    machine: &["--target=wasm64-unknown-emscripten", "-msimd128"],
    pic: &[],
    sysroot: None,
};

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
    let runtime = PathBuf::from("../src/native/runtime");
    println!("cargo:rerun-if-changed={}", runtime.display());
    core(&runtime, &out, &LINUX);
    // Web programs link with Emscripten. Without it the archive stays empty.
    let web = out.join("web");
    fs::create_dir_all(&web).unwrap();
    if let Some(sysroot) = emscripten_sysroot() {
        let platform = Platform {
            sysroot: Some(sysroot),
            ..WEB
        };
        core(&runtime, &web, &platform);
        engine_web(&runtime, &web, &platform);
    } else {
        println!("cargo:warning=web target unavailable: emcc was not found");
        fs::write(web.join("librecs.a"), b"").unwrap();
        fs::write(web.join("librecs.native.a"), b"").unwrap();
        (0..8).for_each(|variant| empty_engine(&web, variant));
    }

    let audio = out.join("libaudio.a");
    if let Some(flags) = pkg_config(&["--cflags", "sdl3 >= 3.2"]) {
        let object = out.join("audio.o");
        compile(&runtime.join("audio.c"), &object, &flags, &LINUX);
        let spatial = out.join("audio_spatial.o");
        compile(&runtime.join("audio_spatial.c"), &spatial, &flags, &LINUX);
        publish(&audio, &[object, spatial], &LINUX);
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
                    empty_engine(out, variant);
                    return;
                };
                let source = out.join(format!("engine{variant}.c"));
                fs::write(&source, engine_source(runtime, variant, false)).unwrap();
                let object = out.join(format!("engine{variant}.o"));
                let mut args = flags.clone();
                args.push(format!("-I{}", runtime.canonicalize().unwrap().display()));
                compile(&source, &object, &args, &LINUX);
                publish_engine(&library, &object);
            });
        }
    });
}

/// The units every program can use, whatever its engine.
fn core(runtime: &Path, out: &Path, platform: &Platform) {
    let units: [(&str, &str, &[String]); 13] = [
        ("core.c", "core.o", &[]),
        ("tween_unit.c", "tween.o", &[]),
        ("transition_unit.c", "edges.o", &[]),
        (
            "transition_unit.c",
            "tracked_edges.o",
            &["-DRECS_MIGRATING_CHANGES".into()],
        ),
        ("change_unit.c", "changes.o", &[]),
        ("batch_unit.c", "batches.o", &[]),
        ("profile.c", "profile.o", &[]),
        ("workers.c", "workers.o", &[]),
        ("mesh_query.c", "mesh_query.o", &[]),
        ("mesh_tools.c", "mesh_tools.o", &[]),
        ("texture.c", "texture.o", &[]),
        ("persist/toml.c", "persist_toml.o", &[]),
        ("persist/storage.c", "persist_storage.o", &[]),
    ];
    let objects = units.map(|(source, object, extra)| {
        let object = out.join(object);
        compile(&runtime.join(source), &object, extra, platform);
        object
    });
    publish(&out.join("librecs.a"), &objects, platform);
}

/// A variant that this compiler cannot link.
fn empty_engine(out: &Path, variant: u8) {
    let library = out.join(format!("libengine{variant}.a"));
    fs::write(&library, b"").unwrap();
    fs::write(native_library(&library), b"").unwrap();
    fs::write(library.with_extension("hot.bc"), b"").unwrap();
}

/// The variants without UI, over WebGPU. The first build downloads the SDL and
/// WebGPU ports of Emscripten.
fn engine_web(runtime: &Path, out: &Path, platform: &Platform) {
    let ports = emcc(&[
        "-sMEMORY64=1",
        "--use-port=sdl3",
        "--use-port=emdawnwebgpu",
        "--cflags",
    ]);
    // The renderer names formats and states as Vulkan does. Its headers sit
    // next to those of the system libc, which must stay hidden.
    let headers = out.join("headers");
    fs::create_dir_all(&headers).unwrap();
    let mut found = true;
    for name in ["vulkan", "vk_video"] {
        let _ = fs::remove_file(headers.join(name));
        let system = Path::new("/usr/include").join(name);
        found &= system.is_dir() && std::os::unix::fs::symlink(system, headers.join(name)).is_ok();
    }
    let (true, Some(ports)) = (found, ports) else {
        println!(
            "cargo:warning=web engine unavailable: it needs the Vulkan headers and Emscripten ports"
        );
        (0..8).for_each(|variant| empty_engine(out, variant));
        return;
    };
    let mut flags = vec![
        format!("-I{}", runtime.canonicalize().unwrap().display()),
        format!("-I{}", headers.display()),
    ];
    let mut words = ports.split_ascii_whitespace();
    while let Some(word) = words.next() {
        if word == "-isystem" || word == "-I" {
            flags.extend([word.to_owned(), words.next().unwrap().to_owned()]);
        } else if word.starts_with("-I") || word.starts_with("-isystem") {
            flags.push(word.to_owned());
        }
    }
    thread::scope(|scope| {
        for variant in 0..8u8 {
            if variant & 4 != 0 {
                empty_engine(out, variant);
                continue;
            }
            let flags = &flags;
            scope.spawn(move || {
                let source = out.join(format!("engine{variant}.c"));
                fs::write(&source, engine_source(runtime, variant, true)).unwrap();
                let object = out.join(format!("engine{variant}.o"));
                compile(&source, &object, flags, platform);
                // Clang inlines some hot functions here: fast builds link the engine whole.
                let library = out.join(format!("libengine{variant}.a"));
                publish(&library, &[object], platform);
                fs::write(library.with_extension("hot.bc"), b"").unwrap();
            });
        }
    });
}

/// The output of `emcc`. The Arch package only extends the PATH of new login shells.
fn emcc(arguments: &[&str]) -> Option<String> {
    ["emcc", "/usr/lib/emscripten/emcc"]
        .iter()
        .find_map(|emcc| {
            let output = Command::new(emcc).args(arguments).output().ok()?;
            output
                .status
                .success()
                .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
        })
}

/// The headers of Emscripten, which `emcc` prepares in its cache.
fn emscripten_sysroot() -> Option<PathBuf> {
    println!("cargo:rerun-if-env-changed=PATH");
    emcc(&["-sMEMORY64=1", "--cflags"])?
        .split_ascii_whitespace()
        .find_map(|flag| flag.strip_prefix("--sysroot=").map(PathBuf::from))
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

fn compile(source: &Path, object: &Path, extra: &[String], platform: &Platform) {
    let status = Command::new("clang")
        .args(platform.machine)
        .args(FLAGS)
        .args(platform.pic)
        .args(
            platform
                .sysroot
                .iter()
                .map(|path| format!("--sysroot={}", path.display())),
        )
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
    publish_native(library, &[rest], &LINUX);
}

/// Archive bitcode for whole-program builds, and the machine code of the same
/// objects for fast builds.
fn publish(library: &Path, objects: &[PathBuf], platform: &Platform) {
    archive(library, objects);
    publish_native(library, objects, platform);
}

fn publish_native(library: &Path, objects: &[PathBuf], platform: &Platform) {
    let native: Vec<_> = objects
        .iter()
        .map(|object| object.with_extension("native.o"))
        .collect();
    thread::scope(|scope| {
        for (object, native) in objects.iter().zip(&native) {
            scope.spawn(move || {
                let status = Command::new("clang")
                    .args(platform.machine)
                    .args(platform.pic)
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

/// The engine translation unit of one variant, in the order of the former
/// per-program composition. Bit 0 selects the bloom item layout, bit 1 the
/// compact motion layout and bit 2 the UI.
fn engine_source(runtime: &Path, variant: u8, web: bool) -> String {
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
    let (gpu, shaders) = if web {
        ("engine_gpu_web.c", "engine_shaders_web.inc")
    } else {
        ("engine_gpu.c", "engine_shaders.inc")
    };
    whole(&mut out, gpu);
    for section in read(shaders).split("/* shader ").skip(1) {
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
            "engine_control.c",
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
