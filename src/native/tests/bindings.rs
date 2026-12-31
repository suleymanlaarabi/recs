//! Bound component fields and the components they read around them.
use crate::source::{FileId, Source};

fn hir(body: &str) -> Result<crate::ir::Hir, Vec<crate::source::Diagnostic>> {
    let text = format!("use engine;\n{body}\n");
    crate::lower_compact(&Source::new(FileId(0), "bind.ecs", &text).unwrap())
}

#[track_caller]
fn rejects(body: &str, message: &str) {
    let reports = hir(body)
        .err()
        .unwrap_or_else(|| panic!("accepted: {body}"));
    assert!(
        reports.iter().any(|r| r.message.contains(message)),
        "{body}\n{reports:?}"
    );
}

const HOUSE: &str = r#"
    struct Door(open: bool = false, width: f32 = 1)
    struct Lamp(lit: bool = false, tint: i32 = 7)
    struct Seen(value: i32 = -1)
    resource Var(power: i32 = 0)
    prefab Leaf : Spatial { Lamp: {lit: bind Door.open && Var.power > 2} Seen: {bind if Lamp.lit { Lamp.tint } else { 0 }} }
    prefab House : Spatial {
        Door: {}
        Visible: {bind Door.open}
        Spatial { Leaf {} }
    }
"#;

#[test]
fn a_bound_field_follows_its_ancestors_globals_and_own_components() {
    let source = format!(
        "use engine;\n{HOUSE}{}",
        r#"
        first : House {}
        second : House { Door: {open: true} }
        for i in 0..3 { House { position: {i, 0, 0} } }
        lone : Spatial { Seen: bind Seen {Var.power} }
        resource Run(tick: i32 = 0)
        system Play {
            Run.tick += 1;
            if Run.tick == 1 { spawn House { Door: {open: true} }; spawn Leaf { (ChildOf, first) }; }
            if Run.tick == 3 { Var.power = 3; }
            if Run.tick == 6 { if let d = first[Door] { d.open = true; } }
            if Run.tick == 9 { first.despawn(); }
            mut lit: i32 = 0;
            mut total: i32 = 0;
            mut shown: i32 = 0;
            for l: Lamp, s: Seen { if l.lit { lit += 1; } total += s.value; }
            for v: Visible { if v.shown { shown += 1; } }
            println("{Run.tick} {lit} {total} {shown} {Var.power}");
        }
    "#
    );
    for run in super::run_llvm(&source, &["--ticks", "12", "--tick-period", "16ms"]) {
        let output = String::from_utf8(super::success(run)).unwrap();
        let line = |tick: &str| {
            output
                .lines()
                .find(|line| line.starts_with(&format!("{tick} ")))
                .unwrap_or_else(|| panic!("{output}"))
                .to_owned()
        };
        // Two open doors give light once there is power. Opening the first one
        // lights its own leaf and the one attached at run time.
        assert_eq!(line("3"), "3 0 0 2 3", "{output}");
        assert_eq!(line("6"), "6 2 14 2 3", "{output}");
        assert_eq!(line("9"), "9 4 28 3 3", "{output}");
        // A leaf whose source is gone returns to the default of the field.
        assert_eq!(line("12"), "12 2 14 2 3", "{output}");
    }
}

#[test]
fn instances_share_the_systems_of_a_binding() {
    let systems = |copies: u32| {
        let hir = hir(&format!("{HOUSE} for i in 0..{copies} {{ House {{}} }}")).unwrap();
        hir.engine.unwrap().bindings.len()
    };
    assert_eq!(systems(2), 3);
    assert_eq!(systems(2), systems(200));
}

#[test]
fn a_binding_without_a_source_or_a_destination_is_reported() {
    rejects(
        "struct Door(open: bool = false)\nCube { Visible: {bind Door.open} }",
        "an enclosing one declares `Door`",
    );
    rejects(
        "struct Need(value: i32)\nresource Var(n: i32 = 0)\nSpatial { Need: {bind Var.n} }",
        "missing initializer field",
    );
    rejects(
        "resource Var(on_air: bool = true)\nwith Visible: {bind Var.on_air} { Cube {} }",
        "a with default cannot be bound",
    );
    rejects(
        "resource Var(open: bool = true)\ndoor : Cube { Visible: {bind Var.open} }\nsystem Hide { if let v = door[Visible] { v.shown = false; } }",
        "bound property",
    );
}

#[test]
fn a_variable_can_still_be_named_bind() {
    hir("struct Size(value: i32 = 0)\nconst bind = 3;\nSpatial { Size: {bind} }").unwrap();
}
