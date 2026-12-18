mod support;

use recs::ir::{Constant, Flow, Match, Operation, StaticKey, Type};
use recs::lower;
use support::{FILE, rejects, source, valid};

fn initial(hir: &recs::ir::Hir, index: usize) -> &Constant {
    &hir.constants[hir.declarations[index].initial_value.unwrap().index()]
}

#[test]
fn lowers_the_rfc_examples_and_example_program() {
    for section in include_str!("../docs/rfc.md").split("\n```ecs\n").skip(1) {
        let fragment = section.split_once("\n```").unwrap().0;
        let context = support::fragment_context(fragment.lines().next().unwrap());
        let input = [context, &[fragment]].concat().join("\n");
        if let Some((cycle, query)) = fragment.split_once("query Impossible") {
            let errors = lower(&source(cycle)).err().unwrap();
            let [error] = errors.as_slice() else {
                panic!("{errors:?}");
            };
            assert_eq!(error.code, "E324");
            assert_eq!(&cycle[error.primary.range()], "after B");
            assert_eq!(&cycle[error.notes[0].span.range()], "after A");
            assert_eq!(
                error.help,
                Some("change or remove one of the constraints in the cycle")
            );

            let input = format!("struct Position(x: f32)\nquery Impossible{query}");
            let errors = lower(&source(&input)).err().unwrap();
            let [error] = errors.as_slice() else {
                panic!("{errors:?}");
            };
            assert_eq!(error.code, "E314");
            assert_eq!(&input[error.primary.range()], "!Position");
            assert_eq!(&input[error.notes[0].span.range()], "Position");
        } else {
            valid(&input);
        }
    }
    let program = recs::source::Program::load(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/scenes/port-soleil/main.ecs"
    ))
    .unwrap();
    recs::lower_compact(&program.source(FILE)).unwrap();
    let hir = valid(include_str!("support/hit.ecs"));
    assert!(
        hir.flows
            .iter()
            .any(|node| matches!(node.kind, Flow::Present { .. }))
    );
    assert!(hir.flows.iter().any(|node| matches!(
        node.kind,
        Flow::Assign {
            op: recs::syntax::ast::Assign::Subtract,
            ..
        }
    )));
}

#[test]
fn prepares_dependency_order_defaults_and_symbolic_targets() {
    let hir = valid(
        r#"
const label = "{number}:{DurationValue}";
const number: i8 = -128;
const DurationValue = 0.000001ms;
const off = false && (1 / 0 == 0);
struct Data(value: i8 = number)
relation Parent() acyclic exclusive
a : Template { Data: { value: -1 } }
prefab Template { Data: {} (Parent, b) }
b {}
mut selected = b;
query Q(d: Data, (Parent, = b))
"#,
    );
    assert_eq!(initial(&hir, 0), &Constant::String("-128:1ns".into()));
    assert_eq!(initial(&hir, 1), &Constant::Int(-128));
    assert_eq!(initial(&hir, 2), &Constant::Duration(1));
    assert_eq!(initial(&hir, 3), &Constant::Bool(false));
    let entity = &hir.declarations[6];
    let inherited = hir.initial_entries[entity.initial_entries.start as usize + 1];
    let StaticKey::Pair(_, target) = inherited.key else {
        panic!("expected an inherited pair");
    };
    assert_eq!(target.index(), 8);
    assert_eq!(initial(&hir, 9), &Constant::Entity(target));
    assert!(matches!(
        hir.terms.last().unwrap().selector,
        Match::Pair {
            target: Some(_),
            ..
        }
    ));

    // Query bindings never resolve to a global entity of the same name.
    let hir = valid(
        "relation Link()\n         a { (Link, b) }\n         b {}\n         target {}\n         query All(e: entity, (Link, as target))\n         query One(e: entity, (Link, = target))\n         query Any(e: entity, (Link, _))",
    );
    let counts: Vec<_> = hir
        .queries
        .iter()
        .map(|query| query.bindings.len())
        .collect();
    assert_eq!(counts, [2, 1, 1]);
    valid(
        "struct Data(x: i32 = 0) target { Data } query Q(d: Data)\n         system Scan { for &mut d in Q { d.x = 2; } }\n         system Point { if let &mut d = target[Data] { d.x = 3; } }",
    );
}

