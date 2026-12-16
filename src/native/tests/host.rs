use super::*;
use crate::native::emit_with_limit;
use crate::native::oracle::host::{Boundary, Time};

const SCHEDULE: &str = r#"
state Mode { Initial, Paused, Running, Closed }
mut raw = 0;
mut pulse = 0;
mut tick = 0;
mut trace = "";
derive Text = "value {raw}";

fn set(dst: &mut i32, value: i32) {
    dst = value;
}
fn forward(dst: &mut i32, value: i32) {
    set(&mut dst, value);
}
fn elapsed() -> duration {
    if time.delta.seconds() <= 0.0 { return 0ns; }
    return time.elapsed;
}

on enter Mode.Initial as First {
    trace = "initial [{Text}]";
}
on enter Mode.Initial as Second after First {
    trace = "{trace} second";
}
on exit Mode.Initial {
    trace = "{trace} exit={Mode.Initial} [{Text}]";
}
on enter Mode.Paused {
    trace = "{trace} paused={Mode.Paused}";
}
on enter Mode.Running {
    trace = "{trace} running={Mode.Running}";
}
on enter Mode.Closed {
    trace = "{trace} closed={Mode.Closed}";
}
system Start in Startup {
    forward(&mut raw, 1);
    trace = "{trace} saw [{Text}]";
    forward(&mut raw, 0);
    transition Mode.Initial;
}
system Notify when !Mode.Paused && changed (Text, pulse) before Advance {
    trace = "{trace} notify [{Text}]";
}
system Advance every 4ns when Mode.Initial || Mode.Running {
    let at = elapsed();
    trace = "{trace} step {at}";
    let next = raw + 1;
    forward(&mut raw, next);
    if Mode.Initial {
        transition Mode.Initial;
        transition Mode.Paused;
        transition Mode.Paused;
    }
}
system Resume after Advance {
    if Mode.Paused && tick == 1 {
        let current = pulse;
        forward(&mut pulse, current);
        transition Mode.Running;
    }
}
phase Render after Update
system Between after Update before Render {
    trace = "{trace} adjacent";
}
system Frame in Render {
    tick += 1;
    trace = "{trace} frame {tick}/{time.delta}";
    if tick == 4 { stop; }
}
phase Present after Render
system Swap in Present {
    trace = "{trace} swap";
}
system End in Shutdown {
    trace = "{trace} end";
    transition Mode.Closed;
}
"#;

fn snapshot(
    expected: &mut String,
    boundary: Boundary,
    machine: &oracle::Machine<'_>,
    observed: usize,
) {
    let Some(oracle::Value::Scalar(Constant::String(trace))) = &machine.globals[observed] else {
        panic!("missing trace");
    };
    writeln!(
        expected,
        "{} {} {} {trace}",
        boundary.kind, boundary.simulation, boundary.real
    )
    .unwrap();
}

fn instrument(code: &str, trace: usize, fixture: &str) -> String {
    format!(
        "#define RECS_TEST_BOUNDARY(k, s, r) fixture_boundary(k, s, r)\n\
         static void fixture_boundary(int, unsigned long, unsigned long);\n\
         {code}\n#include <inttypes.h>\n\
         static void fixture_boundary(int kind, uint64_t simulation, uint64_t real) {{\n\
             printf(\"%d %\" PRIu64 \" %\" PRIu64 \" \", kind, simulation, real);\n\
             fwrite(g{trace}.data, 1, g{trace}.length, stdout);\n\
             putchar('\\n');\n\
         }}\n{fixture}"
    )
}

fn reference_trace(
    hir: &crate::ir::Hir,
    trace: usize,
    ticks: u64,
    period: u64,
    budget: u32,
) -> String {
    let module = ecs::Module::new(hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    let mut expected = String::new();
    machine
        .run(
            &module,
            Time::Finite(ticks),
            period,
            budget,
            |boundary, machine| {
                snapshot(&mut expected, boundary, machine, trace);
            },
        )
        .unwrap();
    expected
}

#[test]
fn projection_aliases_refresh_and_copies_keep_their_value() {
    let source = source(
        r#"
struct Item(count: u32 = 1u32)
derive Count for (item: Item) { value = item.count; }
derive Caption for (count: Count) { text = "{count.value}"; }
row { Item }

fn edit(item: &mut u32, caption: &Caption) {
    let saved = copy(caption);
    item = 2u32;
    println("{saved.text}/{caption.text}");
    item = 1u32;
    println("{saved.text}/{caption.text}");
}

fn read_label(label: &string) { println(label); }
fn read_caption(caption: &Caption) { read_label(&caption.text); }
fn edit_label(item: &mut u32, label: &string) {
    item = 4u32;
    read_label(&label);
    item = 1u32;
}

system Edit in Startup for (item: Item, caption: Caption) {
    edit(&mut item.count, &caption);
    let saved = copy(caption);
    edit_label(&mut item.count, &caption.text);
    read_caption(&saved);
    row.remove(Item);
    println(caption.text);
}
system Gone in Startup after Edit {
    if let caption = row[Caption] { println(caption.text); }
    else { println("absent"); }
    row.add(Item, {3u32});
}
system Back in Startup after Gone {
    if let caption = row[Caption] { println(caption.text); }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine.startup(&module).unwrap();
    assert_eq!(machine.stdout, "1/2\n1/1\n4\n1\n1\nabsent\n3\n");
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "0"])
            .output()
            .unwrap();
        assert_eq!(success(result), machine.stdout.as_bytes());
    }
}

#[test]
fn static_projection_refreshes_after_a_scan_write_without_an_entity_binding() {
    let source = source(
        r#"
struct Score(value: i32 = 1)
prefab Player { Score }
tag Bonus()
first: Player {}
second: Player { Bonus }
derive View for (score: Score) { value = score.value; }
system ShowAndIncrement {
    for view: View { print("{view.value}"); }
    for score: Score { score.value += 1; }
    println("");
}
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "3"])
            .output()
            .unwrap();
        assert_eq!(success(output), b"11\n22\n33\n");
    }
}

#[test]
fn row_reactions_keep_field_invalidations_and_reset_on_reentry() {
    let source = source(
        r#"
struct Item(count: u32)
struct Text(value: u32 = 0u32)
derive View for (item: Item) {
    visible = item.count / 2u32;
    count = item.count;
}
first { Item: {0u32} Text }
second { Item: {2u32} }
state Mode { Active, Paused }
mut tick = 0u32;

system Edit {
    tick += 1;
    if let item = first[Item] {
        if tick <= 4 { item.count = tick - 1; }
        if tick == 6 { item.count = 4; item.count = 3; }
    }
    if tick == 2 || tick == 5 { second.add(Text); }
    if tick == 3 { transition Mode.Paused; }
    if tick == 4 { second.remove(Text); }
    if tick == 5 { transition Mode.Active; }
}
system UpdateRow for (view: View, text: Text)
    when Mode.Active && changed view.visible after Edit {
    text.value = view.visible;
    println("{tick}:{text.value}");
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(6), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "1:0\n2:1\n5:1\n5:1\n");
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "6", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(success(result), machine.stdout.as_bytes());
    }
}

#[test]
fn changed_projection_windows_use_published_values() {
    let source = source(
        r#"
struct Item(count: u32)
derive View for (item: Item) { visible = item.count / 2u32; }
row { Item: {0u32} }
query Updated(view: changed View)
mut tick = 0u32;
mut total = 0u32;

system Edit {
    tick += 1;
    if let item = row[Item] {
        if tick == 2 { item.count = 1u32; }
        if tick == 3 { item.count = 2u32; }
        if tick == 4 { item.count = 6u32; item.count = 3u32; }
    }
    if tick == 5 { row.remove(Item); }
    if tick == 6 { row.add(Item, {3u32}); }
}
system Inspect after Edit {
    for view in Updated { total += 1u32 + view.visible; }
    for view in Updated { total += 1u32 + view.visible; }
    println(total);
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(6), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "2\n2\n6\n6\n6\n10\n");
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "6", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(success(result), machine.stdout.as_bytes());
    }
}

#[test]
fn row_reactions_index_complete_relation_matches() {
    let source = source(
        r#"
relation Weight(value: u32)
first {}
second {}
third {}
row { (Weight, first): {1u32} (Weight, second): {1u32} }
mut tick = 0u32;
mut count = 0u32;
system Edit {
    tick += 1;
    if tick == 2 { row.remove((Weight, first)); }
    if tick == 3 { row.add((Weight, third), {1u32}); }
    if tick == 4 {
        if let weight = row[(Weight, second)] { weight.value = 3u32; }
    }
    if tick == 5 {
        if let weight = row[(Weight, second)] { weight.value = 3u32; }
    }
}
system Observe for (weight: (Weight, as target)) when changed weight.value after Edit {
    count += weight.value;
}
system Summary after Observe { println(count); }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(5), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "2\n2\n3\n6\n9\n");
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "5", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(success(result), machine.stdout.as_bytes());
    }
}

