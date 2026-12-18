use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("recs-cli-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn recs(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_recs"));
        command
            .current_dir(&self.0)
            .env("XDG_CACHE_HOME", self.0.join("cache"));
        command
    }

    fn staged(&self) -> bool {
        [self.0.clone(), self.0.join("cache/recs")]
            .iter()
            .filter_map(|path| path.read_dir().ok())
            .flatten()
            .any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b".recs-")
            })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn error(output: Output, code: &str) -> String {
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains(&format!("error[{code}]")), "{stderr}");
    stderr
}

#[test]
fn engine_virtual_windows_follow_ecs_publications() {
    let scratch = Scratch::new("engine");
    let input = scratch.0.join("engine.ecs");
    fs::write(
        &input,
        "use engine; system Start in Startup { println(42); }",
    )
    .unwrap();
    success(
        scratch
            .recs()
            .args(["build", "engine.ecs", "--emit=c"])
            .output()
            .unwrap(),
    );
    let c = fs::read_to_string(scratch.0.join("engine.c")).unwrap();
    assert!(!c.contains("#include <SDL3/SDL.h>"));
    let available = Command::new("pkg-config")
        .args(["--exists", "sdl3 >= 3.2"])
        .status()
        .is_ok_and(|status| status.success());
    if !available {
        return;
    }

    fs::write(
        &input,
        "
        use engine;
        camera { Camera3d: {} Transform3d: {position: Vec3 {0, 0, 4}} }
        another { Camera3d: {} Transform3d: {position: Vec3 {0, 0, 8}} }
        screen { Window: {width: 320} (View, camera) }
        cube : Cube {}
        query Rings(transform: Transform3d, Torus)
        mut extra = screen;
        mut tick = 0;
        system Windows {
            tick += 1;
            if tick == 1 {
                println(time.delta == 8ms);
                if let size = screen[WindowSize] { println(size.pixel_width); }
                println(key_down(screen, Key.Up));
                println(key_down(Key.Up));
                extra = spawn { Window: {width: 640} (View, another) };
                screen.remove((View, camera));
                screen.add((View, another));
                screen.remove(Window);
                cube.add(TorusMesh);
            }
            if tick == 2 {
                for transform in Rings { println(transform.scale.x == 1); }
                println(window_size(screen).width);
                println(key_pressed(Key.Up));
                println(key_released(Key.Up));
                if let view = screen[(View, another)] { println(view.enabled); }
                if let size = extra[WindowSize] { println(size.width); }
                despawn another;
                despawn extra;
            }
        }
        system Finish in Shutdown { println(tick); }
    ",
    )
    .unwrap();
    let output = scratch
        .recs()
        .args(["run", "engine.ecs", "--ticks", "10"])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert_eq!(
        output.stdout,
        b"true\n320\nfalse\nfalse\ntrue\n0\nfalse\nfalse\ntrue\n640\n2\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    success(output);
}

#[test]
fn engine_lighting_specializes_compact_scenes_and_accepts_published_changes() {
    let scratch = Scratch::new("lighting");
    let input = scratch.0.join("lighting.ecs");
    let base = "
        use engine;
        camera : Camera3d { position: {0, 3, 10} }
        screen : Window { (View, camera) }
        sun : DirectionalLight { intensity: 1 ambient: 0.125 }
        cube : Cube { Bloom: {intensity: 0} }
        system Day {
            if let light = sun[DirectionalLight] {
                light.intensity = 0.5;
                light.ambient = 0.0625;
            }
        }
    ";
    fs::write(&input, base).unwrap();
    let emit = || {
        success(
            scratch
                .recs()
                .args(["build", "lighting.ecs", "--emit=c"])
                .output()
                .unwrap(),
        );
        fs::read_to_string(scratch.0.join("lighting.c")).unwrap()
    };
    let c = emit();
    assert!(c.contains("#define ENG_EFFECTS 0"));
    assert!(!c.contains("eng_shadow_vert[]") && !c.contains("eng_down_frag[]"));

    fs::write(
        &input,
        format!(
            "{base}
        prefab Lamp : Spatial {{
            Sphere {{ NoShadowCast Bloom: {{color: #79ffe8}} }}
            PointLight {{ range: 3 }}
        }}
        for x in 0..100 {{
            Lamp {{ position: {{x * 4, 0, 0}} }}
        }}
        "
        ),
    )
    .unwrap();
    let c = emit();
    assert!(c.contains("#define ENG_EFFECTS 5"));
    assert!(c.contains(".set_count = 1") && c.contains(".light_leaves = eng_light_leaves"));
    assert!(!c.contains("eng_shadow_vert[]"));

    if !Command::new("pkg-config")
        .args(["--exists", "sdl3 >= 3.2"])
        .status()
        .is_ok_and(|status| status.success())
    {
        return;
    }
    fs::write(
        &input,
        format!(
            "{base}
        beam : SpotLight {{ position: {{0, 1, 0}} }}
        mut step = 0;
        system Lighting {{
            step += 1;
            if step == 1 {{
                if let light = beam[SpotLight] {{ light.shadows = true; }}
                if let source = sun[DirectionalLight] {{ source.shadow_distance = 160.0; }}
                cube.add(NoShadowCast);
                cube.remove(Bloom);
            }}
            if step == 2 {{
                cube.add(Bloom, Bloom {{intensity: 1.5}});
            }}
            if step == 3 {{
                if let glow = cube[Bloom] {{ println(glow.intensity == 1.5); }}
                if let source = sun[DirectionalLight] {{ println(source.ambient == 0.0625 && source.shadow_distance == 160); }}
                if let light = beam[SpotLight] {{
                    println(light.shadows && light.range == 6);
                    light.range = -1;
                }}
            }}
        }}
        "
        ),
    )
    .unwrap();
    let output = scratch
        .recs()
        .args(["run", "lighting.ecs", "--ticks", "3"])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"true\ntrue\ntrue\n");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("error[R030]") && stderr.contains("positive range"),
        "{stderr}"
    );
}

#[test]
fn builds_all_artifacts_and_publishes_only_after_gcc_succeeds() {
    let scratch = Scratch::new("artifacts");
    let input = "hello world.ecs";
    let source = "system Start in Startup {}";
    fs::write(scratch.0.join(input), source).unwrap();
    let non_gcc = scratch.0.join("empty-path");
    fs::create_dir(&non_gcc).unwrap();
    success(
        scratch
            .recs()
            .args(["build", input, "--emit=c"])
            .env("PATH", &non_gcc)
            .output()
            .unwrap(),
    );
    let c = scratch.0.join("hello world.c");
    assert!(c.is_file());
    success(
        scratch
            .recs()
            .args(["build", input, "--emit=obj", "-O0"])
            .output()
            .unwrap(),
    );
    assert!(
        fs::read(scratch.0.join("hello world.o"))
            .unwrap()
            .starts_with(b"\x7fELF")
    );
    success(scratch.recs().args(["build", input]).output().unwrap());
    let exe = scratch.0.join("hello world");
    success(Command::new(&exe).args(["--ticks", "0"]).output().unwrap());
    let old = fs::read(&exe).unwrap();
    error(
        scratch
            .recs()
            .args(["build", input])
            .env("PATH", &non_gcc)
            .output()
            .unwrap(),
        "N022",
    );
    assert_eq!(fs::read(&exe).unwrap(), old);
    assert!(!scratch.staged());

    let fake = non_gcc.join("gcc");
    write_executable(
        &fake,
        "#!/bin/sh\nprintf '%s\\n' 'controlled C failure' >&2\nexit 17\n",
    );
    let message = error(
        scratch
            .recs()
            .args(["build", input])
            .env("PATH", &non_gcc)
            .output()
            .unwrap(),
        "N024",
    );
    assert!(message.contains("controlled C failure"));
    assert_eq!(fs::read(&exe).unwrap(), old);
    assert!(!scratch.staged());

    write_executable(
        &fake,
        "#!/bin/sh\nfor arg do\n    if [ \"$arg\" = -c ]; then exit 0; fi\ndone\nprintf '%s\\n' 'controlled link failure' >&2\nexit 18\n",
    );
    let message = error(
        scratch
            .recs()
            .args(["build", input])
            .env("PATH", &non_gcc)
            .output()
            .unwrap(),
        "N025",
    );
    assert!(message.contains("controlled link failure"));
    assert_eq!(fs::read(&exe).unwrap(), old);
    assert!(!scratch.staged());

    for alias in [input, "link", "hard"] {
        if alias == "link" {
            symlink(input, scratch.0.join(alias)).unwrap();
        }
        if alias == "hard" {
            fs::hard_link(scratch.0.join(input), scratch.0.join(alias)).unwrap();
        }
        error(
            scratch
                .recs()
                .args(["build", input, "--emit=c", "-o", alias])
                .output()
                .unwrap(),
            "N020",
        );
        assert_eq!(fs::read_to_string(scratch.0.join(input)).unwrap(), source);
    }
    assert!(!scratch.staged());
    let usage = scratch
        .recs()
        .args(["build", input, "--emit=hir"])
        .output()
        .unwrap();
    assert_eq!(usage.status.code(), Some(2));
}

fn write_executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn native_build_verifies_frontend_before_lowering() {
    let scratch = Scratch::new("support");
    let file = "unused.ecs";
    fs::write(scratch.0.join(file), "fn unused() { missing(); }\n").unwrap();
    let message = error(
        scratch.recs().args(["build", file]).output().unwrap(),
        "E302",
    );
    assert!(!message.contains("error[N"));
}

#[test]
fn native_example_runs_and_rejects_invalid_host_options() {
    let scratch = Scratch::new("host");
    fs::write(
        scratch.0.join("host.ecs"),
        include_str!("../examples/native-host.ecs"),
    )
    .unwrap();
    success(
        scratch
            .recs()
            .args(["build", "host.ecs", "-O0", "--max-catch-up", "2"])
            .output()
            .unwrap(),
    );
    let host = scratch.0.join("host");
    success(Command::new(&host).args(["--ticks", "0"]).output().unwrap());
    success(
        Command::new(&host)
            .args(["--ticks", "2", "--tick-period", "0.008s"])
            .output()
            .unwrap(),
    );
    success(
        scratch
            .recs()
            .args([
                "run",
                "host.ecs",
                "--ticks",
                "3",
                "--tick-period",
                "8e0ms",
                "--max-catch-up",
                "2",
            ])
            .env("TMPDIR", &scratch.0)
            .output()
            .unwrap(),
    );
    let lag = Command::new(&host)
        .args(["--ticks", "1", "--tick-period", "10s", "--report-lag"])
        .output()
        .unwrap();
    let warnings = String::from_utf8(lag.stderr.clone()).unwrap();
    success(lag);
    assert_eq!(warnings.matches("warning[R016]").count(), 1);
    assert!(warnings.contains("host.ecs:"));
    for (flag, value) in [
        ("--ticks", "-1"),
        ("--ticks", "18446744073709551616"),
        ("--tick-period", "0.5ns"),
        ("--tick-period", "0ms"),
        ("--tick-period", "18446744073709551616ns"),
        ("--tick-period", "8msjunk"),
    ] {
        let result = Command::new(&host).args([flag, value]).output().unwrap();
        assert_eq!(result.status.code(), Some(2), "{flag} {value}");
        assert!(result.stdout.is_empty());
    }
    for (command, value) in [("build", "0"), ("run", "4294967296")] {
        let result = scratch
            .recs()
            .args([command, "host.ecs", "--max-catch-up", value])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
    }
    let result = scratch
        .recs()
        .args(["run", "host.ecs", "--ticks", "invalid"])
        .env("TMPDIR", &scratch.0)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(!scratch.staged());
}

#[test]
fn stop_signals_wake_native_sleep_and_remove_run_artifacts() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let scratch = Scratch::new("signals");
    fs::write(
        scratch.0.join("signals.ecs"),
        "system Start in Startup {} system UpdateWorld {} system Close in Shutdown {}",
    )
    .unwrap();
    let original_path = std::env::var_os("PATH").unwrap();
    let real_gcc = std::env::split_paths(&original_path)
        .map(|p| p.join("gcc"))
        .find(|p| p.is_file())
        .unwrap();
    let bin = scratch.0.join("toolchain");
    fs::create_dir(&bin).unwrap();
    write_executable(
        &bin.join("gcc"),
        r#"#!/bin/sh
for arg do
    case "$arg" in *.c) exec "$REAL_GCC" -include "$HOST_HEADER" "$@";; esac
done
exec "$REAL_GCC" "$@"
"#,
    );
    let header = scratch.0.join("probe.h");
    fs::write(&header, r#"
#define RECS_TEST_BEFORE_SLEEP() do { puts("ready"); fflush(stdout); } while (0)
#define RECS_TEST_BOUNDARY(kind, sim, real) do { printf("boundary %d\n", kind); fflush(stdout); } while (0)
"#).unwrap();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&original_path)))
            .unwrap();
    let build = |command: &mut Command| {
        command
            .env("PATH", &path)
            .env("REAL_GCC", &real_gcc)
            .env("HOST_HEADER", &header)
            .env("TMPDIR", &scratch.0);
    };
    let mut compiler = scratch.recs();
    build(compiler.args(["build", "signals.ecs", "-O0"]));
    success(compiler.output().unwrap());

    let direct = Command::new(scratch.0.join("signals"));
    let mut wrapper = scratch.recs();
    build(wrapper.args(["run", "signals.ecs"]));
    let mut terminal = scratch.recs();
    build(terminal.args(["run", "signals.ecs"]));
    for (mut command, signal, group) in [
        (direct, "TERM", false),
        (wrapper, "INT", false),
        (terminal, "INT", true),
    ] {
        let mut child = command
            .args(["--tick-period", "60s"])
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, receive) = mpsc::channel();
        let stream = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stream).lines() {
                if send.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let timeout = Duration::from_secs(5);
        let lines = [receive.recv_timeout(timeout), receive.recv_timeout(timeout)];
        if lines != [Ok("boundary 0".to_owned()), Ok("ready".to_owned())] {
            let _ = child.kill();
            let _ = child.wait();
            panic!("missing sleep readiness: {lines:?}");
        }
        let pid = child.id() as i32 * if group { -1 } else { 1 };
        success(
            Command::new("kill")
                .args(["-s", signal, "--", &pid.to_string()])
                .output()
                .unwrap(),
        );
        let until = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "{status}");
                break;
            }
            if Instant::now() >= until {
                let _ = child.kill();
                let _ = child.wait();
                panic!("host failed to stop");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        reader.join().unwrap();
        assert_eq!(receive.try_iter().collect::<Vec<_>>(), ["boundary 2"]);
        assert!(!scratch.staged());
    }
}

