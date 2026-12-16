use std::fmt::Write as _;

use recs::ir::{
    Boundary, Constant, EffectKind, Flow, Hir, Operation, PUBLICATION_STAGES, PublicationStage,
    RuntimeCheck, Structural, Type,
};
use recs::source::{Diagnostic, FileId, Source, Span, render_diagnostics};
use recs::{analyze, lower, parse};

fn source(text: &str) -> Source<'_> {
    Source::new(FileId(42), "conformance.ecs", text).unwrap()
}

fn compile(text: &str) -> Hir {
    lower(&source(text)).unwrap_or_else(|errors| panic!("{text}\n{errors:?}"))
}

fn rejects(text: &str, code: &str, at: &str) -> Diagnostic {
    let expected = text.find(at).unwrap() as u32;
    lower(&source(text))
        .err()
        .expect("invalid program produced a HIR")
        .into_iter()
        .find(|diagnostic| {
            diagnostic.code == code
                && diagnostic.primary.file == FileId(42)
                && diagnostic.primary.start == expected
        })
        .unwrap_or_else(|| panic!("{text}\nexpected {code} at {at:?}"))
}

#[test]
fn constant_functions_share_types_and_report_invalid_evaluations() {
    let hir = compile(
        "struct Pair(x: u32, y: u32)
         const limit: u32 = 3;
         const fn total(n: u32) -> u32 {
             if n == 0 { return 0; }
             mut pair = Pair {n, limit};
             pair.x += total(n - 1);
             return pair.x + pair.y;
         }
         const result = total(2);",
    );
    let result = hir.declarations.last().unwrap().initial_value.unwrap();
    assert!(matches!(hir.constants[result.index()], Constant::Int(9)));

    let recursive = "const fn forever() -> u32 { return forever(); } const n = forever();";
    let diagnostic = rejects(recursive, "E341", "forever();");
    assert!(!diagnostic.notes.is_empty());
    let invalid = "const fn divide(n: u32) -> u32 { return 6 / n; } const n = divide(0);";
    let diagnostic = rejects(invalid, "E307", "6 / n");
    assert_eq!(&invalid[diagnostic.notes[0].span.range()], "divide(0)");
    rejects(
        "inline fn repeat() -> u32 { return repeat(); }",
        "E342",
        "inline",
    );
    rejects(
        "mut size: u32 = 3; for x in 0..size { _ {} }",
        "E311",
        "size {",
    );
    rejects("const fn bad() { println(0); }", "E311", "println");
    rejects("for index in 0..1000001 { _ {} }", "E209", "index");
    recs::lower_compact(&source("for index in 0..1000001 { _ {} }")).unwrap();
    let overflow = source("for index in 0..65536 { for inner in 0..65536 { _ {} } }");
    let errors = recs::lower_compact(&overflow).err().unwrap();
    assert_eq!(errors[0].code, "E209");
    assert_eq!(&overflow.text()[errors[0].primary.range()], "index");
    let overflow = source("for a in 0..3000000000 { _ {} } for b in 0..3000000000 { _ {} }");
    let errors = recs::lower_compact(&overflow).err().unwrap();
    assert_eq!(errors[0].code, "E209");
    assert_eq!(&overflow.text()[errors[0].primary.range()], "b");
    recs::lower_compact(&source("for a in 0..0 { for b in 0..unknown { _ {} } }")).unwrap();

    let text = "const fn divide(n: i32) -> i32 { return 12 / n; }
                system Run { println(divide(3)); println(divide(0)); }";
    let hir = compile(text);
    assert!(hir.values.iter().any(|value| {
        matches!(value.operation, Operation::Literal(Constant::Int(4)))
            && &text[value.span.range()] == "divide(3)"
    }));
    assert!(hir.values.iter().any(|value| {
        matches!(value.operation, Operation::Call(..)) && &text[value.span.range()] == "divide(0)"
    }));
}

