mod support;

use std::fmt::Write as _;

use recs::ir::{
    Boundary, Constant, EffectKind, Flow, Operation, PUBLICATION_STAGES, PublicationStage,
    RuntimeCheck, Structural,
};
use recs::source::{FileId, Source, Span, render_diagnostics};
use recs::{analyze, lower, parse};
use support::{FILE, source, valid};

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

    // The verifier rejects a changed source, mutated calls and missing facts.
    {
        let source =
            support::source("fn read(x: i32) -> i32 { return x; } system Run { read(1); }");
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
        let wrong = Source::new(FileId(8), "wrong.ecs", source.text()).unwrap();
        assert_eq!(
            hir.verify(&wrong).unwrap_err().invariant,
            "invalid source span"
        );
    }
}

#[test]
fn generated_interpolations_and_repeated_errors_keep_source_ranges() {
    let mut input = String::from("/* multibyte Ω */\r\n");
    for i in 0..128 {
        writeln!(input, "const S{i} = \"a {{\"b {{\"c {{2 + 3}}\"}}\"}}\";").unwrap();
    }
    let hir = valid(&input);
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
    assert!(rendered.contains("test.ecs:130:22"), "{rendered}");

    // Random edits of valid programs never produce a span outside the source.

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
            if let Err(errors) = lower(&support::source(&text)) {
                assert!(!errors.is_empty());
                for error in errors {
                    for span in std::iter::once(error.primary)
                        .chain(error.notes.iter().map(|note| note.span))
                    {
                        assert_eq!(span.file, FILE);
                        assert!(text.get(span.range()).is_some(), "{text:?}\n{error:?}");
                    }
                }
            }
        }
    }
}