#[test]
fn run_reuses_an_executable_until_the_program_changes() {
    let scratch = Scratch::new("cache");
    let input = scratch.0.join("value.ecs");
    let entries = || {
        let directory = scratch.0.join("cache/recs").read_dir().unwrap();
        let mut names: Vec<_> = directory.map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let run = |value: i32, flag: &str| {
        let text = format!("system Show in Startup {{ println({value}); }}");
        fs::write(&input, text).unwrap();
        let output = scratch
            .recs()
            .args(["run", "value.ecs", flag, "--ticks", "1"])
            .output()
            .unwrap();
        assert_eq!(output.stdout, format!("{value}\n").as_bytes());
        success(output);
        entries()
    };
    let first = run(1, "-O1");
    assert_eq!(first.len(), 1);
    assert_eq!(run(1, "-O1"), first);
    assert_eq!(run(2, "-O1").len(), 2);
    assert_eq!(run(2, "-O0").len(), 3);
    assert!(!scratch.staged());
}

#[test]
fn unordered_event_producers_both_apply_damage_at_the_shared_deadline() {
    let scratch = Scratch::new("events");
    let source = r#"
struct Health(value: u32)
player { Health: {100} }
event Hit(target: entity, damage: u32)

system Attack every 1000ms { emit Hit(player, 10); }
system Sweep every 1000ms { emit Hit(player, 12); }
on Hit(hit) after Attack {
    if let health = hit.target[Health] { health.value -= hit.damage; }
}

system ObserveHealth in Shutdown {
    if let health = player[Health] { println(health.value); }
}
"#;
    fs::write(scratch.0.join("main.ecs"), source).unwrap();
    for optimization in ["-O0", "-O3"] {
        for (period, expected) in [("999ms", "100\n"), ("1000ms", "78\n")] {
            let output = scratch
                .recs()
                .args([
                    "run",
                    "main.ecs",
                    optimization,
                    "--ticks",
                    "1",
                    "--tick-period",
                    period,
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            success(output);
            assert_eq!(stdout, expected);
        }
    }
}

#[test]
fn shared_component_writes_respect_optional_order_constraints() {
    let scratch = Scratch::new("shared-component-writes");
    let source = r#"
struct Health(value: u32)
player { Health: {100} }
event Hit(target: entity, damage: u32)

system Attack every 1ms { emit Hit(player, 10); }
on Hit(hit) as ApplyHit after Attack {
    if let health = hit.target[Health] { health.value -= hit.damage; }
}
system Reset {
    if let health = player[Health] { health.value = 12; }
}
system ObserveHealth in Shutdown {
    if let health = player[Health] { println(health.value); }
}
"#;
    for (order, expected) in [
        ("", &["2\n", "12\n"][..]),
        (" before ApplyHit", &["2\n"][..]),
        (" after ApplyHit", &["12\n"][..]),
    ] {
        let source = source.replace("system Reset {", &format!("system Reset{order} {{"));
        fs::write(scratch.0.join("main.ecs"), source).unwrap();
        for optimization in ["-O0", "-O3"] {
            let output = scratch
                .recs()
                .args([
                    "run",
                    "main.ecs",
                    optimization,
                    "--ticks",
                    "1",
                    "--tick-period",
                    "1ms",
                ])
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            success(output);
            assert!(expected.contains(&stdout.as_str()), "{order}: {stdout:?}");
        }
    }
}

#[test]
fn runs_reactive_rows_with_a_changed_query_window() {
    let scratch = Scratch::new("reactive-rows");
    fs::write(
        scratch.0.join("rows.ecs"),
        r#"
struct Data(x: i32)
derive View for (data: Data) { value = data.x * 2; }
row { Data: {3} }
system Each for (view: changed View) when changed view.value {
    println(view.value);
}
"#,
    )
    .unwrap();
    let output = scratch
        .recs()
        .args(["run", "rows.ecs", "--ticks", "2"])
        .output()
        .unwrap();
    assert_eq!(output.stdout, b"6\n");
    success(output);
}

#[test]
fn builds_and_runs_ordered_commands_without_emitting_unused_services() {
    let scratch = Scratch::new("commands");
    let file = "commands.ecs";
    fs::write(
        scratch.0.join(file),
        r#"
struct Item(value: i32 = 3)
prefab Prefab { Item }
anchor {}
mut created: entity = anchor;
fn check(value: i32) { 1 / value; }
system Create in Startup {
    created = spawn Prefab {};
    if let item = created[Item] { check(0); }
}
system Delete in Startup after Create {
    if let item = created[Item] { check(item.value); }
    else { check(0); }
    despawn created;
}
system Verify in Startup after Delete {
    if let item = created[Item] { check(0); }
}
"#,
    )
    .unwrap();
    for optimization in ["-O0", "-O3"] {
        success(
            scratch
                .recs()
                .args(["run", file, optimization, "--ticks", "0"])
                .output()
                .unwrap(),
        );
    }
    success(
        scratch
            .recs()
            .args(["build", file, "--emit=c"])
            .output()
            .unwrap(),
    );
    let c = fs::read_to_string(scratch.0.join("commands.c")).unwrap();
    assert!(c.contains("recs_publish_commands"));
    assert!(!c.contains("#define RECS_COMMAND_PAYLOADS"));
    let command_free = "static.ecs";
    fs::write(scratch.0.join(command_free), "system Ready in Startup {}").unwrap();
    success(
        scratch
            .recs()
            .args(["build", command_free, "--emit=c"])
            .output()
            .unwrap(),
    );
    let c = fs::read_to_string(scratch.0.join("static.c")).unwrap();
    for symbol in [
        "recs_commands",
        "recs_payloads",
        "recs_publish_commands",
        "recs_slots",
    ] {
        assert!(!c.contains(symbol));
    }

    for (migration, seed) in [
        ("new-table.ecs", ""),
        ("known-table.ecs", "marked { Mark }"),
    ] {
        fs::write(
            scratch.0.join(migration),
            format!("tag Mark()\nrow {{}}\n{seed}\nsystem Add in Startup {{ row.add(Mark); }}"),
        )
        .unwrap();
        for level in ["-O0", "-O3"] {
            success(
                scratch
                    .recs()
                    .args(["build", migration, level])
                    .output()
                    .unwrap(),
            );
            success(
                scratch
                    .recs()
                    .args(["run", migration, level, "--ticks", "0"])
                    .output()
                    .unwrap(),
            );
        }
        success(
            scratch
                .recs()
                .args(["build", migration, "--emit=c"])
                .output()
                .unwrap(),
        );
        let c = fs::read_to_string(scratch.0.join(migration).with_extension("c")).unwrap();
        assert!(
            c.lines()
                .any(|line| line.trim_start().starts_with("recs_typed_migrate_"))
        );
        assert!(!c.contains("recs_resolve_edge"));
    }
}

#[test]
fn transition_limit_and_unconsumed_event_arguments_keep_source_locations() {
    let scratch = Scratch::new("publication-limits");
    fs::write(
        scratch.0.join("cycle.ecs"),
        "state Mode { A, B }\non enter Mode.A { transition Mode.B; }\non enter Mode.B { transition Mode.A; }\n",
    )
    .unwrap();
    let output = scratch
        .recs()
        .args([
            "run",
            "cycle.ecs",
            "--max-transition-waves",
            "2",
            "--ticks",
            "0",
        ])
        .output()
        .unwrap();
    let diagnostic = error(output, "R014");
    assert!(diagnostic.contains("cycle.ecs:3:19"), "{diagnostic}");
    assert!(
        diagnostic.contains("via state hook at cycle.ecs:2:1"),
        "{diagnostic}"
    );

    fs::write(
        scratch.0.join("emit.ecs"),
        "event Unused(value: i32)\nsystem Send in Startup { emit Unused(1 / 0); }\n",
    )
    .unwrap();
    success(
        scratch
            .recs()
            .args(["build", "emit.ecs", "--emit=c"])
            .output()
            .unwrap(),
    );
    let generated = fs::read_to_string(scratch.0.join("emit.c")).unwrap();
    assert!(!generated.contains("recs_event_queue"));
    let diagnostic = error(
        scratch
            .recs()
            .args(["run", "emit.ecs", "--ticks", "0"])
            .output()
            .unwrap(),
        "N102",
    );
    assert!(diagnostic.contains("emit.ecs:2:"), "{diagnostic}");
}

#[test]
fn print_cli_reports_argument_and_stdout_faults_at_their_sites() {
    use std::io::{BufRead, BufReader};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::Stdio;
    use std::time::Duration;

    let scratch = Scratch::new("print");
    let input = "print.ecs";
    let path = scratch.0.join(input);
    for (source, code, site) in [
        ("system S { print(); }", "E309", "1:12"),
        (
            "system S { println(Sample {}); }\nstruct Sample()",
            "E305",
            "1:20",
        ),
        ("const invalid = print(1);", "E311", "1:17"),
        (
            "fn value() -> i32 { print(1); return 1; }\nderive actual = value();",
            "E325",
            "1:21",
        ),
    ] {
        fs::write(&path, source).unwrap();
        let report = error(
            scratch.recs().args(["check", input]).output().unwrap(),
            code,
        );
        assert!(report.contains(&format!("{input}:{site}")), "{report}");
    }

    fs::write(
        &path,
        r#"mut divisor = 0;
system Start in Startup {
    println("ready");
    println("prefix {1 / divisor}");
}
system End in Shutdown { println("shutdown"); }
"#,
    )
    .unwrap();
    let failed = scratch
        .recs()
        .args(["run", input, "--ticks", "0"])
        .output()
        .unwrap();
    assert_eq!(failed.stdout, b"ready\n");
    let report = error(
        Output {
            stdout: Vec::new(),
            ..failed
        },
        "N102",
    );
    assert!(report.contains("print.ecs:4:22"), "{report}");

    fs::write(
        &path,
        r#"system Early in Startup { println("early"); }
system Also in Startup { println("also"); }
"#,
    )
    .unwrap();
    success(
        scratch
            .recs()
            .args(["build", input, "-O3"])
            .output()
            .unwrap(),
    );
    let exe = scratch.0.join("print");
    let (read, write) = UnixStream::pair().unwrap();
    read.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut child = Command::new(&exe)
        .stdout(Stdio::from(OwnedFd::from(write)))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stream = BufReader::new(read);
    let mut lines = [String::new(), String::new()];
    let read_result = lines
        .iter_mut()
        .try_for_each(|line| stream.read_line(line).map(|_| ()));
    let was_running = child.try_wait().unwrap().is_none();
    if was_running {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    read_result.unwrap();
    assert!(was_running);
    lines.sort_unstable();
    assert_eq!(lines, ["also\n", "early\n"]);

    let (read, write) = UnixStream::pair().unwrap();
    drop(read);
    let output = Command::new(&exe)
        .args(["--ticks", "0"])
        .stdout(Stdio::from(OwnedFd::from(write)))
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let report = error(output, "N110");
    assert!(
        report.contains("print.ecs:1:27") || report.contains("print.ecs:2:26"),
        "{report}"
    );

    fs::write(&path, "fn unused() { println(1); } system Quiet {}").unwrap();
    success(
        scratch
            .recs()
            .args(["build", input, "--emit=c"])
            .output()
            .unwrap(),
    );
    let c = fs::read_to_string(scratch.0.join("print.c")).unwrap();
    assert!(!c.contains("recs_print") && !c.contains("SIGPIPE"));
}

#[test]
fn local_imports_share_one_program_and_keep_source_locations() {
    let dir = Scratch::new("imports");
    let run = |args: &[&str]| dir.recs().args(args).output().unwrap();
    let write = |path: &str, text: &str| fs::write(dir.0.join(path), text).unwrap();
    write(
        "entry.ecs",
        "use engine; use lamps; use shared;\nlight : Lamp {}",
    );
    write(
        "lamps.ecs",
        "// use unused;\nuse shared; use engine;\nprefab Lamp : Spatial { Lit }",
    );
    write(
        "shared.ecs",
        "use entry; tag Lit()\nsystem Start in Startup { println(42); }",
    );
    success(run(&["check", "entry.ecs"]));
    let out = run(&["run", "entry.ecs", "--ticks", "0"]);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "42",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    success(out);
    error(
        run(&["build", "entry.ecs", "--emit=c", "-o", "lamps.ecs"]),
        "N020",
    );
    write("shared.ecs", "// missing dependency\nuse absent;");
    let message = error(run(&["check", "entry.ecs"]), "E208");
    assert!(message.contains("shared.ecs:2:5"), "{message}");
    write("shared.ecs", "tag Lit()\nsystem Broken { let n = ; }");
    let message = error(run(&["check", "entry.ecs"]), "E201");
    assert!(message.contains("shared.ecs:2:25"), "{message}");
}

#[test]
fn harbor_loads_remain_on_their_pads_during_empty_slews() {
    let dir = Scratch::new("harbor");
    for name in ["animation.ecs", "crane.ecs"] {
        fs::copy(
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/port-soleil")).join(name),
            dir.0.join(name),
        )
        .unwrap();
    }
    fs::write(
        dir.0.join("transfer.ecs"),
        r#"
use crane;
prefab Trim : Cube {}
prefab Glow : Cube {}
prefab Pane : Cube {}
prefab Freight(tint: Color) : Spatial {}
pier : CargoPier(paint: #eeeeee, offset: 0) {}
mut elapsed_steps = 0;
mut moves = 0;
system InspectTransfer after TransferCargo {
    elapsed_steps += 1;
    mut lifted = 0;
    for p, load, arm in Loads {
        if let h = arm[Hoist] {
            if p.position.y > 0.001 {
                lifted += 1;
                if p.position.y != h.hook || p.position.z != h.reach { println("detached"); }
            } else {
                let yaw = sin_cos(h.pad*90deg);
                let x = yaw.c*p.position.x+yaw.s*p.position.z;
                let z = yaw.c*p.position.z-yaw.s*p.position.x;
                if min((x-7)*(x-7)+z*z,min((x+7)*(x+7)+z*z,x*x+(z-9)*(z-9))) > 0.0001 {
                    println("off pad");
                }
            }
        }
    }
    if lifted > 1 { println("double load"); }
    if lifted == 1 { moves += 1; }
    if elapsed_steps == 2501 && moves > 1200 { println("cycle complete"); }
}
"#,
    )
    .unwrap();
    let out = dir
        .recs()
        .args([
            "run",
            "transfer.ecs",
            "-O3",
            "--ticks",
            "2501",
            "--tick-period",
            "40ms",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "cycle complete\n");
}

#[test]
fn city_traffic_keeps_clearance_and_rolls_about_the_axle() {
    let dir = Scratch::new("city-traffic");
    for name in [
        "animation",
        "drawbridge",
        "traffic_light",
        "road_network",
        "traffic",
        "bus",
        "vehicle_motion",
        "vehicle_models",
    ] {
        let file = format!("{name}.ecs");
        fs::copy(
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/port-soleil")).join(&file),
            dir.0.join(file),
        )
        .unwrap();
    }
    let scene = r#"
use vehicle_models;
camera : Spatial {}
screen {}
prefab Pane : Cube {}
prefab Trim : Cube {}
prefab Glow : Cube { Bloom: {} }
prefab RoadPaint : Trim {}
stops : BusStops {}
pool : MotorPool {}
mut trips = 0;
mut boarded = 0;
mut rolling = false;
system InspectRoads every 40ms after Drive {
    for id,t,v,rear,lamps,service,start in Drivers {
        if t.road == road_end || t.next == road_end { println("missing route"); }
        if let prev = t.leader[Rear] {
            if prev.road == t.road && prev.s < t.s + v.half { println("overlap"); }
        }
        if let b = service {
            if b.doors > 0 && t.speed > 0 { println("moving with open doors"); }
            if b.wait > 0 && b.wait < 0.05 { boarded += 1; }
        }
        if t.s < 5.36 + t.speed*0.04 { trips += 1; }
        if let lane = t.road[RoadLane] {
            if lane.length == 64 && t.s + v.half > 29.3 && t.s - v.half < 34.7 {
                if let seg = t.road[Segment] {
                    let clock = (traffic_clock % 312) as f32;
                    let shift = 12*(seg.x as f32);
                    if !t.crossing || reservation(clock-shift) > 0 || reservation(clock-132+shift) > 0 {
                        println("closed bridge");
                    }
                }
            }
        }
    }
}
system InspectAxles after PlaceVehicles {
    for wheel,p,rig in Wheels {
        if let r = rig[Rig] {
            if !wheel.front && r.len > 0 && r.spin > 1 {
                rolling = true;
                let q = copy(p.rotation);
                if 2*(q.y*q.z + q.w*q.x) < 0.9999 { println("wobbling axle"); }
            }
        }
    }
}
system CountTrips every 120s {
    if rolling && trips > 2000 && boarded >= 14 { println("traffic moving"); }
}
"#;
    fs::write(dir.0.join("traffic_test.ecs"), scene).unwrap();
    let out = dir
        .recs()
        .args([
            "run",
            "traffic_test.ecs",
            "-O3",
            "--ticks",
            "3000",
            "--tick-period",
            "40ms",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "traffic moving\n");
}

#[test]
fn traffic_lights_keep_opposite_directions_safe_during_catch_up() {
    let dir = Scratch::new("traffic");
    fs::write(
        dir.0.join("traffic_light.ecs"),
        include_str!("../scenes/port-soleil/traffic_light.ecs"),
    )
    .unwrap();
    fs::write(
        dir.0.join("grid.ecs"),
        r#"
use traffic_light;
grid : Spatial {
    for i in 0..1000 {
        NorthSouthLight { position: {i, 0, 0} }
        EastWestLight { position: {i, 0, 2} }
    }
}

system Inspect every 1s after TrafficLights {
    mut east: u32 = 0;
    mut north: u32 = 0;
    for l, c in EastGreen { if l.intensity > 0 { east += 1; } }
    for l, c in EastAmber { if l.intensity > 0 { east += 10; } }
    for l, c in EastRed { if l.intensity > 0 { east += 100; } }
    for l, c in NorthGreen { if l.intensity > 0 { north += 1; } }
    for l, c in NorthAmber { if l.intensity > 0 { north += 10; } }
    for l, c in NorthRed { if l.intensity > 0 { north += 100; } }
    println(east);
    println(north);
}
"#,
    )
    .unwrap();
    let out = dir
        .recs()
        .args([
            "run",
            "grid.ecs",
            "-O3",
            "--ticks",
            "8",
            "--tick-period",
            "6s",
        ])
        .output()
        .unwrap();
    let counts = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|n| n.parse::<u32>().unwrap())
        .collect::<Vec<_>>();
    success(out);
    let expected = |second| match second {
        0..=8 => 1000,
        9..=10 => 10000,
        _ => 100000,
    };
    assert_eq!(counts.len(), 96);
    for (i, pair) in counts.chunks_exact(2).enumerate() {
        let t = i + 1;
        assert_eq!(
            pair,
            [expected(t % 24), expected((t + 12) % 24)],
            "second {t}"
        );
    }
}

#[test]
fn wheel_rotation_keeps_cabins_level_and_exposes_fixed_axes_to_gcc() {
    let dir = Scratch::new("wheel");
    fs::write(
        dir.0.join("ferris_wheel.ecs"),
        include_str!("../scenes/port-soleil/ferris_wheel.ecs"),
    )
    .unwrap();
    fs::write(
        dir.0.join("ride.ecs"),
        r#"
use ferris_wheel;
ride : FerrisWheel {}
system Inspect after SpinFerrisWheel {
    for rotor in WheelRotors {
        println(rotor.rotation.z);
        println(rotor.rotation.w);
    }
    for cabin in WheelCabins {
        println(cabin.rotation.z);
        println(cabin.rotation.w);
    }
}
"#,
    )
    .unwrap();
    success(
        dir.recs()
            .args(["build", "ride.ecs", "--emit=c"])
            .output()
            .unwrap(),
    );
    let c = fs::read_to_string(dir.0.join("ride.c")).unwrap();
    // Both layers must expose the constant arguments at the call site.
    let (prefix, _) = c
        .split_once("const eng_quat rotation = eng_rotation_euler(")
        .unwrap();
    assert!(prefix.lines().any(
        |line| line.contains("always_inline") && line.contains("eng_quat eng_rotation_euler(")
    ));
    assert!(
        prefix
            .rsplit_once("static ")
            .unwrap()
            .1
            .contains("always_inline")
    );
    let out = dir
        .recs()
        .args([
            "run",
            "ride.ecs",
            "-O3",
            "--ticks",
            "4",
            "--tick-period",
            "15s",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let values: Vec<f32> = std::str::from_utf8(&out.stdout)
        .unwrap()
        .lines()
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(values.len(), 4 * 26);
    for (i, frame) in values.chunks_exact(26).enumerate() {
        let angle = ((i + 1) % 4) as f32 * std::f32::consts::FRAC_PI_4;
        assert!((frame[0] - angle.sin()).abs() < 1e-6);
        assert!((frame[1] - angle.cos()).abs() < 1e-6);
        for cabin in frame[2..].chunks_exact(2) {
            assert_eq!(cabin, [-frame[0], frame[1]]);
        }
    }
}

#[test]
fn city_motion_keeps_beams_offshore_and_crossings_open() {
    let dir = Scratch::new("coastal-motion");
    for name in [
        "animation",
        "floating",
        "canal",
        "drawbridge",
        "lighthouse",
        "clock",
    ] {
        let file = format!("{name}.ecs");
        fs::copy(
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/port-soleil")).join(&file),
            dir.0.join(file),
        )
        .unwrap();
    }
    let scene = r#"
use canal;
use lighthouse;
use clock;
screen : Window {}
mut night = false;
system DayNight {}
prefab Pane : Cube {}
prefab Trim : Cube {}
prefab Glow : Cube { Bloom: {} }
prefab RoadPaint : Cube {}
prefab Entrance : Spatial {}
town : Spatial {
    for i in 0..12 { Bridge(index: i as f32) {} }
    for i in 0..4 { Spatial { Shuttle: {i * 78} } }
    for i in 0..3 { Lighthouse(offset: i * 120deg) {} }
    ClockHall {}
    ClockHall {}
}

const bearing_test: f64 = atan2(sin(0.75), cos(0.75));
system InspectMotion after NavigateCanal after SweepLight after TurnHands {
    if animation_time == 1 { println(bearing_test); }
    for p, lantern in Lanterns {
        if 1 - 2 * p.rotation.y * p.rotation.y > -0.91 { println("inland beam"); }
    }
    for p, service in Shuttles {
        for deck, span in Decks {
            let d = p.position.x - (span.index * 32 - 176);
            if d > -7 && d < 7 && deck.position.y < 2.63 { println("closed crossing"); }
        }
        if animation_time == 312 { println(p.position.x); }
    }
    if animation_time == 720 {
        for p in Hours { println(p.rotation.z); }
        for p in Minutes { println(p.rotation.w); }
    }
}
"#;
    fs::write(dir.0.join("motion.ecs"), scene).unwrap();
    let out = dir
        .recs()
        .args([
            "run",
            "motion.ecs",
            "-O3",
            "--ticks",
            "720",
            "--tick-period",
            "1s",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let numbers: Vec<f32> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| line.parse().unwrap())
        .collect();
    assert_eq!(numbers.len(), 9);
    assert_eq!(numbers[0], 0.75);
    let mut positions = numbers[1..5].to_vec();
    positions.sort_by(f32::total_cmp);
    for (actual, expected) in positions
        .into_iter()
        .zip([-192., -26. / 3., 26. / 3., 192.])
    {
        assert!((actual - expected).abs() < 0.0001);
    }
    for z in &numbers[5..7] {
        assert!((*z + std::f32::consts::FRAC_1_SQRT_2).abs() < 0.00001);
    }
    assert_eq!(&numbers[7..], &[1., 1.]);
}

#[test]
fn surfaces_check_parameters_and_sample_world_motion() {
    let dir = Scratch::new("surfaces");
    let file = dir.0.join("scene.ecs");
    for (scene, field) in [
        ("lake : Water { wave_length: 0 }", "wave_length"),
        ("line : Trail { spacing: -1 }", "spacing"),
        ("mist : ParticleEmitter { opacity: 1.1 }", "opacity"),
        ("mist : ParticleEmitter { duty: -0.5 }", "duty"),
    ] {
        fs::write(&file, format!("use engine;\n{scene}")).unwrap();
        let err = error(
            dir.recs().args(["check", "scene.ecs"]).output().unwrap(),
            "E339",
        );
        assert!(err.contains(field) && err.contains("scene.ecs:2:"), "{err}");
    }
    fs::write(
        &file,
        r#"
use engine;
screen : Window {}
lake : Water { scale: {50, 1, 50} }
boat : Spatial {
    Trail { spacing: 0.25 lifetime: 1 foam: true }
    ParticleEmitter { position: {1, 0, 0} scale: 2 rise: 3 lifetime: 2 }
}
mut step: u32 = 0;
system Move {
    step += 1;
    if let p = boat[Transform3d] {
        if step <= 12 { p.position.x += 1; }
        if step == 13 { p.position.x += 20; }
        if step == 14 { p.position.z += 1; }
    }
}
"#,
    )
    .unwrap();
    success(
        dir.recs()
            .args(["build", "scene.ecs", "--emit=c"])
            .output()
            .unwrap(),
    );
    if !Command::new("pkg-config")
        .args(["--exists", "sdl3 >= 3.2"])
        .status()
        .is_ok_and(|s| s.success())
    {
        return;
    }
    // Probe the renderer at tick boundaries without requiring a GPU.
    fs::write(
        dir.0.join("probe.c"),
        r#"
#define RECS_TEST_BOUNDARY(kind, sim, real) do { \
    if ((kind) == 1 && (eng_emitter_count != 1 || eng_emitters[0].data.travel.rgb.y != 12 || \
        eng_emitters[0].data.origin.rgb.x != eng_trails[0].center.x + 1)) abort(); \
    if ((kind) == 1) printf("%u ", eng_trails[0].count); \
} while (0)
#include "scene.c"
"#,
    )
    .unwrap();
    success(
        Command::new("gcc")
            .current_dir(&dir.0)
            .args(["probe.c", "-o", "probe", "-lSDL3", "-lm"])
            .output()
            .unwrap(),
    );
    let result = Command::new(dir.0.join("probe"))
        .args(["--ticks", "36", "--tick-period", "50ms"])
        .output()
        .unwrap();
    let counts = String::from_utf8_lossy(&result.stdout)
        .split_whitespace()
        .map(|n| n.parse::<u32>().unwrap())
        .collect::<Vec<_>>();
    success(result);
    assert_eq!(&counts[..3], &[1, 5, 9]);
    assert_eq!(&counts[11..14], &[32, 1, 5]);
    assert_eq!(counts[35], 1);
}