#[test]
fn explicit_query_bindings_are_independent_of_global_names() {
    let hir = compile(
        "relation Link()
         a { (Link, b) }
         b {}
         target {}
         query All(e: entity, (Link, as target))
         query One(e: entity, (Link, = target))
         query Any(e: entity, (Link, _))",
    );
    let counts: Vec<_> = hir
        .queries
        .iter()
        .map(|query| query.bindings.len())
        .collect();
    assert_eq!(counts, [2, 1, 1]);
    rejects(
        "relation Link() query Old((Link, target))",
        "E204",
        "target",
    );
    rejects(
        "relation Link() query Unknown((Link, = missing))",
        "E302",
        "missing",
    );
    compile(
        "struct Data(x: i32 = 0) target { Data } query Q(d: Data)
         system Scan { for &mut d in Q { d.x = 2; } }
         system Point { if let &mut d = target[Data] { d.x = 3; } }",
    );
    rejects(
        "struct Data(x: i32) query Q(d: Data) system Scan { for &d in Q { d.x = 2; } }",
        "E306",
        "d.x",
    );
}

#[test]
fn call_effects_substitute_entity_parameters_through_a_relay() {
    use recs::ir::{AccessMode, AccessRoot, EntityIdentity};

    let hir = compile(
        "struct Data(x: i32 = 0)
         destination { Data }
         fn write(e: entity) { if let d = e[Data] { d.x = 2; } }
         fn relay(e: entity) { write(e); }
         system Run { relay(destination); }",
    );
    let body = hir.analysis.bodies.last().unwrap();
    assert!(hir.effects(body.effects.clone()).any(|effect| {
        let EffectKind::Access(access, AccessMode::Write) = effect.kind else {
            return false;
        };
        matches!(hir.analysis.accesses[access.index()].root,
            AccessRoot::Data { source: EntityIdentity::Static(entity), .. } if entity.index() == 1)
    }));
}

#[test]
fn engine_types_use_regular_queries_and_constant_initializers() {
    let hir = compile(
        "use engine;
        const Identity = rotation_euler(0, 0, 0);
        first : Cube {}
        query Cubes(transform: Transform3d, Cube)
        system Spin {
            for transform in Cubes { transform.rotation = Identity; }
        }",
    );
    let value = hir.declarations[0].initial_value.unwrap();
    let Constant::Record { fields, .. } = &hir.constants[value.index()] else {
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
    rejects("use graphics;", "E208", "graphics");
    rejects(
        "use engine; system Test { key_pressed(); }",
        "E309",
        "key_pressed",
    );
    rejects(
        "use engine; screen { Window: {} } system Test { key_down(screen); }",
        "E305",
        "screen);",
    );
    rejects("screen { Window: {} }", "E302", "Window");
    rejects(
        "use engine; screen { Window: {width: 0} }",
        "E339",
        "Window",
    );
    rejects(
        "use engine; sun { DirectionalLight: {shadow_distance: 0} }",
        "E339",
        "DirectionalLight",
    );
    rejects(
        "use engine; screen { WindowInput: {} }",
        "E338",
        "WindowInput",
    );
    rejects(
        "use engine; screen { Window: {} } system Write {
            if let input = screen[WindowInput] { input.focused = true; }
        }",
        "E338",
        "input.focused",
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
        let hir = compile(&format!(
            "const low: {suffix} = {min}; const high = {max}{suffix};"
        ));
        for (decl, expected) in hir.declarations.iter().zip([min, max]) {
            assert_eq!(
                hir.constants[decl.initial_value.unwrap().index()],
                Constant::Int(expected)
            );
        }
        let overflow = format!("{}{suffix}", max + 1);
        let diagnostic = rejects(&format!("const above = {overflow};"), "E307", &overflow);
        assert_eq!(diagnostic.primary.range().len(), overflow.len());
        let underflow = (min - 1).to_string();
        let text = format!("const below: {suffix} = {underflow};");
        rejects(&text, "E307", &format!("{};", &underflow[1..]));
    }

    let hir = compile(
        "const value = -1.9 as i32; const ticks = 7 as duration; const same = \"{value}:{ticks}\" == \"-1:7ns\";",
    );
    for (decl, expected) in hir.declarations.iter().zip([
        Constant::Int(-1),
        Constant::Duration(7),
        Constant::Bool(true),
    ]) {
        assert_eq!(hir.constants[decl.initial_value.unwrap().index()], expected);
    }
    rejects("const value = 128.0 as i8;", "E307", "128.0");
    rejects("const value = 1 as bool;", "E305", "1 as");
    rejects("const value = -128i8 / -1i8;", "E307", "-128");
}

