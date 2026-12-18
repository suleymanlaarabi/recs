mod support;

use std::borrow::Cow;
use support::{FILE, fragment_context, source};

use recs::source::{Diagnostic, render_diagnostics};
use recs::syntax::ast::{
    Assign, Ast, Binary, Condition, Decl, Expr, Number, Stmt, StringPart, Unary,
};
use recs::{parse, parse_partial};

fn valid(text: &str) -> Ast<'_> {
    parse(&source(text)).unwrap_or_else(|diagnostics| panic!("{text}\n{diagnostics:?}"))
}

fn invalid(text: &str) -> Vec<Diagnostic> {
    match parse(&source(text)) {
        Ok(_) => panic!("unexpected acceptance: {text}"),
        Err(diagnostics) => diagnostics,
    }
}

#[test]
fn parses_each_rfc_fragment_and_preserves_the_main_program() {
    let rfc = include_str!("../docs/rfc.md");
    let mut fragments = rfc.split("\n```ecs\n").skip(1).peekable();
    assert!(fragments.peek().is_some());
    for fragment in fragments {
        let fragment = fragment.split_once("\n```").unwrap().0;
        let context = fragment_context(fragment.lines().next().unwrap());
        valid(&[context, &[fragment]].concat().join("\n"));
    }

    let program = recs::source::Program::load(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/scenes/port-soleil/main.ecs"
    ))
    .unwrap();
    recs::parse_compact(&program.source(FILE)).unwrap();
    let text = include_str!("support/hit.ecs");
    let input = source(text);
    let ast = valid(text);
    let (_, node) = ast
        .declarations()
        .find(|(_, node)| matches!(node.kind, Decl::Handler { .. }))
        .unwrap();
    let Decl::Handler { body, schedule, .. } = node.kind else {
        panic!("{node:?}")
    };
    let [order] = ast.orders(schedule.order) else {
        panic!("expected one ordering constraint")
    };
    assert_eq!(ast.spelling(&input, order.target.symbol), Some("Attack"));

    let [conditional] = ast.instructions(ast.block(body).kind) else {
        panic!("expected one statement")
    };
    let Stmt::If {
        condition: Condition::Let { value, .. },
        body,
        alternative: None,
    } = ast.statement(*conditional).kind
    else {
        panic!("expected if let without else")
    };
    assert!(matches!(ast.expression(value).kind, Expr::Access { .. }));
    let update = ast.instructions(ast.block(body).kind).first().unwrap();
    assert!(matches!(
        ast.statement(*update).kind,
        Stmt::Assign {
            op: Assign::Subtract,
            ..
        }
    ));
    assert_eq!(node.span.file, FILE);
}

#[test]
fn preserves_precedence_associativity_and_contiguous_nested_lists() {
    let text = "const V = -x.f(1, g(2, 3), 4) as f32 * 5 + 6 - 7 <= 8 == false && true || false;";
    let ast = valid(text);
    let (_, decl) = ast.declarations().next().unwrap();
    let Decl::Global { value, .. } = decl.kind else {
        panic!("{decl:?}")
    };
    let mut left = value;
    for expected in [
        Binary::Or,
        Binary::And,
        Binary::Equal,
        Binary::LessEqual,
        Binary::Subtract,
        Binary::Add,
        Binary::Multiply,
    ] {
        let Expr::Binary { op, left: next, .. } = ast.expression(left).kind else {
            panic!("expected {expected:?}, got {:?}", ast.expression(left));
        };
        assert_eq!(op, expected);
        left = next;
    }
    let Expr::Cast { value, .. } = ast.expression(left).kind else {
        panic!("expected conversion")
    };
    let Expr::Unary {
        op: Unary::Negate,
        arg,
    } = ast.expression(value).kind
    else {
        panic!("expected negation before cast");
    };
    let Expr::Call { callee, args } = ast.expression(arg).kind else {
        panic!("expected call")
    };
    assert!(matches!(ast.expression(callee).kind, Expr::Member { .. }));
    let [one, nested, four] = ast.args(args) else {
        panic!("expected three outer arguments")
    };
    assert_eq!(&text[ast.expression(*one).span.range()], "1");
    assert_eq!(&text[ast.expression(*four).span.range()], "4");
    let Expr::Call { args, .. } = ast.expression(*nested).kind else {
        panic!("expected nested call")
    };
    let [two, three] = ast.args(args) else {
        panic!("expected two inner arguments")
    };
    assert_eq!(&text[ast.expression(*two).span.range()], "2");
    assert_eq!(&text[ast.expression(*three).span.range()], "3");
}

