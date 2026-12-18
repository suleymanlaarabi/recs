mod support;

use recs::ir::{Constant, Flow, Match, Operation, StaticKey, Type};
use recs::source::{FileId, Source};
use recs::{ir::Hir, lower};

fn source(text: &str) -> Source<'_> {
    Source::new(FileId(7), "test.ecs", text).unwrap()
}

fn valid(text: &str) -> Hir {
    lower(&source(text)).unwrap_or_else(|errors| panic!("{text}\n{errors:?}"))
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
    let program =
        recs::source::Program::load(concat!(env!("CARGO_MANIFEST_DIR"), "/scenes/port-soleil/main.ecs")).unwrap();
    recs::lower_compact(&program.source(FileId(7))).unwrap();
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
    let constant =
        |index: usize| &hir.constants[hir.declarations[index].initial_value.unwrap().index()];
    assert_eq!(constant(0), &Constant::String("-128:1ns".into()));
    assert_eq!(constant(1), &Constant::Int(-128));
    assert_eq!(constant(2), &Constant::Duration(1));
    assert_eq!(constant(3), &Constant::Bool(false));
    let entity = &hir.declarations[6];
    let inherited = hir.initial_entries[entity.initial_entries.start as usize + 1];
    assert!(matches!(inherited.key, StaticKey::Pair(_, target) if target.index() == 8));
    assert_eq!(
        constant(9),
        &Constant::Entity(match inherited.key {
            StaticKey::Pair(_, target) => target,
            _ => unreachable!(),
        })
    );
    assert!(matches!(
        hir.terms.last().unwrap().selector,
        Match::Pair {
            target: Some(_),
            ..
        }
    ));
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
}

#[test]
fn keeps_expression_and_derived_float_equality_distinct() {
    let hir = valid(
        "const a = 0.0; const b = -0.0; const c = a == b;
         const d = (18446744073709551615ns).seconds();
         const e = min(0.0, -0.0); const f = max(0.0, -0.0);",
    );
    let a = hir.declarations[0].initial_value.unwrap();
    let b = hir.declarations[1].initial_value.unwrap();
    let c = hir.declarations[2].initial_value.unwrap();
    assert_eq!(hir.constants[c.index()], Constant::Bool(true));
    assert!(hir.equal(a, b));
    assert!(!hir.same_derived_value(a, b));
    let result = |index: usize| hir.declarations[index].initial_value.unwrap();
    assert_eq!(
        hir.constants[result(3).index()],
        Constant::F64("18446744073.709551615".parse().unwrap()),
    );
    assert!(hir.same_derived_value(b, result(4)));
    assert!(hir.same_derived_value(a, result(5)));
}

#[test]
fn return_paths_use_prepared_immutable_conditions() {
    valid(
        "fn value() -> i32 { if !disabled { return 1; } }
         fn wait() -> i32 { while !false { continue; } }
         const disabled = 1 == 2;",
    );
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
        ("mut a = 1; const b = a;", "E311", "a;"),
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
        (
            "relation Rel() acyclic a { (Rel, b) } b { (Rel, a) }",
            "E316",
            "(Rel, a)",
        ),
        ("struct Data(x: i32) a { Data: {} }", "E313", "{}"),
        (
            "struct Data(x: i32) query Q(d: ?Data) system Run { for d in Q { d.x; } }",
            "E306",
            "d.x",
        ),
        (
            "struct Data(x: i32) fn f(d: Data) {} system Run { for d: Data { f(d); } }",
            "E306",
            "d);",
        ),
    ];
    for (text, code, token) in cases {
        let start = text.find(token).unwrap();
        let errors = lower(&source(text))
            .err()
            .unwrap_or_else(|| panic!("accepted {text}"));
        assert!(
            errors.iter().any(|e| e.code == code
                && e.primary.range().start == start
                && e.primary.file == FileId(7)),
            "{text}, expected {code} at {start}, got {errors:?}"
        );
    }
}

#[test]
fn lowers_long_flat_chains_and_forward_dependencies() {
    use std::fmt::Write;
    let mut input = format!("const sum = {}0;\n", "1+".repeat(4096));
    for index in 0..4096 {
        writeln!(input, "fn F{index}() {{ return F{}(); }}", index + 1).unwrap();
    }
    input.push_str("fn F4096() { return sum; }");
    let hir = valid(&input);
    assert_eq!(
        hir.constants[hir.declarations[0].initial_value.unwrap().index()],
        Constant::Int(4096)
    );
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
