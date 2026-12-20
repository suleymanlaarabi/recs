use super::*;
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

/// A C fixture that prints the boundary kind, both clocks and the `trace`
/// global at each boundary, after `fixture`.
fn boundary_fixture(fixture: &str) -> String {
    format!(
        "{fixture}\n\
         void recs_test_boundary(int kind, uint64_t simulation, uint64_t real, const recs_string *trace) {{\n\
             printf(\"%d %\" PRIu64 \" %\" PRIu64 \" \", kind, simulation, real);\n\
             fwrite(trace->data, 1, trace->length, stdout);\n\
             putchar('\\n');\n\
         }}\n"
    )
}

/// Builds `text` at each optimization level with the boundary trace of the
/// `trace` global and the C `fixture`, and runs it with `args`.
fn run_traced(
    text: &str,
    trace: usize,
    fixture: &str,
    catch_up: Option<u32>,
    args: &[&str],
) -> Vec<Output> {
    let fixture = boundary_fixture(fixture);
    OPTIMIZATIONS
        .iter()
        .map(|&opt| {
            run_build(
                &Build {
                    text,
                    catch_up: catch_up.and_then(std::num::NonZeroU32::new),
                    hooks: TestHooks {
                        trace: Some(trace),
                        ..TestHooks::default()
                    },
                    fixture: &fixture,
                    ..Build::default()
                },
                opt,
                args,
            )
        })
        .collect()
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

fn check_trace(text: &str, ticks: u64, period: u64, tail: &str) {
    let (source, hir) = lowered(text);
    let trace = declaration(&hir, &source, "trace");
    let expected = reference_trace(&hir, trace, ticks, period, 8);
    assert!(expected.ends_with(tail), "{text}\n{expected}");
    let (ticks, period) = (ticks.to_string(), format!("{period}ns"));
    for output in run_traced(
        text,
        trace,
        "",
        None,
        &["--ticks", &ticks, "--tick-period", &period],
    ) {
        assert_eq!(
            String::from_utf8(success(output)).unwrap(),
            expected,
            "{text}"
        );
    }
}

type Trace<'a> = (&'a str, u64, u64, &'a str);

#[test]
fn projections_and_row_reactions_match_the_oracle() {
    let cases: &[(&str, &str, u64, u64, &str)] = &[
        (
            "projection aliases refresh and copies keep their value",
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
            0,
            1,
            "1/2\n1/1\n4\n1\n1\nabsent\n3\n",
        ),
        (
            "a static projection refreshes after a scan write",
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
            3,
            1,
            "11\n22\n33\n",
        ),
        (
            "row reactions keep field invalidations and reset on reentry",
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
            6,
            1,
            "1:0\n2:1\n5:1\n5:1\n",
        ),
        (
            "changed projection windows use published values",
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
            6,
            1,
            "2\n2\n6\n6\n6\n10\n",
        ),
        (
            "row reactions index complete relation matches",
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
            5,
            1,
            "2\n2\n3\n6\n6\n",
        ),
        (
            "a changed projection binding runs once per published row",
            r#"
struct Data(x: i32)
derive View for (data: Data) { value = data.x * 2; }
row { Data: {3} }
system Each for (view: changed View) when changed view.value {
    println(view.value);
}
"#,
            2,
            1,
            "6\n",
        ),
        (
            "entity-only aggregates observe empty spawns and despawns",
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
            3,
            1,
            "2 4\n2 4\n1 2\n",
        ),
        (
            "timed reactions keep changes while inactive until the next deadline",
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
            6,
            5,
            "5ns:0\n25ns:4\n",
        ),
    ];
    each_case(cases, |&(name, text, ticks, period, expected)| {
        println!("{name}");
        check(text, ticks, period, expected);
    });
}

#[test]
fn event_batches_match_the_oracle_trace() {
    let cases: &[Trace] = &[
        (
            r#"
event Step(value: i32)
mut trace = "";
system Start in Startup { emit Step(1); emit Step(2); }
on Step(step) {
    trace = "{trace} {step.value}";
    if step.value < 3 { emit Step(step.value + 2); }
}
"#,
            2,
            1,
            "0 0 0 \n1 1 1  1 2\n1 2 2  1 2 3 4\n2 2 2  1 2 3 4\n",
        ),
        (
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
            3,
            1,
            "2 3 3  request=1 open=1 closed=2 request=3\n",
        ),
        (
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
            2,
            1,
            "0 0 0 \n1 1 1  65537/true 65537/true\n2 1 1  65537/true 65537/true shutdown\n",
        ),
        (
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
            2,
            1,
            "2 2 2  exit:true/true link:true load:true launch saw=2 HP=8 HP=5 HP=4 saw=3 saw=1\n",
        ),
    ];
    each_case(cases, |&(text, ticks, period, tail)| {
        check_trace(text, ticks, period, tail)
    });
}

#[test]
fn cadences_match_the_oracle_trace() {
    let frame_delta = r#"
mut trace = "";
fn frame_delta() -> duration { return time.delta; }
derive Frame = frame_delta();
derive Text = "delta={Frame}";
system Begin in Startup { trace = "{trace} start:{time.delta}"; }
system Changed when changed Text before Log { trace = "{trace} {Text}"; }
system Log { trace = "{trace} frame:{frame_delta()}"; }
system End in Shutdown { trace = "{trace} end:{time.delta}"; }
"#;
    let cases: &[Trace] = &[
        (frame_delta, 0, 7, "2 0 0  start:0ns end:0ns\n"),
        (
            frame_delta,
            2,
            7,
            "2 14 14  start:0ns delta=7ns frame:7ns frame:7ns end:7ns\n",
        ),
        (
            r#"
struct Position(x: f32)
struct Velocity(x: f32)
phase Physics every 5ms after Update
slow { Position: {0.0} Velocity: {0.0} }
body { Position: {0.0} Velocity: {100.0} }
mut trace = "";
system Advance in Physics for (pos: Position, vel: Velocity) when vel.x > 0.0 {
    pos.x += vel.x * (time.step.seconds() as f32);
}
system Sample in Shutdown {
    if let pos = body[Position] { trace = "{pos.x}"; }
}
"#,
            1,
            20_000_000,
            "2 20000000 20000000 2\n",
        ),
        (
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
            6,
            1,
            "0 0 0 initial\n1 1 1 initial\n1 2 2 initial\n1 3 3 initial\n1 4 4 initial\n1 5 5 initial\n1 6 6 initial 0.000000006:1\n2 6 6 initial 0.000000006:1\n",
        ),
        (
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
            4,
            16_000_000,
            "2 64000000 64000000  S16000000ns/16000000ns R16000000ns/16000000ns S48000000ns/16000000ns R48000000ns/16000000ns S64000000ns/16000000ns R64000000ns/16000000ns\n",
        ),
        (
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
            2,
            32_000_000,
            "0 0 0 \n1 32000000 32000000  resume:10000000ns/32000000ns\n1 64000000 64000000  resume:10000000ns/32000000ns physics:48000000ns/32000000ns physics:64000000ns/32000000ns\n2 64000000 64000000  resume:10000000ns/32000000ns physics:48000000ns/32000000ns physics:64000000ns/32000000ns\n",
        ),
    ];
    each_case(cases, |&(text, ticks, period, tail)| {
        check_trace(text, ticks, period, tail)
    });
}

#[test]
fn change_windows_match_the_oracle_trace() {
    let relations = r#"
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
    let migrated = relations.replace("// MIGRATE", "a.add(Mark);");
    let relation_tail = "2 5 5  12/4/0 5/5/1 16/9/0 0/0/0 0/0/0\n";
    let cases: &[Trace] = &[
        (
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
            5,
            1,
            "2 5 5  15/15 [15] 10/10 20/20 47/47 [47] 0/0 [0]\n",
        ),
        (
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
            4,
            1,
            "2 4 4  10 9 5 0\n",
        ),
        (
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
            6,
            1,
            "2 6 6  15/0/15/4 12/0/0/5 0/1/12/0 10/0/10/0 25/0/25/0 0/0/0/0\n",
        ),
        (relations, 5, 1, relation_tail),
        (&migrated, 5, 1, relation_tail),
        (
            // Equal global writes notify; equal derived results do not.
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
            4,
            16_000_000,
            "0 0 0 \n1 16000000 16000000  notified\n1 32000000 32000000  notified\n1 48000000 48000000  notified notified\n1 64000000 64000000  notified notified\n2 64000000 64000000  notified notified\n",
        ),
    ];
    each_case(cases, |&(text, ticks, period, tail)| {
        check_trace(text, ticks, period, tail)
    });
}

#[test]
fn cadence_groups_and_periodic_phases_preserve_order_and_debt() {
    let text = r#"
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
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let expected = reference_trace(&hir, trace, 2, 7, 2);
    for output in run_traced(
        text,
        trace,
        "",
        Some(2),
        &["--ticks", "2", "--tick-period", "7ns"],
    ) {
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
        assert_eq!(
            output.lines().last().unwrap(),
            "2 14 14  F2ns/7ns S3ns/7ns R3ns/7ns F4ns/7ns S6ns/7ns R6ns/7ns P5ns/7ns A5ns/7ns D F6ns/7ns F8ns/7ns S9ns/7ns R9ns/7ns P10ns/7ns A10ns/7ns D"
        );
    }
}

#[test]
fn aggregate_feedback_checks_the_rows_and_values_it_read() {
    let reaction = r#"
derive Count = count();
system React when changed Count {
    println(Count);
    EFFECT
}
system Finish in Shutdown { println("finished"); }
"#;
    let scan = r#"prefab Empty {}
anchor {}
mut enabled = ENABLED;
query Entities(row: entity)
fn count() -> i32 {
    mut total = 0;
    if enabled {
        for row in Entities { total += 1; }
    }
    return total;
}"#;
    let membership = r#"tag Visible()
tag Hidden()
prefab Seed { Visible }
prefab Other { Visible Hidden }
anchor : Seed {}
other : Other {}
fn count() -> i32 {
    mut total = 0;
    for row: entity, Visible, !Hidden { total += 1; }
    return total;
}"#;
    let pairs = r#"relation Link(weight: i32 = 1) exclusive
tag Counted()
target {}
right {}
left { Counted INITIAL }
other {}
prefab Seed { Counted (Link, target) }
fn count() -> i32 {
    mut total = 0;
    for edge: (Link, as to), Counted { total += 1; }
    return total;
}"#;
    let optional = r#"struct Data(value: i32)
anchor { INITIAL }
fn count() -> i32 {
    mut total = 0;
    for row: entity, input: ?Data {
        if let data = input { READ }
    }
    return total;
}"#;
    let nested = r#"tag Visible()
tag Hidden()
tag Selected()
anchor { Visible Selected }
other { Selected }
derive View for (Visible, !Hidden) { value = 1; }
derive SelectedView for (view: View, Selected) { value = view.value; }
fn count() -> i32 {
    mut total = 0;
    for view: SelectedView { total += 1; }
    return total;
}"#;
    let one = "(Link, target)";
    let data = "Data: {1}";
    // (program, substitutions, effect, count printed, rejected)
    let cases: &[(&str, &[(&str, &str)], &str, &str, bool)] = &[
        (scan, &[("ENABLED", "true")], "spawn Empty {};", "1", true),
        (scan, &[("ENABLED", "true")], "despawn anchor;", "1", true),
        (scan, &[("ENABLED", "false")], "spawn Empty {};", "0", false),
        (membership, &[], "spawn Seed {};", "1", true),
        (membership, &[], "spawn Other {};", "1", false),
        (membership, &[], "anchor.add(Hidden);", "1", true),
        (membership, &[], "anchor.remove(Visible);", "1", true),
        (membership, &[], "anchor.add(Visible);", "1", false),
        (membership, &[], "other.add(Visible);", "1", false),
        (
            pairs,
            &[("INITIAL", "")],
            "left.add((Link, target));",
            "0",
            true,
        ),
        (
            pairs,
            &[("INITIAL", "")],
            "other.add((Link, target));",
            "0",
            false,
        ),
        (pairs, &[("INITIAL", "")], "spawn Seed {};", "0", true),
        (
            pairs,
            &[("INITIAL", one)],
            "left.remove((Link, target));",
            "1",
            true,
        ),
        (pairs, &[("INITIAL", one)], "despawn target;", "1", true),
        (
            pairs,
            &[("INITIAL", one)],
            "left.add((Link, right));",
            "1",
            true,
        ),
        (
            pairs,
            &[("INITIAL", one)],
            "left.add((Link, target));",
            "1",
            false,
        ),
        (
            optional,
            &[("INITIAL", ""), ("READ", "total += 1;")],
            "anchor.add(Data, {2});",
            "0",
            true,
        ),
        (
            optional,
            &[("INITIAL", data), ("READ", "total += 1;")],
            "anchor.add(Data, {2});",
            "1",
            false,
        ),
        (
            optional,
            &[("INITIAL", data), ("READ", "total += data.value;")],
            "anchor.add(Data, {2});",
            "1",
            true,
        ),
        (
            optional,
            &[("INITIAL", data), ("READ", "total += 1;")],
            "anchor.remove(Data);",
            "1",
            true,
        ),
        (nested, &[], "anchor.add(Hidden);", "1", true),
        (nested, &[], "other.add(Hidden);", "1", false),
    ];
    each_case(
        cases,
        |&(program, substitutions, effect, count, rejected)| {
            let mut text = format!("{program}{}", reaction.replace("EFFECT", effect));
            for (from, to) in substitutions {
                text = text.replace(from, to);
            }
            if rejected {
                check_run(&text, 1, 1, &format!("{count}\n"), Some(("R013", effect)));
            } else {
                check(&text, 1, 1, &format!("{count}\nfinished\n"));
            }
        },
    );
}

#[test]
fn reaction_feedback_checks_the_recipient_at_publication() {
    let events = r#"struct Data(value: i32)
struct Selection(target: entity)
event Write()
left { Data: {1} }
right { Data: {2} }
first { Selection: {left} }
second { Selection: {right} }
fn value_of(target: entity) -> i32 {
    if let data = target[Data] { return data.value; }
    return 0;
}
derive Label for (selection: Selection) { value = value_of(selection.target); }
system React for (row: entity, label: Label) when changed label.value {
    if row == REQUESTER { emit Write(); }
}
on Write(write) as Apply after React {
    if let data = left[Data] { data.value = 3; }
    println("handler finished");
}
"#;
    let retained = r#"struct Data(value: i32)
tag Extra()
anchor { Data: {1} }
other { Data: {1} }
mut selected = anchor;
fn value_of(chosen: entity) -> i32 {
    if let data = chosen[Data] { return data.value; }
    return 0;
}
derive Total = value_of(selected);
system React when changed Total {
    anchor.add(Extra);
    EFFECT
}
"#;
    let moved = r#"struct Data(value: i32)
tag Extra()
anchor { Data: {1} }
other { Data: {1} }
mut selected = anchor;
event Move()
event Store()
fn value_of(chosen: entity) -> i32 {
    if let data = chosen[Data] { return data.value; }
    return 0;
}
derive Total = value_of(selected);
system React when changed Total { emit Move(); }
on Move(move) as Relocate after React {
    anchor.add(Extra);
    emit Store();
}
on Store(store) as Write after Relocate {
    if let data = RECEIVER[Data] { data.value = 2; }
    println("finished");
}
"#;
    let hooks = r#"struct Data(value: i32)
struct Selection(target: entity)
state Mode { Initial, Next }
state Other { Idle, Ready }
left { Data: {1} }
right { Data: {2} }
first { Selection: {left} }
second { Selection: {right} }
fn value_of(target: entity) -> i32 {
    if let data = target[Data] { return data.value; }
    return 0;
}
derive Label for (selection: Selection) { value = value_of(selection.target); }
system React for (row: entity, label: Label) when changed label.value {
    if row == REQUESTER { transition Mode.Next; }
}
on enter Mode.Next as Forward { transition Other.Ready; }
on enter Other.Ready as Write after Forward {
    if let data = left[Data] { data.value = 3; }
    println("hook finished");
}
"#;
    let deferred = r#"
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
"#
    .replace("println(label.value);", "println(\"row\");");
    let mut cases: Vec<(String, u64, &str, Option<&str>)> = vec![
        (
            r#"mut health = 100;
event Hit()
event Damage()
system React when changed health {
    println(health);
    emit Hit();
}
on Hit(hit) as Relay after React { emit Damage(); }
on Damage(damage) as Apply after Relay { health -= 1; }
"#
            .into(),
            1,
            "100\n",
            Some("health -= 1;"),
        ),
        (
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
"#
            .into(),
            1,
            "",
            Some("left.remove(Data);"),
        ),
        (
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
"#
            .into(),
            2,
            "9\ncompleted\n2\n",
            Some("data.value += 1;"),
        ),
        (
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
"#
            .into(),
            2,
            "9\ncompleted\n2\n",
            Some("data.value += 1;"),
        ),
        (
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
"#
            .into(),
            2,
            "1\nqueued\n9\nqueued\n",
            Some("right.remove(Data);"),
        ),
        (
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
"#
            .into(),
            2,
            "queued\nexit\nqueued\n",
            Some("transition Mode.Second;"),
        ),
        (deferred, 1, "row\nrow\n", Some("left.remove(Data);")),
    ];
    let pass = |text: &str, receiver: &str| {
        text.replace("REQUESTER", receiver)
            .replace("RECEIVER", receiver)
    };
    for (first, second, rejected) in [("first", "anchor", true), ("second", "other", false)] {
        let finish = |line: &'static str| if rejected { "" } else { line };
        let at = |effect: &'static str| rejected.then_some(effect);
        cases.push((
            pass(&events, first),
            1,
            finish("handler finished\n"),
            at("data.value = 3;"),
        ));
        cases.push((
            pass(&hooks, first),
            1,
            finish("hook finished\n"),
            at("data.value = 3;"),
        ));
        cases.push((
            pass(&moved, second),
            1,
            finish("finished\n"),
            at("data.value = 2;"),
        ));
        let effect = format!("{second}.add(Data, {{2}});");
        cases.push((
            retained.replace("EFFECT", &effect),
            1,
            "",
            at("anchor.add(Data, {2});"),
        ));
    }
    each_case(&cases, |(text, ticks, expected, at)| {
        check_run(text, *ticks, 1, expected, at.map(|at| ("R013", at)));
    });
}

#[test]
fn derived_faults_report_cycles_and_initial_values_before_hooks() {
    let paused = r#"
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
    let observed = format!(
        "{paused}{}",
        r#"
system Observe when Mode.Active && changed Result after Enable {
    println("unexpected");
}
"#
    );
    // An unobserved derivation stays lazy; a paused subscriber still stabilizes it.
    let cases: &[(&str, u64, &str, Option<(&str, &str)>)] = &[
        (paused, 1, "enabled\n", None),
        (&observed, 1, "enabled\n", Some(("R015", "derive Result"))),
        (
            r#"mut divisor = 0;
derive Quotient = 1 / divisor;
state Mode { Initial }
on enter Mode.Initial { println("hook"); }
system Start in Startup { println("startup"); }
system React when changed Quotient { println(Quotient); }
"#,
            0,
            "",
            Some(("N102", "1 / divisor")),
        ),
    ];
    each_case(cases, |&(text, ticks, expected, fault)| {
        check_run(text, ticks, 1, expected, fault);
    });
    // A projection cycle is checked on the selected row before serializing.
    // The oracle and the native code report different columns on line 10.
    let (source, hir) = lowered(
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
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    assert_eq!(machine.startup(&module).unwrap_err().code, "R015");
    assert_eq!(machine.stdout, "1\n");
    for output in run_llvm(source.text(), &["--ticks", "0"]) {
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stdout, b"1\n");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains("error[R015]") && error.contains("fixture.ecs:10:"),
            "{error}"
        );
    }
}