#[test]
fn schedule_publications_and_deadline_debt_match_oracle() {
    let source = source(SCHEDULE);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let trace = declaration(&hir, &source, "trace");
    let code = emit_with_limit(&source, &hir, Vec::new(), 1)
        .unwrap()
        .source;
    let scratch = Scratch::new();
    let times = [50, 100, 113, 145, 155, 165];
    let injected = r#"
static uint64_t recs_now(void) {
    static const uint64_t samples[] = {50, 100, 113, 145, 155, 165};
    static size_t read;
    if (read == sizeof samples / sizeof *samples) exit(90);
    return samples[read++];
}
static uint64_t recs_wait(uint64_t target, const sigset_t *signals) {
    static const uint64_t targets[] = {110, 123, 155, 165};
    static size_t sleep;
    (void)signals;
    if (sleep == sizeof targets / sizeof *targets || targets[sleep++] != target) exit(91);
    return recs_now();
}
"#;
    for (time, args, injected) in [
        (Time::Finite(0), &["--ticks", "0"][..], ""),
        (
            Time::Finite(10),
            &["--ticks", "10", "--tick-period", "10ns"][..],
            "",
        ),
        (
            Time::Injected(&times),
            &["--tick-period", "10ns"][..],
            injected,
        ),
    ] {
        let mut expected = String::new();
        let mut machine = oracle::Machine::new(&module);
        machine
            .run(&module, time, 10, 1, |boundary, machine| {
                snapshot(&mut expected, boundary, machine, trace);
            })
            .unwrap();
        let harness = instrument(&code, trace, injected);
        let harness = if injected.is_empty() {
            harness
        } else {
            format!("#define RECS_TEST_CLOCK\n{harness}")
        };
        for opt in OPTIMIZATIONS {
            let output = Command::new(scratch.build(&harness, opt))
                .args(args)
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(success(output)).unwrap(), expected);
        }
        if args.contains(&"10ns") {
            let final_line = expected.lines().last().unwrap();
            assert!(final_line.contains("initial [value 0] second saw [value 1] notify [value 0] step 4ns exit=true [value 1] paused=true"));
            assert_eq!(final_line.matches("notify").count(), 3);
            assert!(final_line.ends_with("frame 4/10ns swap end closed=true"));
            let deltas = if args.contains(&"--ticks") {
                ["10ns"; 4]
            } else {
                ["13ns", "32ns", "10ns", "10ns"]
            };
            for (index, delta) in deltas.into_iter().enumerate() {
                assert!(final_line.contains(&format!("frame {}/{delta}", index + 1)));
            }
        }
    }
}

#[test]
fn frame_delta_is_available_without_a_cadence_and_publishes_derived_changes() {
    let source = source(
        r#"
mut trace = "";
fn frame_delta() -> duration { return time.delta; }
derive Frame = frame_delta();
derive Text = "delta={Frame}";
system Begin in Startup { trace = "{trace} start:{time.delta}"; }
system Changed when changed Text before Log { trace = "{trace} {Text}"; }
system Log { trace = "{trace} frame:{frame_delta()}"; }
system End in Shutdown { trace = "{trace} end:{time.delta}"; }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let scratch = Scratch::new();
    for (ticks, last) in [
        (0, "2 0 0  start:0ns end:0ns"),
        (
            2,
            "2 14 14  start:0ns delta=7ns frame:7ns frame:7ns end:7ns",
        ),
    ] {
        let expected = reference_trace(&hir, trace, ticks, 7, 8);
        assert_eq!(expected.lines().last(), Some(last));
        for opt in OPTIMIZATIONS {
            let output = Command::new(scratch.build(&harness, opt))
                .args(["--ticks", &ticks.to_string(), "--tick-period", "7ns"])
                .output()
                .unwrap();
            assert_eq!(success(output), expected.as_bytes());
        }
    }
}

#[test]
fn publications_distinguish_equal_global_writes_from_equal_derived_results() {
    let source = source(
        r#"
struct Pair(x: i32 = 0, y: i32 = 0)
mut raw = Pair {};
mut flag = 0;
mut pulse = 0;
mut trace = "";
derive Number = (raw.x as f64) * 0.0;

fn set(dst: &mut i32, value: i32) { dst = value; }
fn restore() { set(&mut raw.x, -1); Number; set(&mut raw.x, 1); }
system Work {
    flag += 1;
    if flag == 1 { restore(); }
    if flag == 2 { set(&mut raw.y, -1); }
    if flag == 3 { set(&mut raw.x, -1); }
}
fn skip() -> bool {
    if flag == 4 { let current = pulse; set(&mut pulse, current); }
    return false;
}
system Skip when skip() after Work before Sample {}
system Sample when changed (Number, pulse) after Work { trace = "{trace} notified"; }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let trace = declaration(&hir, &source, "trace");
    let mut machine = oracle::Machine::new(&module);
    let mut expected = String::new();
    machine
        .run(
            &module,
            Time::Finite(4),
            16_000_000,
            8,
            |boundary, machine| {
                snapshot(&mut expected, boundary, machine, trace);
            },
        )
        .unwrap();
    assert_eq!(
        expected
            .lines()
            .map(|line| line.matches("notified").count())
            .collect::<Vec<_>>(),
        [0, 1, 1, 2, 3, 3]
    );
    let code = emit_c(&source, &hir).unwrap();
    let harness = instrument(&code, trace, "");
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "4"])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(success(output)).unwrap(), expected);
    }
}

#[test]
fn publication_and_deadline_faults_preserve_prior_effects_and_skip_shutdown() {
    for (text, code, at, period, remaining) in [
        (
            r#"
state Mode { A, B, C }
mut conflict = true;
mut trace = "initial";
on exit Mode.A { trace = "unexpected exit"; }
system Work {
    transition Mode.B;
    if conflict { transition Mode.C; }
    trace = "body completed";
}
system End in Shutdown { trace = "unexpected shutdown"; }
"#,
            "R012",
            "transition Mode.C",
            "1ns",
            "body completed",
        ),
        (
            r#"
mut trace = "initial";
system Work every 18446744073709551615ns { trace = "deadline"; }
system End in Shutdown { trace = "unexpected shutdown"; }
"#,
            "R011",
            "18446744073709551615ns",
            "18446744073709551615ns",
            "deadline",
        ),
        (
            r#"
state Mode { A, B }
mut raw = 0;
mut trace = "initial";
on enter Mode.B {
    trace = "entry";
    raw = 1;
    trace = "unexpected completion";
}
system Watch when Mode.A && changed raw { transition Mode.B; }
system End in Shutdown { trace = "unexpected shutdown"; }
"#,
            "R013",
            "raw = 1",
            "1ns",
            "entry",
        ),
    ] {
        let source = source(text);
        let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
        let module = ecs::Module::new(&hir).unwrap();
        let mut machine = oracle::Machine::new(&module);
        let period_ns = period.strip_suffix("ns").unwrap().parse().unwrap();
        let mut seen = vec![];
        let fault = machine
            .run(&module, Time::Finite(1), period_ns, 8, |boundary, _| {
                seen.push(boundary.kind)
            })
            .unwrap_err();
        assert_eq!(seen, [0]);
        assert_eq!(fault.code, code);
        assert_eq!(fault.span.start as usize, text.find(at).unwrap());
        let trace = declaration(&hir, &source, "trace");
        let output = emit_c(&source, &hir).unwrap();
        let fixture = format!(
            r#"
static void fixture_exit(void) {{
    fwrite(g{trace}.data, 1, g{trace}.length, stdout);
    putchar('\n');
}}
"#
        );
        let harness = instrument(&output, trace, &fixture).replace(
            "static void fixture_boundary(int, unsigned long, unsigned long);",
            "static void fixture_exit(void);\nstatic void fixture_boundary(int, unsigned long, unsigned long);",
        ).replace(
            "printf(\"%d %",
            "if (kind == 0) atexit(fixture_exit);\nprintf(\"%d %",
        );
        let scratch = Scratch::new();
        for opt in OPTIMIZATIONS {
            let output = Command::new(scratch.build(&harness, opt))
                .args(["--ticks", "1", "--tick-period", period])
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(1));
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                format!("0 0 0 initial\n{remaining}\n")
            );
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(error.contains(&format!("error[{code}]")), "{error}");
            let offset = fault.span.start as usize;
            let line = text[..offset].bytes().filter(|&ch| ch == b'\n').count() + 1;
            let column = text[..offset].rsplit('\n').next().unwrap().len() + 1;
            let location = format!("fixture.ecs:{line}:{column}");
            assert!(error.contains(&location), "{error}");
        }
    }
}

#[test]
fn signal_latched_on_entry_finishes_an_injected_tick() {
    let source = source(
        r#"
mut trace = "";
system First { trace = "a"; }
system Last after First { trace = "{trace}b"; }
system Close in Shutdown { trace = "{trace}c"; }
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let trace = declaration(&hir, &source, "trace");
    let code = instrument(
        &emit_c(&source, &hir).unwrap(),
        trace,
        r#"
static uint64_t recs_now(void) {
    static uint64_t clock = 25;
    return clock++;
}
static uint64_t recs_wait(uint64_t target, const sigset_t *signals) {
    (void)signals;
    return target;
}
"#,
    );
    let harness =
        format!("#define RECS_TEST_CLOCK\n#define RECS_TEST_TICK_ENTRY() raise(SIGTERM)\n{code}");
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--tick-period", "4ns"])
            .output()
            .unwrap();
        assert_eq!(success(output), b"0 0 0 \n1 4 5 ab\n2 4 5 abc\n");
    }
}

