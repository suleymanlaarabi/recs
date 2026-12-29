use super::*;

pub(super) const RUNTIME: Runtime = Runtime {
    bitcode: Archives {
        core: recs_runtime::CORE,
        audio: recs_runtime::AUDIO,
        engine: recs_runtime::ENGINE,
    },
    native: Archives {
        core: recs_runtime::NATIVE_CORE,
        audio: recs_runtime::NATIVE_AUDIO,
        engine: recs_runtime::NATIVE_ENGINE,
    },
    hot: recs_runtime::HOT_ENGINE,
    web: WebRuntime {
        bitcode: Archives {
            core: recs_runtime::WEB_CORE,
            audio: &[],
            engine: recs_runtime::WEB_ENGINE,
        },
        native: Archives {
            core: recs_runtime::WEB_NATIVE_CORE,
            audio: &[],
            engine: recs_runtime::WEB_NATIVE_ENGINE,
        },
        hot: recs_runtime::WEB_HOT_ENGINE,
    },
};

fn executable(
    source: &Source<'_>,
    module: Verified<'_>,
    catch_up: u32,
    opt: Optimization,
) -> std::result::Result<Unit, crate::native::CompileError> {
    emit(
        source,
        module,
        Target::Linux,
        catch_up,
        Artifact::Executable,
        opt,
        crate::native::Diagnostics::None,
    )
    .map_err(crate::native::CompileError::Defect)
}

fn run(text: &str, opt: Optimization) -> std::process::Output {
    run_args(text, opt, &["--ticks", "2"])
}

fn run_args(text: &str, opt: Optimization, args: &[&str]) -> std::process::Output {
    run_with_limit(text, opt, args, None)
}

pub(in crate::native) fn run_with_limit(
    text: &str,
    opt: Optimization,
    args: &[&str],
    waves: Option<std::num::NonZeroU32>,
) -> std::process::Output {
    run_build(
        &Build {
            text,
            waves,
            ..Build::default()
        },
        opt,
        args,
    )
}

/// The LLVM IR of `text` after the `opt` pipeline.
pub(in crate::native) fn inspect_source(text: &str, opt: Optimization) -> String {
    use crate::native::{CompileError, with_program};
    use crate::source::FileId;
    let source = Source::new(FileId(0), "fixture.ecs", text).unwrap();
    with_program(&source, None, None, |module, catch_up| {
        lower(&source, module, catch_up, opt)
            .map(|object| object.inspect())
            .map_err(CompileError::Defect)
    })
    .unwrap_or_else(|error| panic!("{error:?}"))
}

/// A test program: its source, compiler limits, instrumentation, and a C
/// fixture linked ahead of the program. A fixture function replaces the
/// archive function of the same name, such as `recs_now` or `recs_wait`.
#[derive(Default)]
pub(in crate::native) struct Build<'t> {
    pub text: &'t str,
    pub catch_up: Option<std::num::NonZeroU32>,
    pub waves: Option<std::num::NonZeroU32>,
    pub hooks: TestHooks,
    pub fixture: &'t str,
}

/// Declarations a fixture may use.
const FIXTURE_PRELUDE: &str = "#include <stdbool.h>\nextern int recs_delivery_main(int,char **);\n#include <inttypes.h>\n#include <signal.h>\n#include <stdint.h>\n\
#include <stdio.h>\n#include <stdlib.h>\n\
typedef struct { const char *data; size_t length; size_t *refs; } recs_string;\n";

pub(in crate::native) fn run_build(
    build: &Build<'_>,
    opt: Optimization,
    args: &[&str],
) -> std::process::Output {
    build_program(build, opt).run(args)
}

/// A linked test executable. Its directory lives as long as the value.
pub(in crate::native) struct Program {
    _stage: crate::native::codegen::Stage,
    pub path: std::path::PathBuf,
}

impl Program {
    pub(in crate::native) fn run(&self, args: &[&str]) -> std::process::Output {
        std::process::Command::new(&self.path)
            .args(args)
            .output()
            .unwrap()
    }
}

