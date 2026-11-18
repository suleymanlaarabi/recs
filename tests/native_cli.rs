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
        command.current_dir(&self.0);
        command
    }

    fn staged(&self) -> bool {
        self.0.read_dir().unwrap().any(|entry| {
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
fn checks_unsupported_constructs_in_unused_bodies_after_frontend_verification() {
    let scratch = Scratch::new("support");
    let file = "unused.ecs";
    fs::write(
        scratch.0.join(file),
        "event Notice(value: i32)\nfn unused() { emit Notice(1); }\nsystem Start in Startup {}\n",
    )
    .unwrap();
    success(scratch.recs().args(["check", file]).output().unwrap());
    let message = error(
        scratch
            .recs()
            .args(["build", file, "--emit=c"])
            .output()
            .unwrap(),
        "N007",
    );
    assert!(message.contains("unused.ecs:2:15"));
    assert!(message.contains("error[N004]"));
    assert!(!scratch.0.join("unused.c").exists());

    fs::write(
        scratch.0.join(file),
        "struct Data(x: i32)\nquery Pending(d: changed Data)\nsystem Start in Startup {}\n",
    )
    .unwrap();
    success(scratch.recs().args(["check", file]).output().unwrap());
    let message = error(
        scratch
            .recs()
            .args(["build", file, "--emit=c"])
            .output()
            .unwrap(),
        "N006",
    );
    assert!(message.contains("unused.ecs:2:15"));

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
    if [ "$arg" = -c ]; then exec "$REAL_GCC" -include "$HOST_HEADER" "$@"; fi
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
fn native_support_covers_the_existing_event_example() {
    let scratch = Scratch::new("events");
    fs::write(scratch.0.join("main.ecs"), include_str!("../main.ecs")).unwrap();
    success(scratch.recs().args(["check", "main.ecs"]).output().unwrap());
    let diagnostics = error(
        scratch
            .recs()
            .args(["build", "main.ecs", "--emit=c"])
            .output()
            .unwrap(),
        "N004",
    );
    assert!(diagnostics.contains("native event delivery is unsupported"));
    assert!(!scratch.0.join("main.c").exists());
}

#[test]
fn native_limits_fail_at_the_unsupported_source() {
    let scratch = Scratch::new("native-limits");
    for (program, code, unsupported) in [
        (
            "state First { A }\nstate Second { B }",
            "N012",
            "state Second",
        ),
        (
            "derive First = true;\nderive Second = false;",
            "N013",
            "derive Second",
        ),
        (
            "state Mode { On }\nderive Active = Mode.On;",
            "N013",
            "Mode.On",
        ),
        (
            "state Mode { A, B }\non enter Mode.A { if false { transition Mode.B; } }",
            "N012",
            "transition Mode.B",
        ),
        (
            "struct Data(x: i32)\nsystem Each for (d: Data) {}",
            "N002",
            "system Each",
        ),
        ("phase Timed every 2ms after Update", "N011", "phase Timed"),
        ("system Sample every 2ms using real_time {}", "N011", "2ms"),
        (
            "system First every 2ms {}\nsystem Second every 3ms {}",
            "N011",
            "3ms",
        ),
        (
            "mut input = 0;\nsystem Sample every 2ms when changed input {}",
            "N011",
            "2ms",
        ),
        (
            "mut input = 0;\nsystem First when changed input {}\nsystem Second when changed input {}",
            "N014",
            "system Second",
        ),
    ] {
        fs::write(scratch.0.join("limits.ecs"), program).unwrap();
        success(
            scratch
                .recs()
                .args(["check", "limits.ecs"])
                .output()
                .unwrap(),
        );
        let message = error(
            scratch
                .recs()
                .args(["build", "limits.ecs", "--emit=c"])
                .output()
                .unwrap(),
            code,
        );
        let before = &program[..program.find(unsupported).unwrap()];
        let line =
            before.lines().count() + usize::from(before.ends_with('\n') || before.is_empty());
        let column = before.rsplit('\n').next().unwrap().len() + 1;
        assert!(
            message.contains(&format!("limits.ecs:{line}:{column}")),
            "{program}\n{message}"
        );
    }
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
        assert_eq!(c.contains("recs_resolve_edge"), seed.is_empty());
    }
}
