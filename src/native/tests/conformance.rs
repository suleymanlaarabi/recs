use super::*;

#[test]
fn stop_finishes_the_current_stage_from_every_origin() {
    for (origin, ticks, frames) in [
        ("hook", 3, 0),
        ("startup", 3, 0),
        ("system", 3, 1),
        ("handler", 3, 1),
        ("shutdown", 2, 2),
    ] {
        let stop = |site| if origin == site { "stop; stop;" } else { "" };
        let text = format!(
            r#"
enum ModeState {{ Initial }}
resource Mode(state: ModeState = Initial)
event Ping()
on enter Mode.state.Initial {{ println("hook"); {} }}
system Start in Startup {{ println("start"); {} }}
system Frame {{ println("frame"); emit Ping; {} }}
on Ping(p) as Handle after Frame {{ println("event"); {} }}
phase Draw after Update
system Present in Draw {{ println("draw"); }}
system End in Shutdown {{ println("end"); {} }}
system Last in Shutdown after End {{ println("last"); }}
"#,
            stop("hook"),
            stop("startup"),
            stop("system"),
            stop("handler"),
            stop("shutdown")
        );
        check(
            &text,
            ticks,
            1,
            &format!(
                "hook\nstart\n{}end\nlast\n",
                "frame\nevent\ndraw\n".repeat(frames)
            ),
        );
    }
}

#[test]
fn transition_waves_count_the_budget_and_reject_conflicts() {
    let mut text = String::from(
        r#"
enum ModeState { A, B, C }
resource Mode(state: ModeState = A)
tag Row()
resource Var(enabled: bool = true)
on enter Mode.state.A { transition Mode.state -> A; transition Mode.state -> B; }
on exit Mode.state.A { println("exit A"); }
on enter Mode.state.B { transition Mode.state -> C; }
on exit Mode.state.B { println("exit B"); }
on enter Mode.state.C { println("enter C"); }
system Start in Startup { if Var.enabled { transition Mode.state -> B; } }
system End in Shutdown { if Var.enabled { transition Mode.state -> B; } }
on changed(Var.enabled) as Visit { for Row { println("row"); } }
"#,
    );
    for n in 0..16 {
        writeln!(text, "row{n} {{ Row }}").unwrap();
        writeln!(text, "on enter Mode.state.C as Hook{n} {{}}").unwrap();
    }
    let source = source(&text);
    for limit in [1, 2, 3] {
        let mut hir = crate::lower(&source).unwrap_or_else(|e| panic!("{e:?}"));
        hir.analysis.defaults.max_transition_waves = limit;
        let module = ecs::Module::new(&hir).unwrap();
        let mut machine = oracle::Machine::new(&module);
        let result = machine.run(&module, 1, 1, 8, |_, _| {});
        let expected = if limit < 3 {
            assert_eq!(result.unwrap_err().code, "R014");
            if limit == 1 { "" } else { "exit A\n" }.to_owned()
        } else {
            result.unwrap();
            format!(
                "exit A\nexit B\nenter C\nexit B\nenter C\n{}exit B\nenter C\n",
                "row\n".repeat(16)
            )
        };
        assert_eq!(machine.stdout, expected);
        for output in OPTIMIZATIONS.map(|opt| {
            super::super::codegen::run_source(
                &text,
                opt,
                &["--ticks", "1"],
                std::num::NonZeroU32::new(limit),
            )
        }) {
            assert_eq!(output.stdout, expected.as_bytes());
            if limit < 3 {
                assert_eq!(output.status.code(), Some(1));
                assert!(String::from_utf8_lossy(&output.stderr).contains("error[R014]"));
            } else {
                success(output);
            }
        }
    }

    // Ordered exit hooks may request conflicting targets in one wave.
    check_run(
        r#"
enum ModeState { A, B, C, D }
resource Mode(state: ModeState = A)
resource Var(active: bool = true)
system Start in Startup { transition Mode.state -> B; }
on exit Mode.state.A as First { if Var.active { transition Mode.state -> C; } println("first"); }
on exit Mode.state.A as Second after First { if Var.active { transition Mode.state -> D; } println("second"); }
on exit Mode.state.B { println("unexpected"); }
"#,
        0,
        1,
        "first\nsecond\n",
        Some(("R012", "transition Mode.state -> D")),
    );
}