pub(in crate::native) fn build_program(build: &Build<'_>, opt: Optimization) -> Program {
    use crate::native::{CompileError, with_program};
    use crate::source::FileId;
    use std::process::Command;

    let source = Source::new(FileId(0), "fixture.ecs", build.text).unwrap();
    TEST_HOOKS.set(build.hooks);
    let stage = Stage::new(&std::env::temp_dir()).unwrap();
    if build.fixture.is_empty() {
        let unit = with_program(&source, build.catch_up, build.waves, |module, catch_up| {
            executable(&source, module, catch_up, opt)
        });
        TEST_HOOKS.set(TestHooks::default());
        let unit = unit.unwrap_or_else(|error| panic!("{error:?}"));
        let path = unit.stage(&RUNTIME, &stage).unwrap().path;
        return Program {
            _stage: stage,
            path,
        };
    }
    let bytes = with_program(&source, build.catch_up, build.waves, |module, catch_up| {
        lower(&source, module, catch_up, opt)
            .and_then(fixture_object)
            .map_err(CompileError::Defect)
    });
    TEST_HOOKS.set(TestHooks::default());
    let bytes = bytes.unwrap_or_else(|error| panic!("{error:?}"));
    assert_eq!(&bytes[..6], b"\x7fELF\x02\x01");
    assert_eq!(&bytes[16..20], &[1, 0, 62, 0]);
    let path = {
        let dir = &stage.0;
        std::fs::write(dir.join("game.o"), &bytes).unwrap();
        std::fs::write(dir.join("librecs.a"), recs_runtime::CORE).unwrap();
        std::fs::write(
            dir.join("fixture.c"),
            format!("{FIXTURE_PRELUDE}{}", build.fixture),
        )
        .unwrap();
        let run = |args: &[&str]| {
            let output = Command::new("clang")
                .current_dir(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&["-c", "-O1", "-fPIC", "fixture.c", "-o", "fixture.o"]);
        run(&[
            "--target=x86_64-pc-linux-gnu",
            "-fuse-ld=lld",
            "-pie",
            "fixture.o",
            "game.o",
            "librecs.a",
            "-Wl,--allow-multiple-definition",
            "-lm",
            "-o",
            "game",
        ]);
        dir.join("game")
    };
    Program {
        _stage: stage,
        path,
    }
}

const LEVELS: [Optimization; 3] = [Optimization::O0, Optimization::O1, Optimization::O3];

#[test]
fn scalar_lifecycle_and_failures() {
    for opt in LEVELS {
        let text = r#"
struct Empty()
struct Padding(small: u8, wide: i64, last: Empty, label: string)
mut count: i32 = 19;
fn twice(n: i32) -> i32 { return n * 2; }
system Start in Startup { println(count); }
system Tick { count += 1; println(twice(count)); }
system End in Shutdown { println(count); }
"#;
        for overflow in [false, true] {
            let text = if overflow {
                text.replace("19;", "2147483647;")
            } else {
                text.to_owned()
            };
            let run = run(&text, opt);
            if overflow {
                assert_eq!(run.status.code(), Some(1));
                assert_eq!(run.stdout, b"2147483647\n");
                let error = String::from_utf8(run.stderr).unwrap();
                assert_eq!(
                    error,
                    "error[N101] — integer overflow\n  --> fixture.ecs:7:15\n"
                );
            } else {
                assert!(run.status.success());
                assert_eq!(run.stdout, b"19\n40\n42\n21\n");
                assert!(run.stderr.is_empty());
            }
        }
    }
}

#[test]
fn static_columns_and_short_circuit() {
    let text = r#"
struct Position(x: f64, y: f64)
struct Velocity(x: f64)
one { Position: {1.0, 7.0} Velocity: {1.5} }
two { Position: {2.0, 9.0} }
mut label = "initial";
mut calls: i32 = 0;
fn effect() -> bool { calls += 1; return true; }
system Move { for p: Position, v: Velocity { p.x += v.x; } }
system Report after Move {
    mut total = 0.0;
    for p: Position { total += p.x; }
    let updated = total > 5.0 && effect();
    label = if updated { "changed {calls}" } else { "same" };
    println("{label}: {total}");
}
system Finish in Shutdown { println(calls); }
"#;
    for opt in LEVELS {
        let run = run(text, opt);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, b"same: 4.5\nchanged 1: 6\n1\n");
    }
}