#[test]
fn infers_forward_projection_fields_and_contextual_returns() {
    let hir = valid(
        r#"
derive A for (b: B) {
    result = b.seed;
    seed = 4u32;
}
tag Marker()
derive B for (Marker) {
    result = 4u32;
    seed = 5u32;
}
fn pick(flag: bool) {
    if flag { return 0; }
    return 1u32;
}
fn read(value: &A) {
    return min(1, value.result);
}
fn loops() -> i32 {
    while true { return 1; }
}
"#,
    );
    let ty = Type::Int {
        signed: false,
        bits: 32,
    };
    assert!(
        hir.fields
            .iter()
            .all(|field| field.ty == ty && field.projection_value.is_some())
    );
    assert_eq!(hir.declarations[3].result, Some(ty));
    assert_eq!(hir.declarations[4].result, Some(ty));

    // Return paths use immutable conditions declared later.
    valid(
        "fn value() -> i32 { if !disabled { return 1; } }\n         fn wait() -> i32 { while !false { continue; } }\n         const disabled = 1 == 2;",
    );

    // Long flat chains and forward call chains lower without recursion limits.
    use std::fmt::Write;
    let mut input = format!("const sum = {}0;\n", "1+".repeat(4096));
    for index in 0..4096 {
        writeln!(input, "fn F{index}() {{ return F{}(); }}", index + 1).unwrap();
    }
    input.push_str("fn F4096() { return sum; }");
    let hir = valid(&input);
    assert_eq!(initial(&hir, 0), &Constant::Int(4096));
    assert_eq!(
        hir.declarations[1].result,
        Some(Type::Int {
            signed: true,
            bits: 32
        })
    );
    assert!(
        hir.values
            .iter()
            .any(|value| matches!(value.operation, Operation::Call(..)))
    );
}

#[test]
fn checked_integer_boundaries_and_numeric_conversions() {
    for (suffix, min, max) in [
        ("i8", i8::MIN as i128, i8::MAX as i128),
        ("i16", i16::MIN as i128, i16::MAX as i128),
        ("i32", i32::MIN as i128, i32::MAX as i128),
        ("i64", i64::MIN as i128, i64::MAX as i128),
        ("u8", 0, u8::MAX as i128),
        ("u16", 0, u16::MAX as i128),
        ("u32", 0, u32::MAX as i128),
        ("u64", 0, u64::MAX as i128),
    ] {
        let hir = valid(&format!(
            "const low: {suffix} = {min}; const high = {max}{suffix};"
        ));
        assert_eq!(initial(&hir, 0), &Constant::Int(min), "{suffix}");
        assert_eq!(initial(&hir, 1), &Constant::Int(max), "{suffix}");
        let overflow = format!("{}{suffix}", max + 1);
        let diagnostic = rejects(&format!("const above = {overflow};"), "E307", &overflow);
        assert_eq!(diagnostic.primary.range().len(), overflow.len());
        let underflow = (min - 1).to_string();
        let text = format!("const below: {suffix} = {underflow};");
        rejects(&text, "E307", &format!("{};", &underflow[1..]));
    }

    let hir = valid(
        "const value = -1.9 as i32; const ticks = 7 as duration; const same = \"{value}:{ticks}\" == \"-1:7ns\";",
    );
    assert_eq!(initial(&hir, 0), &Constant::Int(-1));
    assert_eq!(initial(&hir, 1), &Constant::Duration(7));
    assert_eq!(initial(&hir, 2), &Constant::Bool(true));
    rejects("const value = 128.0 as i8;", "E307", "128.0");
    rejects("const value = 1 as bool;", "E305", "1 as");
    rejects("const value = -128i8 / -1i8;", "E307", "-128");
    rejects("const value = abs(-128i8);", "E307", "abs(");

    let hir = valid(
        "const a = abs(-7); const b = abs(-0.5f32); const c = abs(3u8);\n         const d = clamp(12, 0, 10); const e = clamp(-0.25, 0, 1);",
    );
    assert_eq!(initial(&hir, 0), &Constant::Int(7));
    assert_eq!(initial(&hir, 1), &Constant::F32(0.5));
    assert_eq!(initial(&hir, 2), &Constant::Int(3));
    assert_eq!(initial(&hir, 3), &Constant::Int(10));
    assert_eq!(initial(&hir, 4), &Constant::F64(0.0));

    // `==` treats signed zeros as equal; derived values keep them distinct.
    let hir = valid(
        "const a = 0.0; const b = -0.0; const c = a == b;\n         const d = (18446744073709551615ns).seconds();\n         const e = min(0.0, -0.0); const f = max(0.0, -0.0);",
    );
    let value = |index: usize| hir.declarations[index].initial_value.unwrap();
    assert_eq!(initial(&hir, 2), &Constant::Bool(true));
    assert!(hir.equal(value(0), value(1)));
    assert!(!hir.same_derived_value(value(0), value(1)));
    assert_eq!(
        initial(&hir, 3),
        &Constant::F64("18446744073.709551615".parse().unwrap()),
    );
    assert!(hir.same_derived_value(value(1), value(4)));
    assert!(hir.same_derived_value(value(0), value(5)));
}