fn entity_index(hir: &crate::ir::Hir, entity: usize) -> usize {
    hir.declaration_info[..entity]
        .iter()
        .filter(|declaration| matches!(declaration.kind, crate::ir::DeclarationKind::Entity))
        .count()
}

fn check_instrumented_startup(
    text: &str,
    expected: &str,
    projection: &str,
    refreshes: Option<usize>,
    retired: Option<&str>,
) {
    let (source, hir) = lowered(text);
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    machine.startup(&module).unwrap();
    assert_eq!(machine.stdout, expected);
    for output in run_llvm(text, &["--ticks", "0"]) {
        assert_eq!(success(output), expected.as_bytes());
    }
    let id = declaration(&hir, &source, projection);
    let fields = hir.declarations[id].fields.clone();
    let check = refreshes.map_or("0".into(), |n| format!("count != {n}"));
    let fixture = format!(
        r#"
static unsigned count;
void recs_test_refresh(uint32_t f){{if(f>={} && f<{})++count;}}
void fixture_projection(uint32_t f,uint64_t entity,size_t reads){{if(entity || reads)abort();}}
int main(void){{return recs_delivery_main(3,(char*[]){{"fixture","--ticks","0"}})||{check};}}
"#,
        fields.start, fields.end
    );
    let mut build = probe(&source, &fixture);
    build.hooks.refresh = true;
    build.hooks.projection =
        retired.map(|name| (id, entity_index(&hir, declaration(&hir, &source, name))));
    for opt in OPTIMIZATIONS {
        assert_eq!(success(run_build(&build, opt, &[])), expected.as_bytes());
    }
}