#[test]
fn scope_and_initializer_errors_preserve_witnesses() {
    let hir = compile(
        "
        fn first(flag: bool) -> i32 { if flag { return second(false); } return 1; }
        fn second(flag: bool) -> i32 { if flag { return first(false); } return 2; }
        fn idle() {}
        system Work {
            let x = 1;
            { let x = true; x; }
            x;
            idle();
        }",
    );
    assert_eq!(hir.call_groups[0], hir.call_groups[1]);
    assert_eq!(hir.declarations[2].result, Some(Type::Unit));
    assert_ne!(hir.locals[2].ty, hir.locals[3].ty);

    let text = "const value: i32 = (Data {}).x; struct Data(x: i32 = value)";
    let cycle = rejects(text, "E312", "value)");
    assert!(!cycle.notes.is_empty());
    assert!(
        cycle
            .notes
            .iter()
            .any(|note| &text[note.span.range()] == "Data {}")
    );

    let text = "mut score = 0; const cached = score;";
    let error = rejects(text, "E311", "score;");
    assert_eq!(error.help, Some("compute the value in a system in Startup"));

    rejects(
        "fn pick(a: i32) -> i32 { return a; } system Run { pick(); }",
        "E309",
        "pick();",
    );
    rejects("fn escape(v: &i32) { return &v; }", "E306", "&v");
    rejects(
        "relation Link() query Q(source: entity, (Link, as source))",
        "E301",
        "source))",
    );
    rejects(
        "relation Parent() exclusive a { (Parent, b) (Parent, c) } b {} c {}",
        "E316",
        "(Parent, c)",
    );
}