#[test]
fn enum_arrays_and_bounds() {
    for opt in LEVELS {
        let run = run(crate::native::tests::ENUM_ARRAYS, opt);
        assert_eq!(run.status.code(), Some(1));
        assert_eq!(run.stdout, b"East 1.5 true\n5 true\n");
        assert!(String::from_utf8_lossy(&run.stderr).contains("N111"));
    }
}

#[test]
fn print_effects() {
    for opt in LEVELS {
        let run = run(crate::native::tests::PRINT_EFFECTS, opt);
        assert!(run.status.success());
        assert_eq!(
            String::from_utf8(run.stdout).unwrap(),
            "éténested  before true 4000000ns\nafter\n-0\nNaN\ninf\n\nlast\n"
        );
    }
}

#[test]
fn scalar_startup() {
    let text = format!(
        "{}\nsystem Show in Shutdown {{ println(text); }}",
        crate::native::tests::SCALAR_STARTUP
    );
    for opt in LEVELS {
        let run = run(&text, opt);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            run.stdout,
            b"5:6:720:false:true:6:6:changed:6:5123456767:42\n"
        );
    }
}

#[test]
fn numeric_guards() {
    for opt in LEVELS {
        for (setup, expression, code) in [
            ("mut x: i32 = 0;", "7 / x", "N102"),
            ("mut x: i32 = -2147483648;", "x % -1", "N101"),
            ("mut x: i32 = -2147483648;", "abs(x)", "N101"),
            ("mut x: i32 = 128;", "x as i8", "N103"),
            ("mut x: f64 = 0.0;", "(x / x) as i32", "N103"),
            ("mut x: f64 = 0.0;", "(1.0 / x) as u64", "N103"),
        ] {
            let text = format!(
                "{setup}\nsystem Start in Startup {{ println({expression}); }}\nsystem End in Shutdown {{ println(0); }}"
            );
            let run = run(&text, opt);
            assert_eq!(run.status.code(), Some(1), "{text}");
            assert!(run.stdout.is_empty());
            let err = String::from_utf8(run.stderr).unwrap();
            assert!(
                err.contains(code) && err.contains("fixture.ecs:2:"),
                "{err}"
            );
        }
    }
}

#[test]
fn stop_completes_tick_and_keeps_clock() {
    let text = r#"
system Start in Startup { println("{time.elapsed}/{time.delta}"); }
system Halt { stop; }
system Last after Halt { println(time.delta.seconds()); }
system End in Shutdown { println("{time.elapsed}/{time.delta}"); }
"#;
    for opt in LEVELS {
        let run = run_args(text, opt, &["--ticks", "10", "--tick-period", "1ms"]);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, b"0ns/0ns\n0.001\n1000000ns/1000000ns\n");
    }
}

#[test]
fn score_title() {
    let source = include_str!("../../../../examples/score-title.ecs");
    let text = format!("{source}\nsystem Report after FormatTitle {{ println(title); }}");
    for opt in LEVELS {
        let run = run(&text, opt);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, b"Score: 1\nScore: 2\n");
    }
}

#[test]
fn selected_entity() {
    let source = include_str!("../../../../examples/selected-entity.ecs");
    let text = format!("{source}\nsystem Report after FormatSelection {{ println(label); }}");
    for opt in LEVELS {
        let run = run(&text, opt);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, b"Health: 75\nHealth: 75\n");
    }
}

#[test]
fn native_host() {
    let source = include_str!("../../../../examples/native-host.ecs");
    let text = format!("{source}\nsystem Report in Shutdown after End {{ println(trace); }}");
    for opt in LEVELS {
        let run = run_args(&text, opt, &["--ticks", "2", "--tick-period", "5ms"]);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(run.stdout, b"idle/exit/run/Total: 3/8000000ns\n");
    }
}