#[test]
fn state_waves_publish_hooks_before_freezing_event_eligibility() {
    let source = source(
        r#"
state Game { Menu, Loading, Running, Committed, Paused }
state Link { Down, Up }
mut trace = "";
mut tick = 0;
struct Health(value: i32)
struct Permit()
struct Confirmed()
player { Health: {10} }
gate {}
event Hit(target: entity, damage: i32, label: string)
phase Render after Update

on enter Game.Menu as Initial { transition Game.Loading; transition Link.Up; }
on exit Game.Menu as ExitGame { trace = "{trace} exit:{Game.Menu}/{Link.Down}"; }
on exit Link.Down as ExitLink after ExitGame { trace = "{trace} link:{Game.Menu}"; }
on enter Game.Loading as Load {
    trace = "{trace} load:{Link.Up}";
    transition Game.Running;
    emit Hit(player, 2, "{trace}");
}
on enter Link.Up as LinkReady after Load {}
on enter Game.Running as Launch { trace = "{trace} launch"; }
on enter Game.Committed as Confirm {
    if let permit = gate[Permit] { gate.add(Confirmed); }
}

fn eligible() -> bool {
    if Game.Running { return true; }
    if let confirmed = gate[Confirmed] { return Game.Committed; }
    return false;
}

system Produce in Update after Mirror {
    if tick == 0 {
        emit Hit(player, 3, "first");
        emit Hit(player, 1, "second");
        gate.add(Permit);
        transition Game.Committed;
    }
    tick += 1;
}
on Hit(hit) as Apply in Render when eligible() && Link.Up {
    if let life = hit.target[Health] {
        life.value -= hit.damage;
        trace = "{trace} HP={life.value}";
    }
    if hit.label == "first" {
        emit Hit(player, 1, "deferred");
        transition Game.Paused;
    }
}
on Hit(hit) as Mirror in Update when eligible() {
    trace = "{trace} saw={hit.damage}";
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let expected = reference_trace(&hir, trace, 2, 1, 8);
    assert_eq!(
        expected.lines().last().unwrap(),
        "2 2 2  exit:true/true link:true load:true launch saw=2 HP=8 HP=5 HP=4 saw=3 saw=1"
    );
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "2", "--tick-period", "1ns"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
    }
}

#[test]
fn ready_ranges_keep_passed_work_and_initialize_summary_words() {
    let mut fixture = String::from(
        "mut idle = 0u32;\nmut pulse = 0u32;\nmut trace = \"\";\n\
         system Early when changed pulse before Produce { trace = \"{trace} early:{pulse}\"; }\n\
         system Produce { pulse += 1; }\n",
    );
    for index in 0..512 {
        writeln!(fixture, "system Idle{index} when changed idle {{}}").unwrap();
    }
    fixture.push_str(
        "system Initial when changed idle after Produce { trace = \"{trace} initial\"; }\n\
         system Late when changed pulse after Initial { trace = \"{trace} late:{pulse}\"; }\n\
         system Show in Shutdown { println(trace); }\n",
    );
    let source = source(&fixture);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let code = emit_c(&source, &hir).unwrap();
    assert!(code.contains("static uint64_t recs_ready_summary["));
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "3", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(
            success(output),
            b" early:0 initial late:1 early:1 late:2 early:2 late:3\n"
        );
    }
}

#[test]
fn cadence_groups_and_periodic_phases_preserve_order_and_debt() {
    let source = source(
        r#"
phase Steps every 5ns after Update
phase Render after Steps
mut trace = "";
fn timing() -> string { return "{time.elapsed}/{time.delta}"; }
system Slow every 3ns before Fast { trace = "{trace} S{timing()}"; }
system Fast every 2ns { trace = "{trace} F{timing()}"; }
system Equal every 3ns after Slow before Fast { trace = "{trace} R{timing()}"; }
system Predict in Steps { trace = "{trace} P{timing()}"; }
system Apply in Steps after Predict { trace = "{trace} A{timing()}"; }
system Draw in Render { trace = "{trace} D"; }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let harness = instrument(
        &emit_with_limit(&source, &hir, Vec::new(), 2)
            .unwrap()
            .source,
        trace,
        "",
    );
    let expected = reference_trace(&hir, trace, 2, 7, 2);
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "2", "--tick-period", "7ns"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
        assert_eq!(
            output.lines().last().unwrap(),
            "2 14 14  F2ns/7ns S3ns/7ns R3ns/7ns F4ns/7ns S6ns/7ns R6ns/7ns P5ns/7ns A5ns/7ns D F6ns/7ns F8ns/7ns S9ns/7ns R9ns/7ns P10ns/7ns A10ns/7ns D"
        );
    }
}