#[test]
fn verified_handoff_keeps_publication_order_and_failed_arguments() {
    let text = "
        struct Health(value: u32 = 100)
        relation Parent() exclusive acyclic
        prefab Base { Health }
        parent {}
        event Hit(target: entity, damage: u32)
        event Unused(value: i32)

        fn quotient(divisor: i32) -> i32 { return 10 / divisor; }
        system Prepare in Startup {
            let new = spawn Base {};
            new.add((Parent, parent));
            emit Hit(new, 1);
        }
        on Hit(hit) as Apply {
            if let hp = hit.target[Health] {
                hp.value -= min(hp.value, hit.damage);
                let remaining = hp.value;
            } else { stop; }
        }
        system Monitor after Apply { emit Unused(quotient(0)); }
    ";
    let source = source(text);
    let hir = analyze(&source, &parse(&source).unwrap()).unwrap();
    let mut direct = lower(&source).unwrap();
    let mut output = Vec::new();
    let mut second = Vec::new();
    hir.dump(&mut output, &source).unwrap();
    direct.dump(&mut second, &source).unwrap();
    assert_eq!(output, second);
    direct.analysis.bodies.last_mut().unwrap().publication_empty = false;
    assert_eq!(direct.verify(&source).unwrap_err().table, "bodies");

    let [(event, handler)] = hir.analysis.event_routes.as_slice() else {
        panic!("expected one event route");
    };
    let bodies = &hir.analysis.bodies;
    assert_eq!(
        bodies[handler.index()].boundary,
        Some(Boundary::EventBatch(*event))
    );
    let monitor = bodies.last().unwrap();
    assert!(monitor.publication_empty);
    assert!(hir.effects(monitor.effects.clone()).any(|effect| {
        effect.kind == EffectKind::Check(RuntimeCheck::CheckedArithmetic) && effect.via.is_some()
    }));
    assert!(
        hir.analysis
            .orders
            .iter()
            .any(|edge| edge.before == *handler && edge.after.index() == bodies.len() - 1)
    );

    let prepare = &bodies[handler.index() - 1];
    let structural: Vec<_> = hir
        .effects(prepare.direct.clone())
        .filter_map(|effect| {
            if let EffectKind::Structure(command) = effect.kind {
                Some(command)
            } else {
                None
            }
        })
        .collect();
    assert!(matches!(
        structural.as_slice(),
        [Structural::Reserve(_), Structural::Add(_)]
    ));
    let [update] = hir.analysis.proven_arithmetic.as_slice() else {
        panic!("expected a proved update");
    };
    let Flow::Assign { next, target, .. } = hir.flows[update.index()].kind else {
        panic!("expected an assignment");
    };
    let Flow::Bind(_, read, _) = hir.flows[next.index()].kind else {
        panic!("expected a read after the write");
    };
    assert!(matches!(
        (&hir.values[target.index()].operation, &hir.values[read.index()].operation),
        (Operation::Field(_, written), Operation::Field(_, field)) if written == field
    ));
    assert_eq!(
        PUBLICATION_STAGES,
        [
            PublicationStage::Structure,
            PublicationStage::TransitionWaves,
            PublicationStage::Cadences,
            PublicationStage::Derivations,
            PublicationStage::NotificationsAndEvents,
        ]
    );
}

#[test]
fn verifier_rejects_mutated_calls_source_and_facts() {
    let source = source("fn read(x: i32) -> i32 { return x; } system Run { read(1); }");
    let ast = parse(&source).unwrap();
    let copy = source.text().to_owned();
    analyze(&Source::new(source.id(), "copy.ecs", &copy).unwrap(), &ast).unwrap();
    let different = source.text().replacen("read", "next", 1);
    let wrong_text = Source::new(source.id(), "wrong.ecs", &different).unwrap();
    let errors = analyze(&wrong_text, &ast).err().unwrap();
    assert_eq!(errors[0].code, "E006");
    assert_eq!(errors[0].primary.range(), 0..0);

    let mut hir = lower(&source).unwrap();
    hir.verify(&source).unwrap();
    let call = hir
        .values
        .iter_mut()
        .find(|value| matches!(value.operation, Operation::Call(..)))
        .unwrap();
    let Operation::Call(_, args) = &mut call.operation else {
        unreachable!()
    };
    let range = args.clone();
    args.end = args.start;
    let error = hir.verify(&source).unwrap_err();
    assert_eq!(
        (error.table, error.invariant),
        ("values", "call arity mismatch")
    );
    let call = &mut hir.values[error.index];
    let Operation::Call(_, args) = &mut call.operation else {
        unreachable!()
    };
    *args = range;

    hir.analysis.bodies.pop();
    assert_eq!(hir.verify(&source).unwrap_err().table, "analysis");
    let wrong = Source::new(FileId(7), "wrong.ecs", source.text()).unwrap();
    assert_eq!(
        hir.verify(&wrong).unwrap_err().invariant,
        "invalid source span"
    );
}

