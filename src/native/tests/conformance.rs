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
state Mode {{ Initial }}
event Ping()
on enter Mode.Initial {{ println("hook"); {} }}
system Start in Startup {{ println("start"); {} }}
system Frame {{ println("frame"); emit Ping(); {} }}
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
state Mode { A, B, C }
tag Row()
mut enabled = true;
on enter Mode.A { transition Mode.A; transition Mode.B; }
on exit Mode.A { println("exit A"); }
on enter Mode.B { transition Mode.C; }
on exit Mode.B { println("exit B"); }
on enter Mode.C { println("enter C"); }
system Start in Startup { if enabled { transition Mode.B; } }
system End in Shutdown { if enabled { transition Mode.B; } }
system Visit for (Row) when changed enabled { println("row"); }
"#,
    );
    for n in 0..16 {
        writeln!(text, "row{n} {{ Row }}").unwrap();
        writeln!(text, "on enter Mode.C as Hook{n} {{}}").unwrap();
    }
    let source = source(&text);
    for limit in [1, 2, 3] {
        let mut hir = crate::lower(&source).unwrap_or_else(|e| panic!("{e:?}"));
        hir.analysis.defaults.max_transition_waves = limit;
        let module = ecs::Module::new(&hir).unwrap();
        let mut machine = oracle::Machine::new(&module);
        let result = machine.run(&module, Time::Finite(1), 1, 8, |_, _| {});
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
state Mode { A, B, C, D }
mut active = true;
system Start in Startup { transition Mode.B; }
on exit Mode.A as First { if active { transition Mode.C; } println("first"); }
on exit Mode.A as Second after First { if active { transition Mode.D; } println("second"); }
on exit Mode.B { println("unexpected"); }
"#,
        0,
        1,
        "first\nsecond\n",
        Some(("R012", "transition Mode.D")),
    );
}

#[test]
fn a_change_cursor_can_acknowledge_the_last_version_before_overflow() {
    let source = source(
        r#"
struct Value(n: i32)
row { Value: {1} }
query Updates(v: changed Value)
mut frame = 0;
system Edit {
    frame += 1;
    if frame != 2 { if let v = row[Value] { v.n += 1; } }
}
system Read after Edit {
    for v in Updates { println(v.n); }
    println("end {frame}");
}
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine.set_change_version(u64::MAX - 1);
    let fault = machine
        .run(&module, Time::Finite(3), 1, 8, |_, _| {})
        .unwrap_err();
    assert_eq!(fault.code, "R017");
    assert_eq!(machine.stdout, "2\nend 1\nend 2\n");
    let code = r#"extern uint64_t recs_change_version;
    void fixture_boundary(int kind){if(!kind)recs_change_version=UINT64_MAX-1;}
    int main(void){return recs_delivery_main(3,(char *[]){"test","--ticks","3"});}"#;
    for out in run_probe(&source, code) {
        assert_eq!(out.stdout, machine.stdout.as_bytes());
        assert_eq!(out.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&out.stderr).contains("error[R017]"));
    }
}

#[test]
fn unordered_query_preserves_the_corresponding_batch_trace_and_state() {
    // Relabel the three rows in every possible order. Each oracle run yields
    // one complete allowed trace, including both recipients and the final state.
    let mut allowed = std::collections::BTreeSet::new();
    let mut programs = Vec::new();
    for a in 1..=3 {
        for b in 1..=3 {
            if a == b {
                continue;
            }
            let c = 6 - a - b;
            let text = format!(
                r#"
struct Digit(n: i32)
tag Special()
a {{ Digit: {{{a}}} }}
b {{ Special Digit: {{{b}}} }}
c {{ Digit: {{{c}}} }}
event Read(n: i32)
mut value = 0;
system Send in Startup {{ for d: Digit {{ emit Read(d.n); }} }}
on Read(r) as Build {{ value = value * 10 + r.n; println("build {{r.n}}"); }}
on Read(r) as Echo after Build {{ println("echo {{r.n}}"); }}
system End in Shutdown {{ println(value); }}
"#
            );
            let source = source(&text);
            let hir = crate::lower(&source).unwrap();
            let module = ecs::Module::new(&hir).unwrap();
            let mut m = oracle::Machine::new(&module);
            m.run(&module, Time::Finite(1), 1, 8, |_, _| {}).unwrap();
            let expected = format!(
                "build {a}\nbuild {b}\nbuild {c}\necho {a}\necho {b}\necho {c}\n{a}{b}{c}\n"
            );
            assert_eq!(m.stdout, expected);
            allowed.insert(expected.into_bytes());
            programs.push(text);
        }
    }
    assert_eq!(allowed.len(), 6);
    for code in programs {
        for out in run_llvm(&code, &["--ticks", "1", "--tick-period", "1ns"]) {
            assert!(allowed.contains(&success(out)));
        }
    }
}