#[test]
fn interpolations_share_the_original_source_and_decode_only_on_request() {
    let text = r#"const S = "café \{{pick(Box { value: "inner {time.delta}" })} end\}";"#;
    let input = source(text);
    let ast = valid(text);
    let (_, decl) = ast.declarations().next().unwrap();
    let Decl::Global { value, .. } = decl.kind else {
        panic!("{decl:?}")
    };
    let Expr::String(parts) = ast.expression(value).kind else {
        panic!("expected string")
    };
    let [head, StringPart::Interpolation(expr), tail] = ast.parts(parts) else {
        panic!("expected text, interpolation and text");
    };
    assert_eq!(head.text(&input).as_deref(), Some("café {"));
    assert_eq!(tail.text(&input).as_deref(), Some(" end}"));
    let Expr::Call { args, .. } = ast.expression(*expr).kind else {
        panic!("expected call")
    };
    let [record] = ast.args(args) else {
        panic!("expected one argument")
    };
    let Expr::Record { fields, .. } = ast.expression(*record).kind else {
        panic!("expected record")
    };
    let Expr::String(inner) = ast.expression(ast.values(fields)[0].value).kind else {
        panic!("expected nested string")
    };
    let [plain, StringPart::Interpolation(member)] = ast.parts(inner) else {
        panic!("expected nested parts")
    };
    assert!(matches!(plain.text(&input), Some(Cow::Borrowed("inner "))));
    let node = ast.expression(*member);
    assert!(matches!(node.kind, Expr::Member { .. }));
    assert_eq!(&text[node.span.range()], "time.delta");
}