#[test]
fn projection_refreshes_follow_only_invalidated_reads() {
    // Each field of a chained projection refreshes on its own dependency.
    check_instrumented_startup(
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
        "true:6/6\nfalse:6/6\nfalse:10/10\n",
        "Caption",
        Some(4),
        None,
    );
    // A fixed pair route refreshes only rows of its own target.
    check_instrumented_startup(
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
        "1 3\n1 3\n2 3\n2 4\n",
        "Label",
        Some(4),
        None,
    );
    // A new target replaces the read subscriptions; removal retires the cache.
    check_instrumented_startup(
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
        "9\n9\n2\n2\n3\n0\n0\n",
        "Label",
        Some(4),
        Some("row"),
    );
    // Despawning a relation target retires the cached projection row.
    check_instrumented_startup(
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
        "linked!\nabsent\n",
        "Caption",
        None,
        Some("owner"),
    );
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
    let mut harness = format!(
        r#"
static unsigned fixture_mixed, fixture_optional;
void recs_test_refresh(uint32_t f){{fixture_mixed+=f=={mixed};fixture_optional+=f=={optional};}}
void fixture_projection(uint32_t f,uint64_t entity,size_t n){{if((f=={mixed}||f=={optional})&&n!=1)abort();}}
"#
    );
    harness.push_str(
        include_str!("../runtime/derived_reads.c")
            .split("RECS_API")
            .next()
            .unwrap(),
    );
    harness.push_str(
        r#"
void recs_begin_reads(recs_read_log*);
void recs_record_read(recs_read_log*,const void*,size_t);
void recs_finish_reads(recs_read_log*);
void recs_drop_reads(recs_read_log*);
bool recs_reads_overlap(const recs_read_log*,const void*,size_t);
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
    let mut build = probe(&source, &harness);
    build.hooks.projection = Some((view, row));
    build.hooks.refresh = true;
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(run_build(&build, opt, &[])),
            machine.stdout.as_bytes()
        );
    }
}