#[test]
fn static_change_windows_share_a_cursor_through_functions_and_freeze_each_pass() {
    let source = source(
        r#"
struct Data(x: i32)
tag Flag()
a { Data: {1} }
b { Data: {2} }
c { Data: {3} }
d { Data: {4} }
e { Flag Data: {5} }
query Pending(row: changed Data)
mut tick = 0;
mut trace = "";
fn tally() -> i32 {
    mut total = 0;
    for row in Pending { total += row.x; }
    return total;
}
fn store(x: &mut i32, next: i32) { x = next; }
system Write {
    tick += 1;
    if tick == 2 { if let row = a[Data] { store(&mut row.x, 10); } }
    if tick == 4 { for row: Data { row.x += 1; } }
}
system Observe after Write {
    let count = tally();
    if tick == 2 { if let row = b[Data] { row.x = 20; } }
    trace = "{trace} {count}/{tally()}";
}
system Independent after Observe {
    if tick == 1 || tick >= 4 {
        trace = "{trace} [{tally()}]";
    }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let expected = reference_trace(&hir, trace, 5, 1, 8);
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "5", "--tick-period", "1ns"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
        assert_eq!(
            output.lines().last().unwrap(),
            "2 5 5  15/15 [15] 10/10 20/20 47/47 [47] 0/0 [0]"
        );
    }
}

#[test]
fn a_physics_phase_shares_its_step_with_guarded_row_systems() {
    let source = source(
        r#"
struct Position(x: f32)
struct Velocity(x: f32)
phase Physics every 5ms after Update
slow { Position: {0.0} Velocity: {0.0} }
body { Position: {0.0} Velocity: {100.0} }
mut trace = "";
fn step() -> f32 { return (5ms).seconds() as f32; }
system Advance in Physics for (pos: Position, vel: Velocity) when vel.x > 0.0 {
    pos.x += vel.x * step();
}
system Sample in Shutdown {
    if let pos = body[Position] { trace = "{pos.x}"; }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let expected = reference_trace(&hir, trace, 1, 20000000, 8);
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "1", "--tick-period", "20ms"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
        assert_eq!(output.lines().last().unwrap(), "2 20000000 20000000 2");
    }
}

#[test]
fn selected_derived_values_refresh_before_reads_and_notify_after_publication() {
    let source = source(
        r#"
struct Health(value: i32)
first { Health: {3} }
second { Health: {7} }
mut selected = first;
mut tick = 0;
mut trace = "";
fn read_health() -> i32 {
    if let health = selected[Health] { return health.value; }
    return 0;
}
derive Current = read_health();
derive Double = Current * 2;
derive Text = "HP {Double}";
system Edit {
    tick += 1;
    if tick == 1 {
        if let health = first[Health] {
            health.value = 4;
            trace = "{trace} during={Text}";
            health.value = 3;
        }
    }
    if tick == 2 { selected = second; }
    if tick == 3 { second.remove(Health); }
    if tick == 4 {
        if let health = first[Health] { health.value = 9; }
    }
}
system Watch when changed Text after Edit { trace = "{trace} watch={Text}"; }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let current = declaration(&hir, &source, "Current");
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "").replace(
        r"putchar('\n');",
        &format!(r"putchar('\n'); if (kind == 2 && recs_reads_{current}.epoch != 5) exit(97);"),
    );
    let expected = reference_trace(&hir, trace, 4, 1, 8);
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "4", "--tick-period", "1ns"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
        assert_eq!(
            output.lines().last().unwrap(),
            "2 4 4  during=HP 8 watch=HP 6 watch=HP 14 watch=HP 0"
        );
    }
}

#[test]
fn changed_rows_survive_compaction_and_new_generations_start_fresh() {
    let source = source(
        r#"
struct Data(x: i32 = 5)
prefab Seed { Data }
first : Seed {}
second : Seed {}
query Pending(row: changed Data)
mut tick = 0;
mut trace = "";
system Edit {
    tick += 1;
    if tick == 2 {
        if let row = first[Data] { row.x = 99; }
        if let row = second[Data] { row.x = 9; }
        despawn first;
    }
    if tick == 3 { spawn Seed {}; }
}
system Watch after Edit {
    mut sum = 0;
    for row in Pending { sum += row.x; }
    trace = "{trace} {sum}";
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "4", "--tick-period", "1ns"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output.lines().last().unwrap(), "2 4 4  10 9 5 0");
    }
}

#[test]
fn a_handler_defers_its_own_new_batch_until_the_next_slot() {
    let source = source(
        r#"
event Step(value: i32)
mut trace = "";
system Start in Startup { emit Step(1); emit Step(2); }
on Step(step) {
    trace = "{trace} {step.value}";
    if step.value < 3 { emit Step(step.value + 2); }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let expected = reference_trace(&hir, trace, 2, 1, 8);
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "2", "--tick-period", "1ns"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
        assert_eq!(
            output.lines().collect::<Vec<_>>(),
            ["0 0 0 ", "1 1 1  1 2", "1 2 2  1 2 3 4", "2 2 2  1 2 3 4"]
        );
    }
}

#[test]
fn event_guards_acknowledge_changes_and_publish_after_acceptance() {
    let source = source(
        r#"
struct Data(value: u32)
item { Data: {0} }
state Gate { Open, Closed }
query Updates(data: changed Data)
phase Draw after Update
event Request(value: u32)
event Report(value: u32)
mut tick = 0u32;
mut trace = "";

fn accept() -> bool {
    mut ready = false;
    for data in Updates { ready = true; }
    if ready && Gate.Open {
        transition Gate.Closed;
        emit Report(2);
    }
    return ready;
}

system Produce {
    tick += 1;
    if tick == 3 {
        if let data = item[Data] { data.value += 1; }
    }
    emit Request(tick);
    if tick == 1 { emit Report(1); }
}
on Request(message) as Apply in Draw when accept() {
    trace = "{trace} request={message.value}";
}
on Report(message) as OpenReport in Draw when Gate.Open after Apply {
    trace = "{trace} open={message.value}";
}
on Report(message) as ClosedReport in Draw when Gate.Closed after OpenReport {
    trace = "{trace} closed={message.value}";
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let expected = reference_trace(&hir, trace, 3, 1, 8);
    assert_eq!(
        expected.lines().last().unwrap(),
        "2 3 3  request=1 open=1 closed=2 request=3"
    );
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "3", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(success(result), expected.as_bytes());
    }
}

#[test]
fn large_event_batches_preserve_payload_order_and_finish_the_tick() {
    let source = source(
        r#"
event Step(index: u32)
mut count = 0u32;
mut ordered = true;
mut mirrored = 0u32;
mut mirrorOrdered = true;
mut trace = "";

system Send {
    mut index = 0u32;
    while index < 65537u32 {
        emit Step(index);
        index += 1;
    }
}
on Step(step) as Receive after Send {
    ordered = ordered && step.index == count;
    count += 1;
    if step.index == 0 { stop; }
}
on Step(step) as Mirror after Receive {
    mirrorOrdered = mirrorOrdered && step.index == mirrored;
    mirrored += 1;
}
system Observe after Mirror { trace = "{trace} {count}/{ordered} {mirrored}/{mirrorOrdered}"; }
system End in Shutdown { trace = "{trace} shutdown"; }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let expected = reference_trace(&hir, trace, 2, 1, 8);
    assert_eq!(
        expected.lines().collect::<Vec<_>>(),
        [
            "0 0 0 ",
            "1 1 1  65537/true 65537/true",
            "2 1 1  65537/true 65537/true shutdown"
        ]
    );
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "2", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(success(result), expected.as_bytes());
    }
}

#[test]
fn changed_versions_follow_components_across_archetypes() {
    let source = source(
        r#"
struct Data(x: i32 = 5)
struct Wide(padding: u64 = 0, x: i32 = 4)
tag Mark()
prefab Seed { Data }
first : Seed {}
second : Seed {}
third : Seed {}
wide { Wide }
query Pending(row: changed Data)
query Deferred(row: changed Data)
query WideChanges(row: changed Wide)
query Marked(row: changed Data, changed Mark)
mut tick = 0;
mut trace = "";
fn adjust(value: &mut i32) { value += 1; }
system Edit {
    tick += 1;
    if tick == 2 {
        if let row = first[Data] { row.x += 1; }
        if let row = second[Data] { adjust(&mut row.x); }
        if let row = third[Data] { adjust(&mut row.x); }
        if let row = wide[Wide] { adjust(&mut row.x); }
        first.add(Mark);
        despawn second;
    }
    if tick == 3 {
        first.remove(Mark);
        third.add(Mark);
    }
    if tick == 4 {
        third.remove(Data);
        first.add(Data, {10});
    }
    if tick == 5 {
        third.add(Data, {20});
        spawn Seed {};
    }
}
system Watch after Edit {
    mut sum = 0;
    for row in Pending { sum += row.x; }
    mut delayed = 0;
    if tick != 2 { for row in Deferred { delayed += row.x; } }
    mut other = 0;
    for row in WideChanges { other += row.x; }
    mut marked = 0;
    if tick != 2 {
        for row in Marked { marked += 1; }
    }
    trace = "{trace} {sum}/{marked}/{delayed}/{other}";
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let expected = reference_trace(&hir, trace, 6, 1, 8);
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "6", "--tick-period", "1ns"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
        assert_eq!(
            output.lines().last().unwrap(),
            "2 6 6  15/0/15/4 12/0/0/5 0/1/12/0 10/0/10/0 25/0/25/0 0/0/0/0"
        );
    }
}

#[test]
fn changed_relation_rows_follow_the_live_pair_and_freeze_each_window() {
    let text = r#"
struct Data(x: i32 = 1)
tag Mark()
relation Link(weight: i32 = 4)
relation Parent() exclusive
a { Data (Link, left) (Link, right) (Parent, left) }
b { (Link, left) }
left {}
right {}
query Links(e: entity, pair: changed (Link, as target))
query Filtered(e: entity, Data, pair: changed (Link, = left))
query Parents(e: entity, changed (Parent, = right))
mut tick = 0;
mut trace = "";
fn bump(weight: &mut i32) { weight += 1; }
system Edit {
    tick += 1;
    if tick == 2 {
        if let pair = a[(Link, left)] { bump(&mut pair.weight); }
        if let pair = a[(Link, right)] { pair.weight = 19; }
        a.remove((Link, right));
        a.add((Parent, right));
        // MIGRATE
    }
    if tick == 3 {
        a.add((Link, left), {9});
        b.add((Link, right), {7});
        a.add((Parent, right));
    }
    if tick == 4 { despawn left; }
}
system Watch after Edit {
    mut links = 0;
    mut selected = 0;
    mut parents = 0;
    for e, pair, target in Links { links += pair.weight; }
    for e, pair in Filtered { selected += pair.weight; }
    for e in Parents { parents += 1; }
    trace = "{trace} {links}/{selected}/{parents}";
}
"#;
    for migrate in ["", "a.add(Mark);"] {
        let fixture = text.replace("// MIGRATE", migrate);
        let source = source(&fixture);
        let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
        let trace = declaration(&hir, &source, "trace");
        let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
        let expected = reference_trace(&hir, trace, 5, 1, 8);
        let scratch = Scratch::new();
        for opt in OPTIMIZATIONS {
            let output = Command::new(scratch.build(&harness, opt))
                .args(["--ticks", "5", "--tick-period", "1ns"])
                .output()
                .unwrap();
            let output = String::from_utf8(success(output)).unwrap();
            assert_eq!(output, expected);
            assert_eq!(
                output.lines().last().unwrap(),
                "2 5 5  12/4/0 5/5/1 16/9/0 0/0/0 0/0/0"
            );
        }
    }
}

#[test]
fn a_state_predicate_through_pure_functions_restarts_cadence_at_the_frozen_clock() {
    let source = source(
        r#"
state Run { Active, Paused }
state StartupOnly { Entry }
mut tick = 0;
mut score = 0;
mut trace = "";
on enter StartupOnly.Entry { trace = "initial"; }
fn running() -> bool { return Run.Active; }
fn active() -> bool {
    let running_now = running();
    return running_now && running_now;
}
system Edit {
    tick += 1;
    if tick == 2 { transition Run.Paused; }
    if tick == 3 { score += 1; }
    if tick == 4 { transition Run.Active; }
}
system Sample every 2ns when active() && changed score after Edit {
    trace = "{trace} {time.elapsed.seconds()}:{score}";
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let expected = reference_trace(&hir, trace, 6, 1, 8);
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "6", "--tick-period", "1ns"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
        let ticks: Vec<_> = output.lines().collect();
        assert_eq!(
            &ticks[..6],
            [
                "0 0 0 initial",
                "1 1 1 initial",
                "1 2 2 initial",
                "1 3 3 initial",
                "1 4 4 initial",
                "1 5 5 initial",
            ]
        );
        assert!(ticks[6].starts_with("1 6 6 initial ") && ticks[6].ends_with(":1"));
    }
}

#[test]
fn separate_state_publications_restart_cadences_and_one_wave_chain_keeps_them() {
    let source = source(
        r#"
state Mode { Running, Paused, ResumeInHook }
mut tick = 0u32;
mut trace = "";

on enter Mode.ResumeInHook { transition Mode.Running; }
system Pause {
    tick += 1;
    if tick == 2 { transition Mode.Paused; }
    if tick == 4 { transition Mode.ResumeInHook; }
}
system Resume after Pause {
    if tick == 2 { transition Mode.Running; }
}
system Physics every 16ms when Mode.Running after Resume {
    trace = "{trace} S{time.elapsed}/{time.delta}";
}
system Observe every 16ms when Mode.Running after Physics {
    trace = "{trace} R{time.elapsed}/{time.delta}";
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let expected = reference_trace(&hir, trace, 4, 16_000_000, 8);
    assert_eq!(
        expected.lines().last(),
        Some(concat!(
            "2 64000000 64000000 ",
            " S16000000ns/16000000ns R16000000ns/16000000ns",
            " S48000000ns/16000000ns R48000000ns/16000000ns",
            " S64000000ns/16000000ns R64000000ns/16000000ns"
        ))
    );
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "4", "--tick-period", "16ms"])
            .output()
            .unwrap();
        assert_eq!(success(result), expected.as_bytes());
    }
}

#[test]
fn cadence_reactivation_from_a_late_step_uses_the_frame_time() {
    let source = source(
        r#"
state Mode { Paused, Running }
mut trace = "";
system Resume every 10ms when Mode.Paused {
    trace = "{trace} resume:{time.elapsed}/{time.delta}";
    transition Mode.Running;
}
system Physics every 16ms when Mode.Running after Resume {
    trace = "{trace} physics:{time.elapsed}/{time.delta}";
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let expected = reference_trace(&hir, trace, 2, 32_000_000, 8);
    assert_eq!(
        expected.lines().collect::<Vec<_>>(),
        [
            "0 0 0 ",
            "1 32000000 32000000  resume:10000000ns/32000000ns",
            "1 64000000 64000000  resume:10000000ns/32000000ns physics:48000000ns/32000000ns physics:64000000ns/32000000ns",
            "2 64000000 64000000  resume:10000000ns/32000000ns physics:48000000ns/32000000ns physics:64000000ns/32000000ns",
        ],
    );
    let harness = instrument(&emit_c(&source, &hir).unwrap(), trace, "");
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "2", "--tick-period", "32ms"])
            .output()
            .unwrap();
        assert_eq!(success(result), expected.as_bytes());
    }
}

#[test]
fn fixed_derived_readers_skip_equal_fields_and_keep_unpublished_changes() {
    let source = source(
        r#"
struct View(label: u32, count: u32)
mut raw = 0u32;
mut tick = 0u32;
mut trace = "";
derive ViewData = View { label: raw / 2, count: raw };
derive Caption = "caption {ViewData.label}";
system Edit {
    tick += 1;
    if tick == 1 { raw = 1; }
    if tick == 2 {
        raw = 2;
        trace = "{trace} [{Caption}]";
        raw = 3;
    }
    if tick == 3 { raw = 3; }
}
system Watch when changed Caption after Edit { trace = "{trace} {Caption}"; }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let caption = declaration(&hir, &source, "Caption");
    let code = emit_c(&source, &hir).unwrap();
    let code = code.replace(
        &format!("next = f{caption}();"),
        &format!("next = (++caption_builds, f{caption}());"),
    );
    let code = format!("static unsigned caption_builds;\n{code}");
    let harness = instrument(&code, trace, "")
        .replace("putchar('\\n');", "printf(\" (%u)\\n\", caption_builds);");
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&harness, opt))
            .args(["--ticks", "3", "--tick-period", "1ns"])
            .output()
            .unwrap();
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(
            output.lines().collect::<Vec<_>>(),
            [
                "0 0 0  (1)",
                "1 1 1  caption 0 (1)",
                "1 2 2  caption 0 [caption 1] caption 1 (2)",
                "1 3 3  caption 0 [caption 1] caption 1 (2)",
                "2 3 3  caption 0 [caption 1] caption 1 (2)",
            ]
        );
    }
}

#[test]
fn projection_fields_invalidate_independently_through_a_derived_dependency() {
    let source = source(
        r#"
struct Switch(enabled: bool)
struct Price(value: i32)
mut scale = 2;
derive Factor = scale + 1;
derive ActivePrice for (toggle: Switch, price: Price) {
    active = toggle.enabled && price.value > 0;
    scaled = price.value * Factor;
}
derive Caption for (price: ActivePrice) {
    active = price.active;
    label = "{price.scaled}";
}
row { Switch: {true} Price: {2} }
system Work in Startup {
    if let caption = row[Caption] {
        println("{caption.active}:{caption.label}/{caption.label}");
        if let toggle = row[Switch] { toggle.enabled = false; }
        println("{caption.active}:{caption.label}/{caption.label}");
        scale = 4;
        println("{caption.active}:{caption.label}/{caption.label}");
    }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine.startup(&module).unwrap();
    assert_eq!(machine.stdout, "true:6/6\nfalse:6/6\nfalse:10/10\n");

    let mut code = emit_c(&source, &hir).unwrap();
    let caption = declaration(&hir, &source, "Caption");
    assert!(!code.contains("recs_fail_loan"));
    code.insert_str(0, "static unsigned fixture_refreshes;\n");
    for field in hir.declarations[caption].fields.clone() {
        assert_eq!(
            code.matches(&format!(
                "recs_refresh_projection_{field}((recs_projection_{caption} *)l"
            ))
            .count(),
            3
        );
        let check = format!("if (row->version_{field} == version) return;");
        assert!(code.contains(&check));
        code = code.replace(&check, &format!("{check}\n    ++fixture_refreshes;"));
    }
    let harness = observable(
        code,
        r#"
int main(void) {
    char *args[] = {"fixture", "--ticks", "0"};
    const int result = recs_delivery_main(3, args);
    return result ? result : fixture_refreshes != 4;
}
"#,
    );
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(Command::new(scratch.build(&harness, opt)).output().unwrap()),
            machine.stdout.as_bytes()
        );
    }
}

#[test]
fn aggregate_feedback_checks_the_executed_scan_before_publication() {
    for (enabled, effect, expected) in [
        (true, "spawn Empty {};", "1\n"),
        (true, "despawn anchor;", "1\n"),
        (false, "spawn Empty {};", "0\n"),
    ] {
        let text = format!(
            r#"prefab Empty {{}}
anchor {{}}
mut enabled = {enabled};
query Entities(row: entity)
fn count() -> i32 {{
    mut total = 0;
    if enabled {{
        for row in Entities {{ total += 1; }}
    }}
    return total;
}}
derive Count = count();
system React when changed Count {{
    println(Count);
    {effect}
}}
"#
        );
        let source = source(&text);
        let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
        let module = ecs::Module::new(&hir).unwrap();
        let mut machine = oracle::Machine::new(&module);
        let result = machine.run(&module, Time::Finite(2), 1, 8, |_, _| {});
        if enabled {
            let fault = result.unwrap_err();
            assert_eq!(fault.code, "R013");
            assert_eq!(
                fault.span.start as usize,
                source.text().find(effect).unwrap()
            );
            assert_eq!(machine.entities.len(), 1);
        } else {
            result.unwrap();
            assert_eq!(machine.entities.len(), 2);
        }
        assert_eq!(machine.stdout, expected);

        let code = emit_c(&source, &hir).unwrap();
        let scratch = Scratch::new();
        for opt in OPTIMIZATIONS {
            let output = Command::new(scratch.build(&code, opt))
                .args(["--ticks", "2", "--tick-period", "1ns"])
                .output()
                .unwrap();
            assert_eq!(output.stdout, expected.as_bytes());
            if enabled {
                assert_eq!(output.status.code(), Some(1));
                let error = String::from_utf8(output.stderr).unwrap();
                assert!(error.contains("error[R013]"), "{error}");
                assert!(error.contains("fixture.ecs:15:5"), "{error}");
            } else {
                success(output);
            }
        }
    }
}

fn check_feedback_effect(text: &str, expected: &str, rejected: Option<&str>) {
    let source = source(text);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    let result = machine.run(&module, Time::Finite(1), 1, 8, |_, _| {});
    let site = rejected.map(|effect| {
        let start = text.find(effect).unwrap();
        let fault = result.as_ref().unwrap_err();
        assert_eq!(fault.code, "R013");
        assert_eq!(fault.span.start as usize, start);
        let prefix = &text[..start];
        let line = prefix.lines().count();
        let column = prefix.rsplit('\n').next().unwrap().len() + 1;
        format!("fixture.ecs:{line}:{column}")
    });
    if site.is_none() {
        result.unwrap();
    }
    assert_eq!(machine.stdout, expected);

    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "1", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(
            output.stdout,
            expected.as_bytes(),
            "{text}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if let Some(site) = &site {
            assert_eq!(output.status.code(), Some(1));
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(error.contains("error[R013]"), "{error}");
            assert!(error.contains(site), "{error}");
        } else {
            success(output);
        }
    }
}