#[test]
fn generated_structural_programs_match_at_each_publication() {
    let seeds: Vec<u32> = (0..8).collect();
    each_case(&seeds, |&seed| {
        let mut random = seed;
        let mut text = String::from("struct Value(n: i32)\na {}\nb {}\nc {}\n");
        let mut values = [None; 3];
        let mut expected = String::new();
        for step in 0..6 {
            let order = if step == 0 {
                String::new()
            } else {
                format!(" after Read{}", step - 1)
            };
            writeln!(text, "system Edit{step} in Startup{order} {{").unwrap();
            for _ in 0..4 {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                let index = (random >> 16) as usize % 3;
                let name = ["a", "b", "c"][index];
                if random >> 29 < 3 {
                    writeln!(text, "{name}.remove(Value);").unwrap();
                    values[index] = None;
                } else {
                    let n = random >> 24;
                    writeln!(text, "{name}.add(Value, {{{n}}});").unwrap();
                    values[index] = Some(n);
                }
            }
            writeln!(text, "}}\nsystem Read{step} in Startup after Edit{step} {{").unwrap();
            for (name, value) in ["a", "b", "c"].into_iter().zip(values) {
                writeln!(
                    text,
                    "if let v = {name}[Value] {{ println(v.n); }} else {{ println(-1); }}"
                )
                .unwrap();
                writeln!(expected, "{}", value.map_or(-1, i64::from)).unwrap();
            }
            text.push_str("}\n");
        }
        check(&text, 0, 1, &expected);
    });
}

#[test]
fn event_batches_publish_at_their_slot_boundaries() {
    let cases: &[(&str, &str, u64, u64, &str)] = &[
        (
            "captured_damage_batches_publish_removal_between_producers",
            r#"
struct Health(value: i32)
relation Hit(amount: i32)
a { (Hit, victim): {10} (Hit, other): {3} }
b { (Hit, victim): {10} }
victim { Health: {100} }
other { Health: {20} }
event Impact(target: entity, amount: i32)
system Attack in Startup {
    for source: entity, hit: (Hit, as to) {
        if source != to { emit Impact {to, hit.amount}; }
    }
}
system Next in Startup after Attack { emit Impact {victim, 1}; }
on Impact(i) {
    if let h = i.target[Health] {
        h.value -= i.amount;
        if i.target == victim { println(h.value); i.target.remove(Health); }
    } else { println("gone"); }
}
system Read in Shutdown { if let h = other[Health] { println(h.value); } }
"#,
            1,
            1,
            "90\n80\ngone\n17\n",
        ),
        (
            "changed_batch_shares_a_window_until_publication",
            r#"
struct Data(n: i32)
row { Data: {5} }
query Pending(d: changed Data)
fn first() -> i32 {
    mut n = 0;
    for d in Pending { n = d.n; break; }
    return n;
}
event Read(index: i32)
system Send in Startup { emit Read {1}; emit Read {2}; }
system Next in Startup after Send { emit Read {3}; }
system Last in Startup after Next { emit Read {4}; }
on Read(r) {
    println("{r.index}/{first()}");
    if r.index == 1 { if let d = row[Data] { d.n = 9; } }
    println(first());
}
"#,
            1,
            1,
            "1/5\n9\n2/9\n9\n3/9\n9\n4/0\n0\n",
        ),
        (
            "periodic_handler_keeps_owned_batches_until_a_step_or_shutdown",
            r#"
phase Slow every 3ns after Update
event Message(label: string)
resource Var(tick: i32 = 0)
system Send { Var.tick += 1; emit Message {"tick {Var.tick}"}; }
on Message(m) as Read in Slow { println("{m.label} at {Var.tick}"); }
system End in Shutdown { emit Message {"end {Var.tick}"}; println("end"); }
"#,
            4,
            1,
            "tick 1 at 3\ntick 2 at 3\ntick 3 at 3\nend\n",
        ),
        (
            "empty_publications_do_not_evaluate_event_guards_or_start_chains",
            r#"
event Start(value: i32)
event Next(value: i32)
resource Var(frame: i32 = 0)
fn accept() -> bool { println("accept {Var.frame}"); return true; }
system Produce {
    Var.frame += 1;
    if Var.frame == 2 { emit Start {7}; }
}
on Start(s) as First when accept() after Produce { emit Next {s.value + 1}; }
on Next(n) as Second after First { println("{Var.frame}/{n.value}"); }
system Finish after Second { println("done {Var.frame}"); }
"#,
            3,
            1,
            "done 1\naccept 2\n2/8\ndone 2\ndone 3\n",
        ),
    ];
    each_case(cases, |&(_, text, ticks, period, expected)| {
        check(text, ticks, period, expected);
    });
}