#[test]
fn selected_derived_values_refresh_before_reads_and_notify_after_publication() {
    let text = r#"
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
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let current = declaration(&hir, &source, "Current");
    let fixture = r#"
static unsigned refreshes;
void recs_test_count(void) { ++refreshes; }
void recs_test_boundary(int kind, uint64_t simulation, uint64_t real, const recs_string *trace) {
    printf("%d %" PRIu64 " %" PRIu64 " ", kind, simulation, real);
    fwrite(trace->data, 1, trace->length, stdout);
    putchar('\n');
    if (kind == 2 && refreshes != 5) exit(97);
}
"#;
    let expected = reference_trace(&hir, trace, 4, 1, 8);
    for opt in OPTIMIZATIONS {
        let build = Build {
            text,
            hooks: TestHooks {
                trace: Some(trace),
                count: Some(current),
                ..TestHooks::default()
            },
            fixture,
            ..Build::default()
        };
        let output = run_build(&build, opt, &["--ticks", "4", "--tick-period", "1ns"]);
        let output = String::from_utf8(success(output)).unwrap();
        assert_eq!(output, expected);
        assert_eq!(
            output.lines().last().unwrap(),
            "2 4 4  during=HP 8 watch=HP 6 watch=HP 14 watch=HP 0"
        );
    }
}