#[test]
fn constant_functions_share_types_and_report_invalid_evaluations() {
    let hir = valid(
        "struct Pair(x: u32, y: u32)\n         const limit: u32 = 3;\n         const fn total(n: u32) -> u32 {\n             if n == 0 { return 0; }\n             mut pair = Pair {n, limit};\n             pair.x += total(n - 1);\n             return pair.x + pair.y;\n         }\n         const result = total(2);",
    );
    let result = hir.declarations.last().unwrap().initial_value.unwrap();
    assert!(matches!(hir.constants[result.index()], Constant::Int(9)));

    let recursive = "const fn forever() -> u32 { return forever(); } const n = forever();";
    let diagnostic = rejects(recursive, "E341", "forever();");
    assert!(!diagnostic.notes.is_empty());
    let invalid = "const fn divide(n: u32) -> u32 { return 6 / n; } const n = divide(0);";
    let diagnostic = rejects(invalid, "E307", "6 / n");
    assert_eq!(&invalid[diagnostic.notes[0].span.range()], "divide(0)");
    for (text, code, token) in [
        (
            "inline fn repeat() -> u32 { return repeat(); }",
            "E342",
            "inline",
        ),
        (
            "mut size: u32 = 3; for x in 0..size { _ {} }",
            "E311",
            "size {",
        ),
        ("const fn bad() { println(0); }", "E311", "println"),
        ("for index in 0..1000001 { _ {} }", "E209", "index"),
    ] {
        rejects(text, code, token);
    }

    // The compact pipeline expands large generated worlds but still bounds their total size.
    recs::lower_compact(&source("for index in 0..1000001 { _ {} }")).unwrap();
    recs::lower_compact(&source("for a in 0..0 { for b in 0..unknown { _ {} } }")).unwrap();
    for (text, token) in [
        (
            "for index in 0..65536 { for inner in 0..65536 { _ {} } }",
            "index",
        ),
        (
            "for a in 0..3000000000 { _ {} } for b in 0..3000000000 { _ {} }",
            "b",
        ),
    ] {
        let errors = recs::lower_compact(&source(text)).err().unwrap();
        assert_eq!(errors[0].code, "E209", "{text}");
        assert_eq!(&text[errors[0].primary.range()], token, "{text}");
    }

    // A call that fails at compile time stays a run-time call.
    let text = "const fn divide(n: i32) -> i32 { return 12 / n; }\n                system Run { println(divide(3)); println(divide(0)); }";
    let hir = valid(text);
    assert!(hir.values.iter().any(|value| {
        matches!(value.operation, Operation::Literal(Constant::Int(4)))
            && &text[value.span.range()] == "divide(3)"
    }));
    assert!(hir.values.iter().any(|value| {
        matches!(value.operation, Operation::Call(..)) && &text[value.span.range()] == "divide(0)"
    }));
}

#[test]
fn engine_types_use_regular_queries_and_constant_initializers() {
    let hir = valid(
        "use engine;\n        const Identity = rotation_euler(0, 0, 0);\n        first : Cube {}\n        query Cubes(transform: Transform3d, Cube)\n        system Spin {\n            for transform in Cubes { transform.rotation = Identity; }\n        }",
    );
    let Constant::Record { fields, .. } = initial(&hir, 0) else {
        panic!("expected a prepared rotation");
    };
    let values: Vec<_> = fields
        .clone()
        .map(|field| &hir.constants[hir.constant_fields[field as usize].index()])
        .collect();
    assert_eq!(
        values,
        [
            &Constant::F32(0.0),
            &Constant::F32(0.0),
            &Constant::F32(0.0),
            &Constant::F32(1.0)
        ]
    );
    for (text, code, token) in [
        ("use graphics;", "E208", "graphics"),
        (
            "use engine; system Test { key_pressed(); }",
            "E309",
            "key_pressed",
        ),
        (
            "use engine; screen { Window: {} } system Test { key_down(screen); }",
            "E305",
            "screen);",
        ),
        ("screen { Window: {} }", "E302", "Window"),
        (
            "use engine; screen { Window: {width: 0} }",
            "E339",
            "Window",
        ),
        (
            "use engine; sun { DirectionalLight: {shadow_distance: 0} }",
            "E339",
            "DirectionalLight",
        ),
        (
            "use engine; screen { WindowInput: {} }",
            "E338",
            "WindowInput",
        ),
        (
            "use engine; screen { Window: {} } system Write {\n                if let input = screen[WindowInput] { input.focused = true; }\n            }",
            "E338",
            "input.focused",
        ),
    ] {
        rejects(text, code, token);
    }
}