#[test]
fn mutation_routes_use_the_table_at_publication() {
    let program = r#"
struct Data(value: string = "kept")
tag Mark()
tag Extra()
first { Data }
second { Data }
other { Data Mark Extra }
system Add in Startup {
    for e: entity, Data, !Mark, !Extra { PREVIOUS e.add(Mark); }
}
system Read in Startup after Add {
    mut marked = 0;
    for d: Data, Mark { if d.value == "kept" { marked += 1; } }
    mut extra = 0;
    for d: Data, Mark, Extra { extra += 1; }
    println("{marked} {extra}");
}
system Remove in Startup after Read {
    for e: entity, Data, Mark { e.remove(Mark); }
}
system End in Startup after Remove {
    for d: Data, Mark { println(d.value); }
}
"#;
    for (previous, expected) in [("", "3 1\n"), ("e.add(Extra);", "3 3\n")] {
        let text = program.replace("PREVIOUS", previous);
        let source = source(&text);
        let hir = crate::lower(&source).unwrap();
        let ecs = ecs::Module::new(&hir).unwrap();
        let module = lower::lower(&ecs).unwrap();
        let marker = declaration(&hir, &source, "Mark");
        let code = unoptimized(&source);
        for (id, mutation) in module.mutations.0.iter().enumerate() {
            let Some(mutation) = mutation else { continue };
            if mutation.component.index() != marker {
                continue;
            }
            let name = format!("@recs_apply_mutation_{id}(");
            let body = code
                .lines()
                .skip_while(|l| !(l.starts_with("define ") && l.contains(&name)))
                .take_while(|l| *l != "}")
                .collect::<Vec<_>>()
                .join("\n");
            let selectors = body.matches("switch i32").count();
            if mutation.add && previous.is_empty() {
                assert_eq!(mutation.routes.len(), 1);
                assert_eq!(selectors, 0);
                assert!(mutation.routes[0].bound && body.contains("recs_typed_migrate_"));
            } else {
                assert_eq!(selectors, 1);
                if !mutation.add {
                    assert_eq!(mutation.routes.len(), 2);
                }
            }
            assert!(!body.contains("icmp eq ptr %edge"));
        }
        check(&text, 0, 1, expected);
    }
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
        if source != to { emit Impact(to, hit.amount); }
    }
}
system Next in Startup after Attack { emit Impact(victim, 1); }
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
system Send in Startup { emit Read(1); emit Read(2); }
system Next in Startup after Send { emit Read(3); }
system Last in Startup after Next { emit Read(4); }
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
mut tick = 0;
system Send { tick += 1; emit Message("tick {tick}"); }
on Message(m) as Read in Slow { println("{m.label} at {tick}"); }
system End in Shutdown { emit Message("end {tick}"); println("end"); }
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
mut frame = 0;
fn accept() -> bool { println("accept {frame}"); return true; }
system Produce {
    frame += 1;
    if frame == 2 { emit Start(7); }
}
on Start(s) as First when accept() after Produce { emit Next(s.value + 1); }
on Next(n) as Second after First { println("{frame}/{n.value}"); }
system Finish after Second { println("done {frame}"); }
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
system Integrate every 16ms { println("int {time.elapsed}"); emit Step(time.elapsed); }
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
state Mode { Menu, Playing, Paused }
mut tick = 0;
mut raw = 0;
mut draws = 0;
derive Score = raw * 2;
event Frame(value: i32)
system Before { println("before {Score}"); }
system Produce after Before {
    tick += 1;
    raw += 1; raw += 2;
    if tick == 1 || tick == 4 { transition Mode.Playing; }
    if tick == 2 { transition Mode.Paused; }
    emit Frame(tick);
}
system UI when Mode.Playing && changed Score after Produce {
    draws += 1; println("ui {Score}");
}
on Frame(f) as Active when Mode.Playing after UI { println("event {f.value}"); }
system Render after Active { println("draw {draws}/{Score}"); }
"#,
            4,
            1,
            "before 0\nui 6\nevent 1\ndraw 1/6\nbefore 6\ndraw 1/12\nbefore 12\ndraw 1/18\nbefore 18\nui 24\nevent 4\ndraw 2/24\n",
        ),
        (
            "unchanged_nan_does_not_notify_again",
            r#"
mut tick = 0;
mut x = 1.0;
derive Quotient = x / x;
system Edit {
    tick += 1;
    if tick == 2 || tick == 3 { x = 0.0; }
    if tick == 4 { x = 2.0; }
}
system Observe when changed Quotient after Edit { println(tick); }
"#,
            4,
            1,
            "1\n2\n4\n",
        ),
        (
            "recycled_rows_get_their_own_first_ui_invocation",
            r#"
struct Item(value: i32 = 1)
struct Text(calls: i32 = 0)
derive View for (i: Item) { bucket = i.value / 2; }
prefab Row { Item Text }
first : Row {}
second : Row {}
mut current = first;
mut tick = 0;
system Edit {
    tick += 1;
    if tick == 2 { despawn current; }
    if tick == 3 { current = spawn Row {}; }
    if tick == 4 { second.remove(Item); }
    if tick == 5 { second.add(Item); }
}
system UI for (e: entity, t: Text, v: View) when changed v.bucket after Edit {
    t.calls += 1;
}
system Read after UI {
    if let a = current[Text] { println("current {a.calls}"); }
    if let b = second[Text] { println("second {b.calls}"); }
}
"#,
            5,
            1,
            "current 1\nsecond 1\nsecond 1\ncurrent 1\nsecond 1\ncurrent 1\nsecond 1\ncurrent 1\nsecond 2\n",
        ),
    ];
    each_case(cases, |&(_, text, ticks, period, expected)| {
        check(text, ticks, period, expected);
    });
}