#[test]
fn generated_interpolations_and_repeated_errors_keep_source_ranges() {
    let mut input = String::from("/* multibyte Ω */\r\n");
    for i in 0..128 {
        writeln!(input, "const S{i} = \"a {{\"b {{\"c {{2 + 3}}\"}}\"}}\";").unwrap();
    }
    let hir = compile(&input);
    let last = hir.declarations.last().unwrap().initial_value.unwrap();
    assert_eq!(
        hir.constants[last.index()],
        Constant::String("a b c 5".into())
    );

    let start = input.len();
    for index in 0..128 {
        writeln!(input, "const Invalid{index}: i8 = 128; // Ω").unwrap();
    }
    let source = source(&input);
    let results = lower(&source).err().unwrap();
    assert_eq!(results.len(), 33);
    assert_eq!(results.last().unwrap().code, "E002");
    let mut previous = start as u32;
    for diagnostic in &results {
        let Span { file, start, .. } = diagnostic.primary;
        assert_eq!(file, source.id());
        assert!(start > previous);
        assert_eq!(source.text().get(diagnostic.primary.range()), Some("128"));
        previous = start;
    }
    let mut rendered = String::new();
    render_diagnostics(&mut rendered, &source, &results).unwrap();
    assert!(rendered.contains("conformance.ecs:130:22"), "{rendered}");
}

#[test]
fn optional_rows_end_loans_on_control_flow_exits() {
    let hir = compile(
        "
        struct Health(value: u32)
        query Maybe(e: entity, hp: ?Health)
        system Bump {
            for e, hp in Maybe {
                if let health = hp { health.value += 1; continue; }
                if let other = e[Health] { other.value = 1; break; }
            }
        }
    ",
    );
    let scan = hir
        .flows
        .iter()
        .find_map(|node| {
            if let Flow::QueryStart { next, .. } = node.kind {
                Some(next)
            } else {
                None
            }
        })
        .unwrap();
    let Flow::QueryNext { end, .. } = hir.flows[scan.index()].kind else {
        panic!("expected a row iterator");
    };
    let resumes = hir
        .flows
        .iter()
        .filter(|node| matches!(node.kind, Flow::Leave { next, .. } if next == scan || next == end))
        .count();
    assert!(resumes >= 2, "loop exits must release their bindings");
    let presence_loans = hir
        .analysis
        .loans
        .iter()
        .filter(|loan| {
            loan.alias.is_some_and(|id| {
                matches!(hir.locals[id.index()].origin, recs::ir::Origin::Presence(_))
            })
        })
        .count();
    assert_eq!(presence_loans, 2);
    assert!(hir.analysis.alias_checks.is_empty());
}

#[test]
fn mutated_programs_keep_all_diagnostic_spans_inside_the_source() {
    let seeds = [
        include_str!("support/hit.ecs"),
        "event Hit(n: i32)\nsystem Send { emit Hit(1); }\non Hit(h) { println(h.n); }",
        "struct Life(n: i32)\nplayer { Life: {7} }\nsystem Show for (l: Life) { println(l.n); }",
    ];
    let fragments = [
        "", "{", "}", "(", "//", "/*", "\"{", "é", "🔥", "\0", "changed", "0e+",
    ];
    let mut random = 17u32;
    let mut sample = |size| {
        random = random.wrapping_mul(1664525).wrapping_add(1013904223);
        (random >> 8) as usize % size
    };
    for seed in seeds {
        for _ in 0..256 {
            let mut text = seed.to_owned();
            for _ in 0..=sample(4) {
                let offsets: Vec<_> = text
                    .char_indices()
                    .map(|(i, _)| i)
                    .chain([text.len()])
                    .collect();
                let start = sample(offsets.len());
                let end = start + sample((offsets.len() - start).min(16));
                text.replace_range(
                    offsets[start]..offsets[end],
                    fragments[sample(fragments.len())],
                );
            }
            if let Err(errors) = lower(&source(&text)) {
                assert!(!errors.is_empty());
                for error in errors {
                    for span in std::iter::once(error.primary)
                        .chain(error.notes.iter().map(|note| note.span))
                    {
                        assert_eq!(span.file, FileId(42));
                        assert!(text.get(span.range()).is_some(), "{text:?}\n{error:?}");
                    }
                }
            }
        }
    }
}
