use super::search::agrees;
use super::*;

pub(super) fn refused(text: &str, code: &str, help: &str) {
    let linked = crate::native::codegen::with_std(text);
    let source = linked
        .as_ref()
        .map_or_else(|| source(text), |program| program.source(FileId(0)));
    let Err(errors) = crate::lower(&source) else {
        panic!("accepted: {text}");
    };
    let shown = format!("{errors:?}");
    assert!(shown.contains(code) && shown.contains(help), "{shown}");
}

#[test]
fn a_record_completes_its_fields_from_another() {
    let text = r#"
struct Hem(length: f32, name: string = "none")
struct Look(hem: Hem, size: i32 = 1, label: string = "x", at: [i32; 2] = [0, 0])
struct Plain(a: i32, b: i32, c: i32 = 9)
const BASE = Plain {1, 2, 3};
const NEXT = Plain {..BASE, b: 20};
resource Var(kept: Look = Look {{1.0, "k"}, 5, "tag", [7, 8]})
a { Plain: {..BASE, a: 100} }
fn next(p: &mut Plain) { p.a += 1; }
fn wide(p: Plain) -> Plain { return {..p, a: p.a * 2}; }
system Show in Startup {
    mut p = NEXT;
    next(&mut p);
    let q = Plain {..p, c: p.c + 1};
    println("{q.a} {q.b} {q.c} {wide(q).a}");
    let look = Look {..copy(Var.kept), size: Var.kept.size + 1};
    Var.kept.label = "changed";
    println("{look.size} {look.label} {look.hem.name} {look.at[1]} {Var.kept.label}");
    if let &mut p = a[Plain] { p = Plain {..p, b: p.a}; println("{p.a} {p.b} {p.c}"); }
    Var.kept = Look {..copy(look), label: "last"};
    println("{Var.kept.label} {Var.kept.hem.name}");
}
"#;
    agrees(text, 1, "2 20 4 4\n6 tag k 8 changed\n100 100 3\nlast k\n");
    let show = |body: &str| {
        format!(
            "struct P(a: i32, b: i32)\nstruct N(s: string)\nstruct T(s: N, b: i32)\nfn made() -> P {{ return P {{1, 2}}; }}\nresource Var(t: T = T {{{{\"a\"}}, 1}})\nsystem S {{ {body} }}"
        )
    };
    refused(
        &show("let p = P {..made(), a: 1};"),
        "E305",
        "name the value first",
    );
    refused(
        &show("let p = P {a: 1, ..p};"),
        "E206",
        "{..value, field: x}",
    );
    refused(&show("let p = P {..Var.t, a: 1};"), "E305", "P");
    let borrowed =
        "struct N(s: string)\nstruct T(s: N, b: i32)\nfn f(t: &T) -> T { return T {..t, b: 2}; }";
    refused(borrowed, "E306", "use copy");
}

#[test]
fn seconds_of_a_run_follow_its_cadence() {
    let text = r#"
phase Slow every 50ms after Update
system Frame { println("{(time.dt * 1000.0 + 0.5) as i32}"); }
system Often every 25ms after Frame { println("often {(time.dt * 1000.0 + 0.5) as i32}"); }
system Steps in Slow { println("slow {(time.dt * 1000.0 + 0.5) as i32}"); }
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    drop(hir);
    for output in run_llvm(text, &["--ticks", "3", "--tick-period", "50ms"]) {
        let shown = String::from_utf8(success(output)).unwrap();
        assert!(
            shown.contains("50\n") && shown.contains("often 25\n") && shown.contains("slow 50\n"),
            "{shown}"
        );
        assert!(
            !shown.contains("often 50") && !shown.contains("slow 25"),
            "{shown}"
        );
    }
    refused(
        "fn f() -> f32 { return time.dt; }\nsystem S { println(f()); }",
        "E305",
        "take it as a parameter",
    );
}

#[test]
fn a_loop_index_takes_the_float_type_around_it() {
    let text = r#"
struct Spot(x: f32, y: f64)
struct Row(value: i32)
a { Row: {1} }
b { Row: {2} }
query Rows(r: Row)
const ARC: [f32; 3] = [for i in 0..3 { i * 0.5 }];
fn half(v: f32) -> f32 { return v / 2; }
system Show in Startup {
    let pitch: f32 = 0.25;
    mut total: f32 = 0;
    for i in 0..4 {
        total += 1.0 + i * pitch;
        let spot = Spot {i, i / 4.0};
        if i < half(3) && pitch * i >= 0.25 { println("{spot.x} {spot.y} {half(i)} {360deg * i / 4}"); }
        if i % 2 == 1 && i * 2 + 1 > 6 { println("odd {i * 2} {(i / 2) as f32}"); }
    }
    for i, r in Rows { total += i * half(200); }
    let table = [10.0f32, 20.0];
    for i, v in table { total += v * i; }
    println("{total} {ARC[2]}");
}
"#;
    agrees(text, 1, "1 0.25 0.5 1.5707964\nodd 6 1\n125.5 1\n");
    refused("system S { let n = 3u32; let x = n * 0.5; }", "E3", "");
    refused(
        "system S { for i in 0..3 { let x = i / 2 * sqrt(2.0); } }",
        "E305",
        "",
    );
}