#[test]
fn filtered_pair_batches_match_both_orientations_and_evaluate_arguments_once() {
    check(
        r#"
tag Charge()
tag Body()
brick { Body }
one { Charge Body }
two { Charge Body }
event Hit(a: entity, b: entity, speed: i32)
event Unused()
mut calls = 0;
fn speed() -> i32 { calls += 1; return calls; }
system Fire in Startup {
    if Hit.subscribed && !Unused.subscribed {
        emit Hit(brick, brick, speed());
        emit Hit(brick, one, speed());
        emit Hit(one, two, speed());
        emit Hit(two, two, speed());
    }
}
on Hit(hit, charge: Charge, other: Body) as React {
    if charge == one { println("one {hit.speed}"); }
    if charge == two { println("two {hit.speed}"); }
    if hit.a == brick && other == brick { println("reverse"); }
}
on Hit(charge: Charge, other: Body) as Mirror after React { println("copy"); }
on Hit(a: Body, b: Body) as Same after Mirror { println("pair"); }
system Report in Shutdown { println(calls); }
"#,
        1,
        1,
        "one 2\nreverse\none 3\ntwo 3\ntwo 4\ncopy\ncopy\ncopy\ncopy\npair\npair\npair\npair\n4\n",
    );
}

#[test]
fn constant_tables_hold_text() {
    check(
        r#"
enum Gift { Charm, Rush }
struct Worker(name: string, speed: i32, gift: Gift)
const NAMES = ["Luigi", "Sofia", "Marco"];
const LABEL: [string; Gift] = ["Charmer", "Sprinter"];
const CREW = [Worker {"Ada", 3, Gift.Rush}, Worker {"Bob", 4, Gift.Charm}];
struct Tag(text: string = NAMES[1], n: i32 = 0)
one { Tag: {CREW[1].name, 1} }
mut last: string = "";
system Go {
    for &mut t: Tag { println("{t.text} {t.n}"); t.text = CREW[1-t.n].name; }
    let w = CREW[0];
    last = w.name;
    println("{NAMES[2]} {LABEL[w.gift]} {last}");
}
"#,
        2,
        16_000_000,
        "Bob 1\nMarco Sprinter Ada\nAda 1\nMarco Sprinter Ada\n",
    );
}