#[test]
fn inspection_and_standalone_relocatable() {
    use crate::native::{CompileError, codegen::Stage, with_program};
    use crate::source::FileId;
    use std::{fs, process::Command};
    let text = r#"system Start in Startup { println("hello"); stop; }"#;
    let source = Source::new(FileId(0), "fixture.ecs", text).unwrap();
    let module = with_program(&source, None, None, |module, limit| {
        lower(&source, module, limit, Optimization::O3).map_err(CompileError::Defect)
    })
    .unwrap();
    let ir = module.inspect();
    assert!(ir.contains("target triple = \"x86_64-pc-linux-gnu\""));
    assert!(
        ir.lines()
            .any(|line| line.starts_with("define") && line.contains(" @main(i32"))
    );
    let unit = with_program(&source, None, None, |module, limit| {
        emit(
            &source,
            module,
            Target::Linux,
            limit,
            Artifact::Object,
            Optimization::O3,
            crate::native::Diagnostics::None,
        )
        .map_err(CompileError::Defect)
    })
    .unwrap();
    let stage = Stage::new(&std::env::temp_dir()).unwrap();
    let object = unit.stage(&RUNTIME, &stage).unwrap().path;
    let external = Stage::new(&std::env::temp_dir()).unwrap();
    fs::rename(object, external.0.join("program.o")).unwrap();
    drop(stage);
    let link = Command::new("clang")
        .current_dir(&external.0)
        .args(["-fuse-ld=lld", "-pie", "program.o", "-lm", "-o", "program"])
        .output()
        .unwrap();
    assert!(
        link.status.success(),
        "{}",
        String::from_utf8_lossy(&link.stderr)
    );
    let output = Command::new(external.0.join("program"))
        .args(["--ticks", "0"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"hello\n");
}

#[test]
fn theme_abi_and_runtime_string_lifetime() {
    use crate::native::{CompileError, with_program};
    use crate::source::FileId;
    let text = r#"
use ui;
app : Window {
    size: {320, 240}
    Root { theme: UiDark }
}
"#;
    let source = Source::new(FileId(0), "fixture.ecs", text).unwrap();
    with_program(&source, None, None, |verified, _| {
        let mut object = Object::new(Optimization::O0, Target::Linux).unwrap();
        object
            .check_layouts(verified.module())
            .map_err(CompileError::Defect)
    })
    .unwrap();
    let code = inspect_source(text, Optimization::O0);
    let calls = code
        .lines()
        .filter(|line| line.contains("call void @ui_set_theme("))
        .collect::<Vec<_>>();
    assert!(!calls.is_empty());
    assert!(calls.iter().all(|call| call.len() < 1024));
    if std::process::Command::new("pkg-config")
        .args(["--exists", "sdl3 >= 3.2"])
        .status()
        .is_ok_and(|s| s.success())
    {
        let probe = r#"
static int probe_theme(void) {
    const uint64_t id = UINT64_C(4294967297);
    ui_palette palette = {.accent = {1,2,3,4}};
    ui_typography type = {.body_weight = 600};
    ui_metrics metrics = {.gap = 8};
    ui_recipes recipes = {.button[3].base.radius = 5};
    char family[] = "custom";
    ui_begin();
    ui_add(id, 0);
    ui_set_theme(0, true, &palette, &type, &metrics, &recipes, family, 6);
    if (strcmp(ui_default_theme.typography.family, "sans-serif")) return 21;
    ui_set_theme(id, false, &palette, &type, &metrics, &recipes, family, 6);
    ui_theme *theme = ui_lookup(id)->theme;
    family[0] = 'X';
    metrics.gap = 16;
    if (strcmp(theme->typography.family, "custom") || theme->metrics.gap != 8
        || theme->palette.accent.g != 2 || theme->typography.body_weight != 600
        || theme->recipes.button[3].base.radius != 5) return 22;
    ui_set_theme(id, false, &palette, &type, &metrics, &recipes, family, 6);
    if (strcmp(theme->typography.family, "Xustom") || theme->metrics.gap != 16) return 23;
    return 0;
}
"#;
        let output = engine_probe(text, false, Optimization::O0, 1, |code| {
            let marker = "memcpy(&theme->recipes, recipes, sizeof(theme->recipes));\n}";
            assert!(code.contains(marker));
            let code = code.replace(marker, &format!("{marker}{probe}")).replace(
                "ENG_API void ui_begin(void)\n{",
                r#"static int probe_theme(void);
ENG_API void ui_begin(void)
{
    static bool tested;
    if (!tested) {
        tested = true;
        int status = probe_theme();
        if (status) exit(status);
        fprintf(stderr, "tested");
    }"#,
            );

            code
        });
        assert!(
            output.status.success() && output.stderr == b"tested",
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn cascading_transition_budget_and_trace() {
    let text = r#"state Mode { A, B, C }
on enter Mode.A { transition Mode.B; }
on exit Mode.A { println("exit A"); }
on enter Mode.B { transition Mode.C; }
on exit Mode.B { println("exit B"); }
on enter Mode.C { println("enter C"); }
"#;
    for opt in LEVELS {
        for limit in 1..=3 {
            let output = run_with_limit(
                text,
                opt,
                &["--ticks", "0"],
                std::num::NonZeroU32::new(limit),
            );
            let (stdout, stderr) = match limit {
                1 => (
                    "",
                    "error[R014] — state transition wave limit exceeded
  --> fixture.ecs:2:19
  transition requested at fixture.ecs:2:19
  via state hook at fixture.ecs:2:1
",
                ),
                2 => (
                    "exit A\n",
                    "error[R014] — state transition wave limit exceeded
  --> fixture.ecs:4:19
  transition requested at fixture.ecs:4:19
  via state hook at fixture.ecs:4:1
  transition requested at fixture.ecs:2:19
  via state hook at fixture.ecs:2:1
",
                ),
                _ => ("exit A\nexit B\nenter C\n", ""),
            };
            assert_eq!(output.status.code(), Some(i32::from(limit < 3)));
            assert_eq!(String::from_utf8(output.stdout).unwrap(), stdout);
            assert_eq!(String::from_utf8(output.stderr).unwrap(), stderr);
        }
    }
}

#[test]
fn link_diagnostic_preserves_lld_output() {
    let stage = crate::native::codegen::Stage::new(&std::env::temp_dir()).unwrap();
    let error = artifact::link(
        &stage,
        Target::Linux,
        false,
        &[b"\x7fELF".to_vec()],
        false,
        &[],
        artifact::Output::Executable,
        &[],
    )
    .unwrap_err();
    let diagnostic = error.to_string();
    assert!(diagnostic.starts_with("error[N025]"), "{diagnostic}");
    assert!(diagnostic.contains("game.0.o"), "{diagnostic}");
    assert!(!stage.0.join("game").exists());
}

#[test]
fn point_lookup_across_tables_and_missing_component() {
    let source = r#"struct Data(x: i32)
tag Other()
first { Data: {5} }
empty {}
second { Data: {8} Other }
third { Data: {20} Other }
mut selected = first;
fn increment() {
    if let row = selected[Data] { row.x += 1; println(row.x); }
    else { println("absent"); }
}
system Start in Startup {
    increment();
    selected = third;
    increment();
    selected = empty;
    increment();
    selected = second;
    increment();
    selected = third;
    increment();
}
"#;
    for opt in LEVELS {
        let output = run(source, opt);
        assert!(output.status.success());
        assert_eq!(output.stdout, b"6\n21\nabsent\n9\n22\n");
    }
}

#[test]
fn scan_entity_handles() {
    for middle in ["", "other { Data: {20} Other }"] {
        let source = r#"struct Data(x: i32)
tag Other()
first { Data: {5} }
MIDDLE
second { Data: {8} }
system Start in Startup {
    for id: entity, row: Data {
        if id == first { println(row.x); }
        if id == second { println(row.x); }
    }
}
"#
        .replace("MIDDLE", middle);
        for opt in LEVELS {
            let output = run(&source, opt);
            assert!(output.status.success());
            assert_eq!(output.stdout, b"5\n8\n");
        }
    }
}

#[test]
#[ignore = "requires SDL3 and the full scene"]
fn port_soleil_virtual_window() {
    use crate::native::with_program;
    use crate::source::{FileId, Program};
    let program = Program::load(std::path::Path::new("scenes/port-soleil/main.ecs")).unwrap();
    let source = program.source(FileId(0));
    let unit = with_program(&source, None, None, |module, catch_up| {
        executable(&source, module, catch_up, Optimization::O3)
    })
    .unwrap();
    let stage = Stage::new(&std::env::temp_dir()).unwrap();
    let path = unit.stage(&RUNTIME, &stage).unwrap().path;
    let status = std::process::Command::new(path)
        .args(["--ticks", "1500"])
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}

/// Link an unchanged LLVM game object against an instrumented engine.
pub(in crate::native) fn engine_probe(
    text: &str,
    expanded: bool,
    opt: Optimization,
    ticks: u32,
    edit: impl FnOnce(String) -> String,
) -> std::process::Output {
    use crate::native::{CompileError, codegen::Stage, instances, with_program, with_verified};
    use crate::source::FileId;
    use std::{fs, path::Path, process::Command};
    let source = Source::new(FileId(0), "fixture.ecs", text).unwrap();
    let emit = |module: Verified<'_>, limit| {
        lower(&source, module, limit, opt).map_err(CompileError::Defect)
    };
    let mut object = if expanded {
        let hir = crate::lower(&source).unwrap();
        with_verified(
            &hir,
            instances::Scene {
                cells: vec![],
                batches: vec![],
            },
            |m| emit(m, hir.analysis.defaults.max_catch_up),
        )
    } else {
        with_program(&source, None, None, emit)
    }
    .unwrap();
    let engine = object.engine.take().unwrap();
    let stage = Stage::new(&std::env::temp_dir()).unwrap();
    let dir = &stage.0;
    fs::write(dir.join("game.o"), fixture_object(object).unwrap()).unwrap();
    fs::write(dir.join("librecs.a"), recs_runtime::CORE).unwrap();
    let file = Path::new(recs_runtime::PROBE_DIRECTORY).join(format!("engine{}.c", engine.variant));
    let code = fs::read_to_string(file).unwrap();
    // Probe the replayed state of every frame, before the next tick prints.
    let marker = "static void eng_render_packet(void)\n{";
    assert!(code.contains(marker));
    let code = code.replace(marker, &format!("{marker}\n    /* probe */"));
    let replay = "#include \"engine_replay.c\"\n";
    assert!(code.contains(replay));
    let wait = "#define eng_submit_packet() (eng_submit_packet(), eng_wait_renderer())\n";
    let code = code.replace(replay, &format!("{wait}{replay}"));
    let code = edit(code);
    fs::write(dir.join("engine.c"), code).unwrap();
    let mut flags = Command::new("pkg-config");
    flags.args(["--libs", "--cflags", "sdl3"]);
    if engine.ui {
        flags.args([
            "pangocairo",
            "atk",
            "atk-bridge-2.0",
            "gdk-pixbuf-2.0",
            "gio-2.0",
        ]);
    }
    let flags = flags.output().unwrap();
    let result = Command::new("clang")
        .current_dir(dir)
        .arg(format!(
            "-I{}/src/native/runtime",
            env!("CARGO_MANIFEST_DIR")
        ))
        .args([
            "-std=c11",
            "-ffp-contract=off",
            "-O1",
            "-fuse-ld=lld",
            "game.o",
            "engine.c",
            "librecs.a",
            "-lm",
            "-o",
            "game",
        ])
        .args(String::from_utf8_lossy(&flags.stdout).split_whitespace())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    Command::new(dir.join("game"))
        .args(["--ticks", &ticks.to_string()])
        .output()
        .unwrap()
}

// C probes consume one native object, including the program's table images.
fn fixture_object(object: Object) -> Result<Vec<u8>> {
    let tables = object.tables.take();
    let code = object.finish()?;
    if tables.is_empty() {
        return Ok(code);
    }
    let stage = Stage::new(&std::env::temp_dir()).map_err(|e| e.to_string())?;
    std::fs::write(stage.0.join("game.o"), code).map_err(|e| e.to_string())?;
    super::super::data::write(&tables, &stage.0.join("data.o")).map_err(|e| e.to_string())?;
    let result = std::process::Command::new("ld.lld")
        .current_dir(&stage.0)
        .args(["-r", "game.o", "data.o", "-o", "fixture.o"])
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned());
    }
    std::fs::read(stage.0.join("fixture.o")).map_err(|e| e.to_string())
}
