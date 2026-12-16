use std::fs;
use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_recs"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn check_keeps_results_and_diagnostics_on_their_own_streams() {
    let valid = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/support/hit.ecs");
    let quiet = run(&["check", valid]);
    assert!(quiet.status.success() && quiet.stdout.is_empty() && quiet.stderr.is_empty());
    for (flag, sections) in [
        ("--emit=ast", &["AST ", "ApplyHit"][..]),
        (
            "--emit=hir",
            &[
                "HIR ",
                "ApplyHit",
                "effect_lists",
                "event_routes",
                "proven_arithmetic",
                "flow_checks",
            ][..],
        ),
    ] {
        let first = run(&["check", valid, flag]);
        let second = run(&["check", valid, flag]);
        assert!(
            first.status.success(),
            "{}",
            String::from_utf8_lossy(&first.stderr)
        );
        assert!(first.stderr.is_empty());
        assert_eq!(first.stdout, second.stdout);
        let dump = String::from_utf8(first.stdout).unwrap();
        assert!(sections.iter().all(|section| dump.contains(section)));
    }

    for args in [
        &[][..],
        &["check"],
        &["check", valid, "--emit=invalid"],
        &["check", valid, "--emit=hir", "--emit=ast"],
    ] {
        let usage = run(args);
        assert_eq!(usage.status.code(), Some(2));
        assert!(
            usage.stdout.is_empty() && String::from_utf8_lossy(&usage.stderr).starts_with("Usage:")
        );
    }

    let temp = std::env::temp_dir().join(format!("recs-invalid-utf8-{}.ecs", std::process::id()));
    let path = temp.to_str().unwrap();
    fs::write(&temp, b"// first line\r\n\xff").unwrap();
    let invalid = run(&["check", path, "--emit=ast"]);
    fs::remove_file(&temp).unwrap();
    assert_eq!(invalid.status.code(), Some(1));
    assert!(invalid.stdout.is_empty());
    let diagnostic = String::from_utf8(invalid.stderr).unwrap();
    assert!(diagnostic.contains("error[E004]"));
    assert!(diagnostic.contains(&format!("{path}:2:1")));

    fs::write(&temp, b"const bad: i8 = 128;").unwrap();
    let semantic = run(&["check", path, "--emit=hir"]);
    let quiet_semantic = run(&["check", path]);
    assert_eq!(semantic, quiet_semantic);
    let parsed = run(&["check", path, "--emit=ast"]);
    fs::remove_file(&temp).unwrap();
    assert_eq!(semantic.status.code(), Some(1));
    assert!(semantic.stdout.is_empty());
    let diagnostic = String::from_utf8(semantic.stderr).unwrap();
    assert!(diagnostic.contains("error[E307]"));
    assert!(diagnostic.contains(&format!("{path}:1:17")));
    assert!(parsed.status.success());

    let missing = run(&["check", path]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert!(
        String::from_utf8(missing.stderr)
            .unwrap()
            .contains("error[E003]")
    );
}