#[test]
fn aggregate_feedback_checks_membership_of_the_affected_composition() {
    for (effect, rejected) in [
        ("spawn Seed {};", true),
        ("spawn Other {};", false),
        ("anchor.add(Hidden);", true),
        ("anchor.remove(Visible);", true),
        ("anchor.add(Visible);", false),
        ("other.add(Visible);", false),
    ] {
        check_feedback_effect(
            &format!(
                r#"tag Visible()
tag Hidden()
prefab Seed {{ Visible }}
prefab Other {{ Visible Hidden }}
anchor : Seed {{}}
other : Other {{}}
fn count() -> i32 {{
    mut total = 0;
    for row: entity, Visible, !Hidden {{ total += 1; }}
    return total;
}}
derive Count = count();
system React when changed Count {{
    println(Count);
    {effect}
}}
system Finish in Shutdown {{ println("finished"); }}
"#
            ),
            if rejected { "1\n" } else { "1\nfinished\n" },
            rejected.then_some(effect),
        );
    }
}

#[test]
fn aggregate_feedback_checks_pair_membership_before_the_edge_changes() {
    for (effect, rejected, count) in [
        ("left.add((Link, target));", true, 0),
        ("other.add((Link, target));", false, 0),
        ("spawn Seed {};", true, 0),
        ("left.remove((Link, target));", true, 1),
        ("despawn target;", true, 1),
        ("left.add((Link, right));", true, 1),
        ("left.add((Link, target));", false, 1),
    ] {
        let initial = if count == 0 { "" } else { "(Link, target)" };
        check_feedback_effect(
            &format!(
                r#"relation Link(weight: i32 = 1) exclusive
tag Counted()
target {{}}
right {{}}
left {{ Counted {initial} }}
other {{}}
prefab Seed {{ Counted (Link, target) }}
fn count() -> i32 {{
    mut total = 0;
    for edge: (Link, as to), Counted {{ total += 1; }}
    return total;
}}
derive Total = count();
system React when changed Total {{
    println(Total);
    {effect}
}}
system Finish in Shutdown {{ println("finished"); }}
"#
            ),
            &format!("{count}\n{}", if rejected { "" } else { "finished\n" }),
            rejected.then_some(effect),
        );
    }
}

#[test]
fn aggregate_feedback_checks_optional_presence_and_values_independently() {
    for (initial, read, effect, rejected, total) in [
        ("", "total += 1;", "anchor.add(Data, {2});", true, 0),
        (
            "Data: {1}",
            "total += 1;",
            "anchor.add(Data, {2});",
            false,
            1,
        ),
        (
            "Data: {1}",
            "total += data.value;",
            "anchor.add(Data, {2});",
            true,
            1,
        ),
        ("Data: {1}", "total += 1;", "anchor.remove(Data);", true, 1),
    ] {
        check_feedback_effect(
            &format!(
                r#"struct Data(value: i32)
anchor {{ {initial} }}
fn count() -> i32 {{
    mut total = 0;
    for row: entity, input: ?Data {{
        if let data = input {{ {read} }}
    }}
    return total;
}}
derive Total = count();
system React when changed Total {{
    println(Total);
    {effect}
}}
system Finish in Shutdown {{ println("finished"); }}
"#
            ),
            &format!("{total}\n{}", if rejected { "" } else { "finished\n" }),
            rejected.then_some(effect),
        );
    }
}

#[test]
fn aggregate_feedback_follows_projection_membership_through_nested_filters() {
    for (receiver, rejected) in [("anchor", true), ("other", false)] {
        let effect = format!("{receiver}.add(Hidden);");
        check_feedback_effect(
            &format!(
                r#"tag Visible()
tag Hidden()
tag Selected()
anchor {{ Visible Selected }}
other {{ Selected }}
derive View for (Visible, !Hidden) {{ value = 1; }}
derive SelectedView for (view: View, Selected) {{ value = view.value; }}
fn count() -> i32 {{
    mut total = 0;
    for view: SelectedView {{ total += 1; }}
    return total;
}}
derive Total = count();
system React when changed Total {{
    println(Total);
    {effect}
}}
system Finish in Shutdown {{ println("finished"); }}
"#
            ),
            if rejected { "1\n" } else { "1\nfinished\n" },
            rejected.then_some(&effect),
        );
    }
}

#[test]
fn events_keep_the_original_reaction_for_deferred_feedback() {
    check_feedback_effect(
        r#"mut health = 100;
event Hit()
event Damage()
system React when changed health {
    println(health);
    emit Hit();
}
on Hit(hit) as Relay after React { emit Damage(); }
on Damage(damage) as Apply after Relay { health -= 1; }
"#,
        "100\n",
        Some("health -= 1;"),
    );

    for (requester, rejected) in [("first", true), ("second", false)] {
        check_feedback_effect(
            &format!(
                r#"struct Data(value: i32)
struct Selection(target: entity)
event Write()
left {{ Data: {{1}} }}
right {{ Data: {{2}} }}
first {{ Selection: {{left}} }}
second {{ Selection: {{right}} }}
fn value_of(target: entity) -> i32 {{
    if let data = target[Data] {{ return data.value; }}
    return 0;
}}
derive Label for (selection: Selection) {{ value = value_of(selection.target); }}
system React for (row: entity, label: Label) when changed label.value {{
    if row == {requester} {{ emit Write(); }}
}}
on Write(write) as Apply after React {{
    if let data = left[Data] {{ data.value = 3; }}
    println("handler finished");
}}
"#
            ),
            if rejected { "" } else { "handler finished\n" },
            rejected.then_some("data.value = 3;"),
        );
    }
}