#[test]
fn fixed_derived_readers_skip_equal_fields_and_keep_unpublished_changes() {
    let text = r#"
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
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let trace = declaration(&hir, &source, "trace");
    let caption = declaration(&hir, &source, "Caption");
    let fixture = r#"
static unsigned caption_builds;
void recs_test_count(void) { ++caption_builds; }
void recs_test_boundary(int kind, uint64_t simulation, uint64_t real, const recs_string *trace) {
    printf("%d %" PRIu64 " %" PRIu64 " ", kind, simulation, real);
    fwrite(trace->data, 1, trace->length, stdout);
    printf(" (%u)\n", caption_builds);
}
"#;
    for opt in OPTIMIZATIONS {
        let build = Build {
            text,
            hooks: TestHooks {
                trace: Some(trace),
                count: Some(caption),
                ..TestHooks::default()
            },
            fixture,
            ..Build::default()
        };
        let output = run_build(&build, opt, &["--ticks", "3", "--tick-period", "1ns"]);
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

    let show = declaration(&hir, &source, "Show");
    let mut build = probe(
        &source,
        r#"
static unsigned fixture_activations;
void recs_test_count(void){++fixture_activations;}
int main(void) {
    char *args[] = {"fixture", "--ticks", "3", "--tick-period", "1ns"};
    const int result = recs_delivery_main(5, args);
    return result ? result : fixture_activations != 2;
}
"#,
    );
    build.hooks.activation = Some(show);
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(run_build(&build, opt, &[])),
            machine.stdout.as_bytes()
        );
    }
}