#[test]
fn scope_and_initializer_errors_preserve_witnesses() {
    let hir = valid(
        "fn first(flag: bool) -> i32 { if flag { return second(false); } return 1; }\n         fn second(flag: bool) -> i32 { if flag { return first(false); } return 2; }\n         fn idle() {}\n         system Work {\n             let x = 1;\n             { let x = true; x; }\n             x;\n             idle();\n         }",
    );
    assert_eq!(hir.call_groups[0], hir.call_groups[1]);
    assert_eq!(hir.declarations[2].result, Some(Type::Unit));
    assert_ne!(hir.locals[2].ty, hir.locals[3].ty);

    let text = "const value: i32 = (Data {}).x; struct Data(x: i32 = value)";
    let cycle = rejects(text, "E312", "value)");
    assert!(
        cycle
            .notes
            .iter()
            .any(|note| &text[note.span.range()] == "Data {}")
    );

    let error = rejects("mut score = 0; const cached = score;", "E311", "score;");
    assert_eq!(error.help, Some("compute the value in a system in Startup"));
}

#[test]
fn rejects_semantic_errors_at_the_relevant_source() {
    let cases = [
        (
            "tag A() e {} system S { if let a,b = e[A,A] {} }",
            "E301",
            "A]",
        ),
        (
            "struct A(x: i32) tag B() e {} system S { if let &a,b = e[A,B] { a.x = 2; } }",
            "E306",
            "a.x",
        ),
        ("const C = missing;", "E302", "missing"),
        ("system Run { let x = 1; let x = 2; }", "E301", "x = 2"),
        (
            "relation Link() query Q(source: entity, (Link, as source))",
            "E301",
            "source))",
        ),
        (
            "relation Link() query Old((Link, target))",
            "E204",
            "target",
        ),
        (
            "relation Link() query Unknown((Link, = missing))",
            "E302",
            "missing",
        ),
        (
            "fn pick(a: i32) -> i32 { return a; } system Run { pick(); }",
            "E309",
            "pick();",
        ),
        ("fn escape(v: &i32) { return &v; }", "E306", "&v"),
        (
            "fn a() { return b(); } fn b() -> i32 { return a(); }",
            "E312",
            "fn a",
        ),
        ("const a: i32 = b; const b: i32 = a;", "E312", "a;"),
        (
            "struct Data(value: Data = Data {}) const a = Data {};",
            "E312",
            "Data {}",
        ),
        ("const a: i8 = 128;", "E307", "128"),
        ("const a = 0.01ns;", "E307", "0.01ns"),
        ("const a = (0.0 / 0.0) as i32;", "E307", "(0.0"),
        ("const a = 1 / 0;", "E307", "1 /"),
        (
            "fn f(a: bool) -> i32 { if a { return 1; } }",
            "E310",
            "{ if",
        ),
        (
            "mut enabled = true; fn f() -> i32 { if enabled { return 1; } }",
            "E310",
            "{ if",
        ),
        (
            "fn f() -> i32 { while !false { break; } }",
            "E310",
            "{ while",
        ),
        ("system Run { break; }", "E310", "break"),
        ("tag Foo() query Q(Foo, !Foo)", "E314", "!Foo"),
        (
            "relation Link() derive View for ((Link, as target)) { n = 0; }",
            "E314",
            "(Link",
        ),
        ("struct Data(x: i32) a { Data: {} }", "E313", "{}"),
        (
            "struct Data(x: i32) query Q(d: ?Data) system Run { for d in Q { d.x; } }",
            "E306",
            "d.x",
        ),
        (
            "struct Data(x: i32) query Q(d: Data) system Scan { for &d in Q { d.x = 2; } }",
            "E306",
            "d.x",
        ),
        (
            "struct Data(x: string) fn f(d: Data) {} system Run { for d: Data { f(d); } }",
            "E306",
            "d);",
        ),
        (
            "enum D { A, B, C } fn f(d: D) -> i32 { match d { A => return 1, B => return 2, } }",
            "E346",
            "match",
        ),
        (
            "const T: [i32; 3] = [1, 2, 3]; const X: i32 = T[4];",
            "E347",
            "4]",
        ),
        (
            "enum D { A, B } fn f(d: D) -> i32 { match d { 7 => return 1, _ => return 2, } }",
            "E305",
            "7 =>",
        ),
        (
            "enum D { A, B, C, E, F, G } const T: [i32; 4] = [1, 2, 3, 4]; fn f(d: D) -> i32 { return T[d]; }",
            "E305",
            "d];",
        ),
        // A constant length is known before the constants are prepared.
        (
            "const T: [i32; N] = [1, 2, 3]; const N: u32 = M + 1; const M: u32 = 2; const X: i32 = T[5];",
            "E347",
            "5]",
        ),
        (
            "struct V(x: f32) system S { let v = V {1} + 1; }",
            "E344",
            "V {1} + 1",
        ),
    ];
    for (text, code, token) in cases {
        rejects(text, code, token);
    }
}