#[test]
fn frame_order_and_reactions_match_the_oracle() {
    let cases: &[(&str, &str, u64, u64, &str)] = &[
        (
            "deadline_group_precedes_ui_capture_and_one_render",
            r#"
event Step(at: duration)
system Ten every 10ms { println("ten {time.elapsed}"); }
system Accelerate every 16ms before Integrate { println("acc {time.elapsed}"); }
system Integrate every 16ms { println("int {time.elapsed}"); emit Step {time.elapsed}; }
system UI after Integrate { println("ui"); }
on Step(s) as Capture after UI { println("step {s.at}"); }
phase Render after Update
system Draw in Render { println("draw"); }
"#,
            1,
            32000000,
            "ten 10000000ns\nacc 16000000ns\nint 16000000ns\nten 20000000ns\nten 30000000ns\nacc 32000000ns\nint 32000000ns\nui\nstep 16000000ns\nstep 32000000ns\ndraw\n",
        ),
        (
            "derived_readers_and_ui_keep_their_order_across_pause",
            r#"
enum ModeState { Menu, Playing, Paused }
resource Mode(state: ModeState = Menu)
resource Var(tick: i32 = 0, raw: i32 = 0, draws: i32 = 0, Score: i32 = bind Var.raw * 2)
event Frame(value: i32)
system Before { println("before {Var.Score}"); }
system Produce after Before {
    Var.tick += 1;
    Var.raw += 1; Var.raw += 2;
    if Var.tick == 1 || Var.tick == 4 { transition Mode.state -> Playing; }
    if Var.tick == 2 { transition Mode.state -> Paused; }
    emit Frame {Var.tick};
}
on changed(Var.Score) as UI when Mode.state == Playing after Produce {
    Var.draws += 1; println("ui {Var.Score}");
}
on Frame(f) as Active when Mode.state == Playing after UI { println("event {f.value}"); }
system Render after Active { println("draw {Var.draws}/{Var.Score}"); }
"#,
            4,
            1,
            "before 0\nui 6\nevent 1\ndraw 1/6\nbefore 6\ndraw 1/12\nbefore 12\ndraw 1/18\nbefore 18\nui 24\nevent 4\ndraw 2/24\n",
        ),
        (
            "unchanged_nan_does_not_notify_again",
            r#"
resource Var(tick: i32 = 0, x: f32 = 1.0, Quotient: f32 = bind Var.x / Var.x)
system Edit {
    Var.tick += 1;
    if Var.tick == 2 || Var.tick == 3 { Var.x = 0.0; }
    if Var.tick == 4 { Var.x = 2.0; }
}
on changed(Var.Quotient) as Observe after Edit { println(Var.tick); }
"#,
            4,
            1,
            "1\n2\n4\n",
        ),
    ];
    each_case(cases, |&(_, text, ticks, period, expected)| {
        check(text, ticks, period, expected);
    });
}