#[test]
fn schedule_publications_and_deadline_debt_match_oracle() {
    let source = source(SCHEDULE);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::new(&hir).unwrap();
    let trace = declaration(&hir, &source, "trace");
    let times = [50, 100, 113, 145, 155, 165];
    let injected = r#"
uint64_t recs_now(void) {
    static const uint64_t samples[] = {50, 100, 113, 145, 155, 165};
    static size_t read;
    if (read == sizeof samples / sizeof *samples) exit(90);
    return samples[read++];
}
uint64_t recs_wait(uint64_t target, const sigset_t *signals) {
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
        for output in run_traced(SCHEDULE, trace, injected, Some(1), args) {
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
fn signal_latched_on_entry_finishes_an_injected_tick() {
    let text = r#"
mut trace = "";
system First { trace = "a"; }
system Last after First { trace = "{trace}b"; }
system Close in Shutdown { trace = "{trace}c"; }
"#;
    let source = source(text);
    let hir = crate::lower(&source).unwrap();
    let trace = declaration(&hir, &source, "trace");
    let fixture = boundary_fixture(
        r#"
uint64_t recs_now(void) {
    static uint64_t clock = 25;
    return clock++;
}
uint64_t recs_wait(uint64_t target, const sigset_t *signals) {
    (void)signals;
    return target;
}
void recs_test_tick_entry(void) { raise(SIGTERM); }
"#,
    );
    for opt in OPTIMIZATIONS {
        let build = Build {
            text,
            hooks: TestHooks {
                trace: Some(trace),
                tick_entry: true,
                ..TestHooks::default()
            },
            fixture: &fixture,
            ..Build::default()
        };
        let output = run_build(&build, opt, &["--tick-period", "4ns"]);
        assert_eq!(success(output), b"0 0 0 \n1 4 5 ab\n2 4 5 abc\n");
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
    assert!(
        super::super::codegen::inspect_source(&fixture, Optimization::O0)
            .contains("@recs_ready_summary = internal global [")
    );
    for output in run_llvm(&fixture, &["--ticks", "3", "--tick-period", "1ns"]) {
        assert_eq!(
            success(output),
            b" early:0 initial late:1 early:1 late:2 early:2 late:3\n"
        );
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
        let fixture = r#"
static const recs_string *fixture_trace;
static void fixture_exit(void) {
    fwrite(fixture_trace->data, 1, fixture_trace->length, stdout);
    putchar('\n');
}
void recs_test_boundary(int kind, uint64_t simulation, uint64_t real, const recs_string *trace) {
    if (kind == 0) {
        fixture_trace = trace;
        atexit(fixture_exit);
    }
    printf("%d %" PRIu64 " %" PRIu64 " ", kind, simulation, real);
    fwrite(trace->data, 1, trace->length, stdout);
    putchar('\n');
}
"#;
        for opt in OPTIMIZATIONS {
            let build = Build {
                text,
                hooks: TestHooks {
                    trace: Some(trace),
                    ..TestHooks::default()
                },
                fixture,
                ..Build::default()
            };
            let output = run_build(&build, opt, &["--ticks", "1", "--tick-period", period]);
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
    for output in run_llvm(source.text(), &["--ticks", "0"]) {
        assert_eq!(success(output), expected.as_bytes());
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
    for output in run_llvm(source.text(), &["--ticks", "1", "--tick-period", "1ns"]) {
        assert_eq!(success(output), expected.as_bytes());
    }
}