#[test]
fn rejects_invalid_shapes_at_their_tokens() {
    let cases = [
        ("const X = 1e+;", "E103", "1e+"),
        ("const X = 1u128;", "E104", "u128"),
        (r#"const X = "\q";"#, "E105", r#"\q"#),
        (r#"const X = "a}";"#, "E106", "}"),
        ("struct Pos(x i32)", "E201", "i32"),
        ("tag Marker(x: u32)", "E201", "x"),
        ("const Missing = ;", "E201", ";"),
        ("fn Run(value: &mut) {}", "E201", ")"),
        ("event E(p: &Pos)", "E201", "&"),
        ("state Empty {}", "E201", "}"),
        ("prefab P : { A }", "E201", "{"),
        ("entity0 { (R entity1) }", "E201", "entity1"),
        ("query Q(p: ?!)", "E201", "!"),
        ("system S every 1s in Update {}", "E205", "in"),
        ("system S every 1s using real_time {}", "E201", "using"),
        ("system S in Update in Update {}", "E205", "in Update {}"),
        ("system S before A every 1s {}", "E205", "every"),
        ("phase P when active", "E205", "when"),
        ("on enter Game.Menu in Update {}", "E205", "in"),
        ("on E(e) every 1ms {}", "E205", "every"),
        ("relation R() exclusive exclusive", "E204", "exclusive"),
        ("const P = Pos { 1, y: 2 };", "E206", "y:"),
        ("system S { for p: Pos in Q {} }", "E207", "p: Pos"),
        ("system S { if x { stop; }; }", "E201", "; }"),
        ("system S { if let p = e[Pos { stop; } }", "E201", "{ stop;"),
        ("system S { if let p, q = e[P] {} }", "E201", "]"),
        ("system S { if let p, q = e[P,Q,R] {} }", "E201", ",R"),
        ("system S { emit E; }", "E201", ";"),
        ("derive Title for (p: Pos) { value = p.x }", "E201", "}"),
        // Ambiguous children and recursive templates are reported at the use site.
        ("tree { leaf {} leaf {} }", "E209", "leaf"),
        (
            "prefab Loop { again : Loop {} } root : Loop {}",
            "E209",
            "again",
        ),
        ("prefab Tree(size: i32) {} tree : Tree {}", "E209", "tree"),
        (
            "struct A(x: i32) prefab B { expose A.missing }",
            "E209",
            "missing",
        ),
    ];
    for (text, code, token) in cases {
        let start = text.rfind(token).unwrap();
        let diagnostics = invalid(text);
        let first = &diagnostics[0];
        assert!(
            first.code == code
                && first.primary.file == FILE
                && first.primary.start as usize == start,
            "{text}: expected {code} at {start} first, got {diagnostics:?}",
        );
    }
    let text = r#"const S = "{score"#;
    let diagnostics = invalid(text);
    let interpolation = diagnostics.iter().find(|d| d.code == "E108").unwrap();
    assert_eq!(interpolation.primary.start as usize, text.len());
    assert_eq!(
        interpolation.notes[0].span.range(),
        text.find('{').unwrap()..text.find('{').unwrap() + 1
    );
    assert_eq!(invalid("/* incomplete")[0].code, "E102");
}

#[test]
fn recovers_across_lists_blocks_and_declarations_and_bounds_nesting() {
    let text = "struct Broken(a i32, b: , c: i32)\r\nsystem S {\r\n\tlet s = \"café\" | false;\r\n}\r\nconst end = ;";
    let diagnostics = invalid(text);
    for start in [
        text.find("i32").unwrap(),
        text.find(", c").unwrap(),
        text.find('|').unwrap(),
        text.len() - 1,
    ] {
        assert!(
            diagnostics
                .iter()
                .any(|d| d.primary.start as usize == start)
        );
    }
    assert!(
        diagnostics
            .windows(2)
            .all(|pair| pair[0].primary.start <= pair[1].primary.start)
    );
    let mut output = String::new();
    render_diagnostics(&mut output, &source(text), &diagnostics).unwrap();
    assert!(output.contains("test.ecs:3:17\n"), "{output}");
    assert!(
        output.contains("   |     let s = \"café\" | false;"),
        "{output}"
    );

    // A failed inner match leaves none of its arms to the outer match.
    let text = "system S in Update {\n    match x {\n        1 => { match y { 1 => println(\"a\"), + => println(\"b\") } }\n    }\n}";
    let (ast, _) = parse_partial(&source(text));
    let Decl::System { body, .. } = ast.declarations().next().unwrap().1.kind else {
        panic!("expected system")
    };
    let [outer] = ast.instructions(ast.block(body).kind) else {
        panic!("expected one statement")
    };
    let Stmt::Match { arms, .. } = ast.statement(*outer).kind else {
        panic!("expected match")
    };
    let starts: Vec<_> = ast.arms(arms).iter().map(|arm| arm.span.start).collect();
    assert_eq!(starts, [text.find("1 =>").unwrap() as u32]);

    let deep = format!("const X = {}0{};", "f(".repeat(4096), ")".repeat(4096));
    let diagnostics = invalid(&deep);
    assert!(diagnostics.iter().any(|d| d.code == "E202"));
    assert!(diagnostics.len() <= 33);

    let flat = format!("const X = {}0;", "1+".repeat(4096));
    let ast = valid(&flat);
    let Decl::Global { value, .. } = ast.declarations().next().unwrap().1.kind else {
        panic!("expected constant")
    };
    assert!(matches!(
        ast.expression(value).kind,
        Expr::Binary {
            op: Binary::Add,
            ..
        }
    ));
}

#[test]
fn parses_numeric_units_and_the_full_scheduling_clause_sequence() {
    let text = "state Game { Playing }\nstruct Item(count: u32)\nderive show = true;\nphase Rows after Update\n\
        system Refresh in Rows for (item: Item) every 1.25ms when Game.Playing && changed (item.count, show) before Draw after Add {}\n\
        system Add in Rows {}\nsystem Draw in Rows {}";
    let ast = valid(text);
    let Decl::System { schedule, .. } = ast.declarations().nth(4).unwrap().1.kind else {
        panic!("expected system")
    };
    assert_eq!(ast.orders(schedule.order).len(), 2);
    assert_eq!(ast.terms(schedule.query.unwrap()).len(), 1);
    let cadence = schedule.cadence.unwrap();
    let period = ast.expression(cadence.period);
    assert!(matches!(period.kind, Expr::Number(Number::Milliseconds)));
    assert_eq!(&text[period.span.range()], "1.25ms");
    let Expr::Binary {
        op: Binary::And,
        right,
        ..
    } = ast.expression(schedule.condition.unwrap()).kind
    else {
        panic!("expected combined activation and trigger");
    };
    let Expr::Changed(paths) = ast.expression(right).kind else {
        panic!("expected change sources")
    };
    assert_eq!(ast.args(paths).len(), 2);
}