#[test]
fn rejecting_an_event_guard_keeps_its_feedback_until_publication() {
    check_feedback_effect(
        r#"struct Data(value: i32)
struct Selection(target: entity)
event Write()
left { Data: {1} }
row { Selection: {left} }
fn value_of(target: entity) -> i32 {
    if let data = target[Data] { return data.value; }
    return 0;
}
derive Label for (selection: Selection) { value = value_of(selection.target); }
system React for (label: Label) when changed label.value { emit Write(); }
fn accepts() -> bool {
    left.remove(Data);
    return false;
}
on Write(write) as Apply when accepts() after React { println("handler"); }
"#,
        "",
        Some("left.remove(Data);"),
    );
}

#[test]
fn feedback_follows_a_retained_component_after_an_earlier_command_moves_it() {
    for (receiver, rejected) in [("anchor", true), ("other", false)] {
        let effect = format!("{receiver}.add(Data, {{2}});");
        check_feedback_effect(
            &format!(
                r#"struct Data(value: i32)
tag Extra()
anchor {{ Data: {{1}} }}
other {{ Data: {{1}} }}
mut selected = anchor;
fn value_of(chosen: entity) -> i32 {{
    if let data = chosen[Data] {{ return data.value; }}
    return 0;
}}
derive Total = value_of(selected);
system React when changed Total {{
    anchor.add(Extra);
    {effect}
}}
"#
            ),
            "",
            rejected.then_some(&effect),
        );
    }
}

#[test]
fn feedback_matches_the_field_after_a_prior_handler_moves_it() {
    for (receiver, rejected) in [("anchor", true), ("other", false)] {
        check_feedback_effect(
            &format!(
                r#"struct Data(value: i32)
tag Extra()
anchor {{ Data: {{1}} }}
other {{ Data: {{1}} }}
mut selected = anchor;
event Move()
event Store()
fn value_of(chosen: entity) -> i32 {{
    if let data = chosen[Data] {{ return data.value; }}
    return 0;
}}
derive Total = value_of(selected);
system React when changed Total {{ emit Move(); }}
on Move(move) as Relocate after React {{
    anchor.add(Extra);
    emit Store();
}}
on Store(store) as Write after Relocate {{
    if let data = {receiver}[Data] {{ data.value = 2; }}
    println("finished");
}}
"#
            ),
            if rejected { "" } else { "finished\n" },
            rejected.then_some("data.value = 2;"),
        );
    }
}

#[test]
fn state_hooks_keep_only_the_rows_that_requested_the_transition() {
    for (requester, rejected) in [("first", true), ("second", false)] {
        check_feedback_effect(
            &format!(
                r#"struct Data(value: i32)
struct Selection(target: entity)
state Mode {{ Initial, Next }}
state Other {{ Idle, Ready }}
left {{ Data: {{1}} }}
right {{ Data: {{2}} }}
first {{ Selection: {{left}} }}
second {{ Selection: {{right}} }}
fn value_of(target: entity) -> i32 {{
    if let data = target[Data] {{ return data.value; }}
    return 0;
}}
derive Label for (selection: Selection) {{ value = value_of(selection.target); }}
system React for (row: entity, label: Label) when changed label.value {{
    if row == {requester} {{ transition Mode.Next; }}
}}
on enter Mode.Next as Forward {{ transition Other.Ready; }}
on enter Other.Ready as Write after Forward {{
    if let data = left[Data] {{ data.value = 3; }}
    println("hook finished");
}}
"#
            ),
            if rejected { "" } else { "hook finished\n" },
            rejected.then_some("data.value = 3;"),
        );
    }
}

#[test]
fn entity_only_aggregates_observe_empty_spawns_and_despawns() {
    let source = source(
        r#"
anchor {}
query Entities(e: entity)
fn count() -> i32 {
    mut total = 0;
    for e in Entities { total += 1; }
    return total;
}
derive Count = count();
derive Doubled = Count * 2;
mut last = anchor;
system Spawn in Startup before Observe {
    last = spawn {};
}
system Observe in Startup {
    println("{Count} {Doubled}");
}
system Remove after Watch {
    despawn last;
}
system Watch when changed Doubled {
    println("{Count} {Doubled}");
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(3), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "2 4\n2 4\n1 2\n");
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "3", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(success(result), machine.stdout.as_bytes());
    }
}

#[test]
fn state_updates_keep_effectful_guards_at_their_slot() {
    let source = source(
        r#"
state Mode { Paused, Ready }
state Network { Offline, Online }
mut changedValue = 0;
mut tick = 0;
fn guard() -> bool { println("guard"); return true; }
fn ready() -> bool { return Mode.Ready && Network.Online; }
system Advance {
    tick += 1;
    if tick == 2 { transition Mode.Ready; transition Network.Online; }
}
system Show when ready() after Advance { println("ready"); }
system Notify when guard() && Mode.Ready && changed changedValue after Show {
    println("notify");
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(3), 1, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "guard\nready\nguard\nnotify\nready\n");
    let mut code = emit_c(&source, &hir).unwrap();
    let show = declaration(&hir, &source, "Show");
    assert!(code.contains(&format!("if (recs_active_{show})")));
    let activation = format!("static void recs_activate_{show}(void) {{");
    assert!(code.contains(&activation));
    code.insert_str(0, "static unsigned fixture_activations;\n");
    code = code.replace(
        &activation,
        &format!("{activation}\n    ++fixture_activations;"),
    );
    let harness = observable(
        code,
        r#"
int main(void) {
    char *args[] = {"fixture", "--ticks", "3", "--tick-period", "1ns"};
    const int result = recs_delivery_main(5, args);
    return result ? result : fixture_activations != 2;
}
"#,
    );
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(Command::new(scratch.build(&harness, opt)).output().unwrap()),
            machine.stdout.as_bytes()
        );
    }
}

#[test]
fn removing_a_relation_target_retires_cached_projection_values() {
    let source = source(
        r#"
relation Link()
target {}
owner { (Link, target) }
derive Linked for ((Link, = target)) { label = "linked"; }
derive Caption for (linked: Linked) { value = "{linked.label}!"; }
system Read in Startup {
    if let caption = owner[Caption] { println(caption.value); }
}
system Unlink in Startup after Read {
    despawn target;
}
system Check in Startup after Unlink {
    if let caption = owner[Caption] { println(caption.value); }
    else { println("absent"); }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine.startup(&module).unwrap();
    assert_eq!(machine.stdout, "linked!\nabsent\n");
    let code = emit_c(&source, &hir).unwrap();
    let caption = declaration(&hir, &source, "Caption");
    let owner = declaration(&hir, &source, "owner");
    let owner_index = module.hir.declaration_info[..owner]
        .iter()
        .filter(|declaration| matches!(declaration.kind, crate::ir::DeclarationKind::Entity))
        .count();
    let check = format!("if (recs_projection_rows_{caption}[{owner_index}].entity) abort();");
    let mut code = code;
    code = code.replace("RECS_TEST_BOUNDARY(0, 0, 0);", &check);
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "0"])
            .output()
            .unwrap();
        assert_eq!(success(result), machine.stdout.as_bytes());
    }
}

#[test]
fn reaction_feedback_checks_the_selected_point_read() {
    let source = source(
        r#"
struct Data(value: i32)
left { Data: {1} }
right { Data: {9} }
mut selected = right;
fn get() -> i32 {
    if let data = selected[Data] { return data.value; }
    return 0;
}
derive SelectedValue = get();
system React when changed SelectedValue {
    println(SelectedValue);
    if let data = left[Data] { data.value += 1; }
    println("completed");
}
system Select after React { selected = left; }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "2", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(result.stdout, b"9\ncompleted\n2\n");
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("error[R013]"), "{error}");
        assert!(error.contains("fixture.ecs:13:32"), "{error}");
    }
}

#[test]
fn timed_reactions_keep_changes_while_inactive_until_the_next_deadline() {
    let source = source(
        r#"
state Mode { Active, Paused }
mut tick = 0;
mut input = 0;
derive Display = input * 2;
system Edit before DisplayAtDeadline {
    tick += 1;
    if tick == 2 { transition Mode.Paused; }
    if tick == 2 || tick == 3 { input += 1; }
    if tick == 4 { transition Mode.Active; }
}
system DisplayAtDeadline every 5ns when Mode.Active && changed Display {
    println("{time.elapsed}:{Display}");
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine
        .run(&module, Time::Finite(6), 5, 8, |_, _| {})
        .unwrap();
    assert_eq!(machine.stdout, "5ns:0\n25ns:4\n");
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "6", "--tick-period", "5ns"])
            .output()
            .unwrap();
        assert_eq!(success(result), machine.stdout.as_bytes());
    }
}

