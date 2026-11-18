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
    success(Command::new(&exe).output().unwrap());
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