#[test]
fn paused_subscribers_stabilize_derivations_while_unobserved_values_stay_lazy() {
    let prefix = r#"
state Mode { Active, Paused }
mut enabled = false;
fn choose() -> i32 {
    if enabled { return Result; }
    return 1;
}
derive Result = choose();
system Pause in Startup { transition Mode.Paused; }
system Enable {
    enabled = true;
    println("enabled");
}
"#;
    let subscriber = r#"
system Observe when Mode.Active && changed Result after Enable {
    println("unexpected");
}
"#;
    for (text, observed) in [
        (prefix.to_owned(), false),
        (format!("{prefix}{subscriber}"), true),
    ] {
        let source = source(&text);
        let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
        let module = ecs::Module::new(&hir).unwrap();
        let mut machine = oracle::Machine::new(&module);
        let reference = machine.run(&module, Time::Finite(1), 1, 8, |_, _| {});
        assert_eq!(machine.stdout, "enabled\n");
        assert_eq!(
            reference.err().map(|fault| fault.code),
            observed.then_some("R015")
        );

        let code = emit_c(&source, &hir).unwrap();
        let scratch = Scratch::new();
        for opt in OPTIMIZATIONS {
            let result = Command::new(scratch.build(&code, opt))
                .args(["--ticks", "1", "--tick-period", "1ns"])
                .output()
                .unwrap();
            if observed {
                assert_eq!(result.status.code(), Some(1));
                assert_eq!(result.stdout, machine.stdout.as_bytes());
                let error = String::from_utf8(result.stderr).unwrap();
                assert!(error.contains("error[R015]"), "{error}");
                assert!(error.contains("fixture.ecs:8:1"), "{error}");
            } else {
                assert_eq!(success(result), machine.stdout.as_bytes());
            }
        }
    }
}

#[test]
fn row_feedback_uses_the_current_projection_target() {
    let source = source(
        r#"
struct Data(value: i32)
struct Selection(entity: entity)
left { Data: {1} }
right { Data: {9} }
row { Selection: {right} }
fn value_of(chosen: entity) -> i32 {
    if let data = chosen[Data] { return data.value; }
    return 0;
}
derive Label for (selection: Selection) {
    value = value_of(selection.entity);
}
system React for (label: Label) when changed label.value {
    println(label.value);
    if let data = left[Data] { data.value += 1; }
    println("completed");
}
system Select for (selection: Selection) after React { selection.entity = left; }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    let fault = machine
        .run(&module, Time::Finite(2), 1, 8, |_, _| {})
        .unwrap_err();
    assert_eq!(fault.code, "R013");
    assert_eq!(machine.stdout, "9\ncompleted\n2\n");
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "2", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(result.stdout, machine.stdout.as_bytes());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("error[R013]"), "{error}");
        assert!(error.contains("fixture.ecs:16:32"), "{error}");
    }
}

#[test]
fn structural_feedback_checks_the_recipient_at_publication() {
    let source = source(
        r#"
struct Data(value: i32)
left { Data: {1} }
right { Data: {9} }
mut selected = left;
fn get() -> i32 {
    if let data = selected[Data] { return data.value; }
    return 0;
}
derive SelectedValue = get();
system React when changed SelectedValue {
    println(SelectedValue);
    right.remove(Data);
    println("queued");
}
system Select after React { selected = right; right.add(Data, {9}); }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    let fault = machine
        .run(&module, Time::Finite(2), 1, 8, |_, _| {})
        .unwrap_err();
    assert_eq!(fault.code, "R013");
    assert_eq!(machine.stdout, "1\nqueued\n9\nqueued\n");
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "2", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(result.stdout, machine.stdout.as_bytes());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("error[R013]"), "{error}");
        assert!(error.contains("fixture.ecs:13:5"), "{error}");
    }
}

#[test]
fn projection_replaces_target_subscriptions_and_retires_owned_cache() {
    let source = source(
        r#"
struct Data(value: i32)
struct Selection(entity: entity, enabled: bool)
left { Data: {1} }
right { Data: {9} }
row { Selection: {right, true} }
fn value_of(chosen: entity, enabled: bool) -> i32 {
    if enabled {
        if let data = chosen[Data] { return data.value; }
    }
    return 0;
}
derive Label for (selection: Selection) { text = "{value_of(selection.entity, selection.enabled)}"; }
system Read in Startup {
    if let label = row[Label] {
        println(label.text);
        if let data = left[Data] { data.value += 1; }
        println(label.text);
        if let selection = row[Selection] { selection.entity = left; }
        println(label.text);
        if let data = right[Data] { data.value += 1; }
        println(label.text);
        if let data = left[Data] { data.value += 1; }
        println(label.text);
        if let selection = row[Selection] { selection.enabled = false; }
        println(label.text);
        if let data = left[Data] { data.value += 1; }
        println(label.text);
    }
    row.remove(Selection);
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine.startup(&module).unwrap();
    assert_eq!(machine.stdout, "9\n9\n2\n2\n3\n0\n0\n");

    let mut code = emit_c(&source, &hir).unwrap();
    let label = declaration(&hir, &source, "Label");
    let entity = declaration(&hir, &source, "row");
    let index = hir.declaration_info[..entity]
        .iter()
        .filter(|declaration| matches!(declaration.kind, crate::ir::DeclarationKind::Entity))
        .count();
    let field = hir.declarations[label].fields.start;
    let refresh = format!("recs_begin_reads(&row->reads_{field});");
    assert!(code.contains(&refresh));
    code.insert_str(0, "static unsigned fixture_refreshes;\n");
    code = code.replace(&refresh, &format!("++fixture_refreshes; {refresh}"));
    let retired = format!(
        "if (recs_projection_rows_{label}[{index}].entity || recs_projection_rows_{label}[{index}].reads_{field}.count) abort();"
    );
    code = code.replace("RECS_TEST_BOUNDARY(0, 0, 0);", &retired);
    let harness = observable(
        code,
        r#"
int main(void) {
    char *args[] = {"fixture", "--ticks", "0"};
    const int result = recs_delivery_main(3, args);
    return result ? result : fixture_refreshes != 4;
}
"#,
    );
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(Command::new(scratch.build(&harness, opt)).output().unwrap()),
            machine.stdout.as_bytes()
        );
    }
}

#[test]
fn projection_cycle_checks_the_selected_row_before_serializing_a_value() {
    let source = source(
        r#"
struct Selection(entity: entity)
base {}
first { Selection: {base} }
second { Selection: {first} }
fn value_of(target: entity) -> i32 {
    if let path = target[Path] { return path.value; }
    return 1;
}
derive Path for (selection: Selection) { value = value_of(selection.entity); }
system Read in Startup {
    println(value_of(second));
    if let selection = first[Selection] { selection.entity = second; }
    println(value_of(first));
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    assert_eq!(machine.startup(&module).unwrap_err().code, "R015");
    assert_eq!(machine.stdout, "1\n");

    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "0"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(result.stdout, machine.stdout.as_bytes());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("error[R015]"), "{error}");
        assert!(error.contains("fixture.ecs:10:"), "{error}");
    }
}

#[test]
fn state_feedback_is_checked_before_exit_hooks() {
    let source = source(
        r#"
state Mode { First, Second }
mut enabled = false;
fn read() -> bool {
    if enabled { return Mode.First; }
    return false;
}
derive Ready = read();
on exit Mode.First { println("exit"); }
system React when changed Ready {
    transition Mode.Second;
    println("queued");
}
system Enable after React {
    enabled = true;
    transition Mode.First;
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    let fault = machine
        .run(&module, Time::Finite(2), 1, 8, |_, _| {})
        .unwrap_err();
    assert_eq!(fault.code, "R013");
    assert_eq!(machine.stdout, "queued\nexit\nqueued\n");

    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "2", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(result.stdout, machine.stdout.as_bytes());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("error[R013]"), "{error}");
        assert!(error.contains("fixture.ecs:11:5"), "{error}");
    }
}

#[test]
fn deferred_feedback_uses_the_row_that_queued_the_command() {
    let source = source(
        r#"
struct Data(value: i32)
struct Selection(entity: entity)
left { Data: {1} }
right { Data: {2} }
first { Selection: {left} }
second { Selection: {right} }
fn value_of(chosen: entity) -> i32 {
    if let data = chosen[Data] { return data.value; }
    return 0;
}
derive Label for (selection: Selection) { value = value_of(selection.entity); }
system React for (row: entity, label: Label) when changed label.value {
    if row == first { left.remove(Data); }
    println(label.value);
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    let fault = machine
        .run(&module, Time::Finite(1), 1, 8, |_, _| {})
        .unwrap_err();
    assert_eq!(fault.code, "R013");
    assert_eq!(machine.stdout.lines().count(), 2);

    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "1", "--tick-period", "1ns"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        let output = String::from_utf8(result.stdout).unwrap();
        let mut lines: Vec<_> = output.lines().collect();
        lines.sort_unstable();
        assert_eq!(lines, ["1", "2"]);
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains("error[R013]"), "{error}");
        assert!(error.contains("fixture.ecs:14:23"), "{error}");
    }
}

#[test]
fn projection_fixed_routes_share_global_versions_and_capture_only_selected_reads() {
    let source = source(
        r#"
struct Data(value: i32)
struct Selection(target: entity, enabled: bool)
left { Data: {1} }
right { Data: {9} }
first { Selection: {left, false} }
second { Selection: {right, false} }
query Selections(row: entity, selection: Selection)
mut scale = 10;
fn bias() -> i32 { return scale; }
fn choose(selection: &Selection) -> entity { return selection.target; }
fn lookup(target: entity) -> i32 {
    if let data = target[Data] { return data.value; }
    return 0;
}
fn conditional(enabled: bool) -> i32 {
    if enabled { return bias(); }
    return 0;
}
fn select(selection: &mut Selection, target: entity) { selection.target = target; }
derive View for (selection: Selection) {
    mixed = bias() + lookup(choose(&selection)) + lookup(choose(&selection));
    optional = conditional(selection.enabled);
    fixed = bias();
}
system Read in Startup {
    if let a = first[View] {
        if let b = second[View] {
            println("{a.mixed} {b.mixed} {a.optional}");
            if let selection = first[Selection] { select(&mut selection, right); }
            println("{a.mixed} {b.mixed} {a.optional}");
            scale = 20;
            println("{a.mixed} {b.mixed} {a.optional}");
            for row, selection in Selections {
                if row == first { selection.enabled = true; }
            }
            println("{a.mixed} {b.mixed} {a.optional}");
            scale = 30;
            println("{a.mixed} {b.mixed} {a.optional} {b.fixed}");
        }
    }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine.startup(&module).unwrap();
    assert_eq!(
        machine.stdout,
        "12 28 0\n28 28 0\n38 38 0\n38 38 20\n48 48 30 30\n"
    );

    let mut code = emit_c(&source, &hir).unwrap();
    let view = declaration(&hir, &source, "View");
    let first = declaration(&hir, &source, "first");
    let row = hir.declaration_info[..first]
        .iter()
        .filter(|declaration| matches!(declaration.kind, crate::ir::DeclarationKind::Entity))
        .count();
    let mixed = hir.declarations[view].fields.start;
    let optional = mixed + 1;
    let fixed = optional + 1;
    let native = crate::native::lower::lower(&module).unwrap();
    assert_eq!(
        native.host.projection_fixed_routes[&(mixed as usize)],
        native.host.projection_fixed_routes[&(fixed as usize)],
    );
    code.insert_str(0, "static unsigned fixture_mixed, fixture_optional;\n");
    for (field, counter) in [(mixed, "mixed"), (optional, "optional")] {
        let refresh = format!("recs_begin_reads(&row->reads_{field});");
        assert!(code.contains(&refresh));
        code = code.replace(&refresh, &format!("++fixture_{counter}; {refresh}"));
    }
    code = code.replace(
        "RECS_TEST_BOUNDARY(0, 0, 0);",
        &format!("if (recs_projection_rows_{view}[{row}].reads_{mixed}.count != 1 || recs_projection_rows_{view}[{row}].reads_{optional}.count != 1) abort();"),
    );
    let harness = observable(
        code,
        r#"
int main(void) {
    char *args[] = {"fixture", "--ticks", "0"};
    const int result = recs_delivery_main(3, args);
    if (result || fixture_mixed != 7 || fixture_optional != 3) return 1;

    uint32_t values[16] = {0};
    recs_read_log log = {0};
    recs_begin_reads(&log);
    for (size_t i = 0; i < 16; ++i) recs_record_read(&log, &values[i], sizeof(values[i]));
    recs_read_source *sources = log.sources;
    recs_read_bucket *buckets = log.buckets;
    for (size_t i = 0; i < 16; ++i) recs_record_read(&log, &values[i], sizeof(values[i]));
    if (log.count != 16 || log.buckets != buckets) return 2;
    recs_finish_reads(&log);

    recs_begin_reads(&log);
    recs_record_read(&log, values, sizeof(values[0]));
    recs_finish_reads(&log);
    if (log.count != 1 || recs_reads_overlap(&log, values + 1, sizeof(values[0]))) return 3;
    if (log.sources != sources || log.buckets != buckets) return 4;
    recs_drop_reads(&log);
    return 0;
}
"#,
    );
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(Command::new(scratch.build(&harness, opt)).output().unwrap()),
            machine.stdout.as_bytes()
        );
    }
}

#[test]
fn fixed_projection_pair_routes_match_both_endpoints_through_a_chain() {
    let source = source(
        r#"
relation Link(value: i32)
left {}
right {}
first { (Link, left): {1} (Link, right): {2} }
second { (Link, left): {3} }
derive Weight for (link: (Link, = left)) { value = link.value; }
derive Label for (weight: Weight) { text = "{weight.value}"; }
fn bump(value: &mut i32) { value += 1; }
system Read in Startup {
    if let a = first[Label] {
        if let b = second[Label] {
            println("{a.text} {b.text}");
            if let link = first[(Link, right)] { link.value += 1; }
            println("{a.text} {b.text}");
            if let link = first[(Link, left)] { bump(&mut link.value); }
            println("{a.text} {b.text}");
            if let link = second[(Link, left)] { link.value += 1; }
            println("{a.text} {b.text}");
        }
    }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine.startup(&module).unwrap();
    assert_eq!(machine.stdout, "1 3\n1 3\n2 3\n2 4\n");

    let label = declaration(&hir, &source, "Label");
    let field = hir.declarations[label].fields.start;
    let check = format!("if (row->version_{field} == version) return;");
    let mut code = emit_c(&source, &hir).unwrap();
    assert!(code.contains(&check));
    code.insert_str(0, "static unsigned fixture_refreshes;\n");
    code = code.replace(&check, &format!("{check}\n    ++fixture_refreshes;"));
    let harness = observable(
        code,
        r#"
int main(void) {
    char *args[] = {"fixture", "--ticks", "0"};
    const int result = recs_delivery_main(3, args);
    return result ? result : fixture_refreshes != 4;
}
"#,
    );
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(Command::new(scratch.build(&harness, opt)).output().unwrap()),
            machine.stdout.as_bytes()
        );
    }
}

#[test]
fn initial_world_and_prefab_values_at_each_publication() {
    use oracle::Publication::*;
    let source = source(
        r#"
struct Data(text: string = "seed", target: entity = later)
relation Link(weight: i32)
prefab Seed { Data (Link, later): {3} }
first : Seed {}
mut selected = later;
second : Seed {}
later { Data: {"later", first} }
state Mode { Initial }
mut trace = "";
fn observe() {
    if let a = first[Data] { if let b = second[Data] {
        if let target = a.target[Data] {
            if let link = second[(Link, selected)] {
                trace = "{a.text}/{b.text}/{target.text}/{link.weight}";
                println(trace);
            }
        }
    } }
}
on enter Mode.Initial {
    observe();
    if let a = first[Data] { a.text = "changed"; }
    if let link = first[(Link, later)] { link.weight = 9; }
}
system Start in Startup { observe(); }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let trace = declaration(&hir, &source, "trace");
    let snapshots = std::cell::RefCell::new(Vec::new());
    let mut machine = oracle::Machine::new(&module);
    machine.observer = Some(Box::new(|point, world| {
        let Some(oracle::Value::Scalar(Constant::String(value))) = &world.globals[trace] else {
            panic!("expected trace string")
        };
        snapshots.borrow_mut().push((point, value.to_string()));
    }));
    machine.startup(&module).unwrap();
    let first = "seed/seed/later/3";
    let second = "changed/seed/later/3";
    let expected = format!("{first}\n{second}\n");
    assert_eq!(machine.stdout, expected);
    assert_eq!(
        *snapshots.borrow(),
        [
            (InitialWorld, String::new()),
            (Hook(module.schedule.facts.initial_hooks[0]), first.into()),
            (Initialization, first.into()),
            (
                Invocation(crate::syntax::ast::DeclId::from_index(declaration(
                    &hir, &source, "Start"
                ))),
                second.into()
            ),
        ]
    );
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(
                Command::new(scratch.build(&code, opt))
                    .args(["--ticks", "0"])
                    .output()
                    .unwrap()
            ),
            expected.as_bytes()
        );
    }
}

#[test]
fn initial_derived_fault_precedes_hooks_and_startup() {
    let source = source(
        r#"mut divisor = 0;
derive Quotient = 1 / divisor;
state Mode { Initial }
on enter Mode.Initial { println("hook"); }
system Start in Startup { println("startup"); }
system React when changed Quotient { println(Quotient); }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine.observer = Some(Box::new(|point, _| {
        panic!("unexpected publication {point:?}")
    }));
    let fault = machine.startup(&module).unwrap_err();
    assert_eq!(fault.code, "N102");
    assert_eq!(&source.text()[fault.span.range()], "1 / divisor");
    assert!(machine.stdout.is_empty());
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let result = Command::new(scratch.build(&code, opt))
            .args(["--ticks", "0"])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let diagnostic = String::from_utf8(result.stderr).unwrap();
        assert!(
            diagnostic.contains("error[N102]") && diagnostic.contains("fixture.ecs:2:19"),
            "{diagnostic}"
        );
    }
}

#[test]
fn transition_and_batch_publications_preserve_observable_order() {
    use oracle::Publication::*;
    let source = source(
        r#"
state Mode { Idle, Ready }
event Item(digit: i32)
mut total = 0;
system Begin in Startup {
    emit Item(2);
    transition Mode.Ready;
    emit Item(7);
}
on exit Mode.Idle as Leave { total = 1; println("exit {Mode.Idle}"); }
on enter Mode.Ready as Enter { total += 2; println("enter {Mode.Ready}"); }
on Item(item) as Deliver when Mode.Ready {
    total = total * 10 + item.digit;
    println(total);
}
system End in Shutdown { println(total); }
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let id = |name| crate::syntax::ast::DeclId::from_index(declaration(&hir, &source, name));
    let total = declaration(&hir, &source, "total");
    let snapshots = std::cell::RefCell::new(Vec::new());
    let mut machine = oracle::Machine::new(&module);
    machine.observer = Some(Box::new(|point, world| {
        let Some(oracle::Value::Scalar(Constant::Int(value))) = world.globals[total] else {
            panic!("expected integer total")
        };
        snapshots
            .borrow_mut()
            .push((point, value, world.state(id("Mode"))));
    }));
    machine
        .run(&module, Time::Finite(1), 1, 8, |_, _| {})
        .unwrap();
    let handler = id("Deliver");
    let item = |digit| {
        oracle::Value::Record(
            id("Item"),
            vec![oracle::Value::Scalar(Constant::Int(digit))],
        )
    };
    assert_eq!(
        *snapshots.borrow(),
        [
            (InitialWorld, 0, 0),
            (Initialization, 0, 0),
            (Hook(id("Leave")), 1, 0),
            (StateWave, 1, 1),
            (Hook(id("Enter")), 3, 1),
            (
                EventBatch {
                    handler,
                    values: [item(2), item(7)].into()
                },
                3,
                1
            ),
            (EventGuards, 3, 1),
            (Invocation(id("Begin")), 3, 1),
            (
                Clock {
                    simulation: 1,
                    delta: 1
                },
                3,
                1
            ),
            (Invocation(handler), 327, 1),
            (Invocation(id("End")), 327, 1),
        ]
    );
    let expected = "exit true\nenter true\n32\n327\n327\n";
    assert_eq!(machine.stdout, expected);
    let code = emit_c(&source, &hir).unwrap();
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(
                Command::new(scratch.build(&code, opt))
                    .args(["--ticks", "1", "--tick-period", "1ns"])
                    .output()
                    .unwrap()
            ),
            expected.as_bytes()
        );
    }
}
