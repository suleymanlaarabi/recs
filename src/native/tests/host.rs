use super::*;
use crate::native::oracle::host::Boundary;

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
        .run(&module, ticks, period, budget, |boundary, machine| {
            snapshot(&mut expected, boundary, machine, trace);
        })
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
            "row reactions index complete relation matches",
            r#"
relation Weight(value: u32)
first {}
second {}
third {}
row { (Weight, first): {1u32} (Weight, second): {1u32} }
resource Var(tick: u32 = 0u32, count: u32 = 0u32)
system Edit {
    Var.tick += 1;
    if Var.tick == 2 { row.remove((Weight, first)); }
    if Var.tick == 3 { row.add((Weight, third), {1u32}); }
    if Var.tick == 4 {
        if let weight = row[(Weight, second)] { weight.value = 3u32; }
    }
    if Var.tick == 5 {
        if let weight = row[(Weight, second)] { weight.value = 3u32; }
    }
}
system Observe for (weight: changed (Weight, as target)) after Edit {
    Var.count += weight.value;
}
system Summary after Observe { println(Var.count); }
"#,
            5,
            1,
            "2\n2\n3\n6\n6\n",
        ),
        (
            "entity-only aggregates observe empty spawns and despawns",
            r#"
anchor {}
query Entities(e: entity)
fn count() -> u32 {
    mut total = 0u32;
    for e in Entities { total += 1u32; }
    return total;
}
resource Var(Count: u32 = bind count(), Doubled: u32 = bind Var.Count * 2, last: entity = anchor)
system Spawn in Startup before Observe {
    Var.last = spawn {};
}
system Observe in Startup {
    println("{Var.Count} {Var.Doubled}");
}
system Remove after Watch {
    Var.last.despawn();
}
on changed(Var.Doubled) as Watch {
    println("{Var.Count} {Var.Doubled}");
}
"#,
            3,
            1,
            "2 4\n2 4\n1 2\n",
        ),
        (
            "timed reactions keep changes while inactive until the next deadline",
            r#"
enum ModeState { Active, Paused }
resource Mode(state: ModeState = Active)
resource Var(tick: i32 = 0, input: i32 = 0, Display: i32 = bind Var.input * 2)
system Edit before DisplayAtDeadline {
    Var.tick += 1;
    if Var.tick == 2 { transition Mode.state -> Paused; }
    if Var.tick == 2 || Var.tick == 3 { Var.input += 1; }
    if Var.tick == 4 { transition Mode.state -> Active; }
}
on changed(Var.Display) as DisplayAtDeadline every 5ns when Mode.state == Active {
    println("{time.elapsed}:{Var.Display}");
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
resource Var(trace: string = "")
system Start in Startup { emit Step {1}; emit Step {2}; }
on Step(step) {
    Var.trace = "{Var.trace} {step.value}";
    if step.value < 3 { emit Step {step.value + 2}; }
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
enum GateState { Open, Closed }
resource Gate(state: GateState = Open)
query Updates(data: changed Data)
phase Draw after Update
event Request(value: u32)
event Report(value: u32)
resource Var(tick: u32 = 0u32, trace: string = "")

fn accept() -> bool {
    mut ready = false;
    for data in Updates { ready = true; }
    if ready && Gate.state == Open {
        transition Gate.state -> Closed;
        emit Report {2};
    }
    return ready;
}

system Produce {
    Var.tick += 1;
    if Var.tick == 3 {
        if let data = item[Data] { data.value += 1; }
    }
    emit Request {Var.tick};
    if Var.tick == 1 { emit Report {1}; }
}
on Request(message) as Apply in Draw when accept() {
    Var.trace = "{Var.trace} request={message.value}";
}
on Report(message) as OpenReport in Draw when Gate.state == Open after Apply {
    Var.trace = "{Var.trace} open={message.value}";
}
on Report(message) as ClosedReport in Draw when Gate.state == Closed after OpenReport {
    Var.trace = "{Var.trace} closed={message.value}";
}
"#,
            3,
            1,
            "2 3 3  request=1 open=1 closed=2 request=3\n",
        ),
        (
            r#"
event Step(index: u32)
resource Var(count: u32 = 0u32, ordered: bool = true, mirrored: u32 = 0u32, mirrorOrdered: bool = true, trace: string = "")

system Send {
    mut index = 0u32;
    while index < 65537u32 {
        emit Step {index};
        index += 1;
    }
}
on Step(step) as Receive after Send {
    Var.ordered = Var.ordered && step.index == Var.count;
    Var.count += 1;
    if step.index == 0 { stop; }
}
on Step(step) as Mirror after Receive {
    Var.mirrorOrdered = Var.mirrorOrdered && step.index == Var.mirrored;
    Var.mirrored += 1;
}
system Observe after Mirror { Var.trace = "{Var.trace} {Var.count}/{Var.ordered} {Var.mirrored}/{Var.mirrorOrdered}"; }
system End in Shutdown { Var.trace = "{Var.trace} shutdown"; }
"#,
            2,
            1,
            "0 0 0 \n1 1 1  65537/true 65537/true\n2 1 1  65537/true 65537/true shutdown\n",
        ),
        (
            r#"
enum GameState { Menu, Loading, Running, Committed, Paused }
resource Game(state: GameState = Menu)
enum LinkState { Down, Up }
resource Link(state: LinkState = Down)
resource Var(trace: string = "", tick: i32 = 0)
struct Health(value: i32)
struct Permit()
struct Confirmed()
player { Health: {10} }
gate {}
event Hit(target: entity, damage: i32, label: string)
phase Render after Update

on enter Game.state.Menu as Initial { transition Game.state -> Loading; transition Link.state -> Up; }
on exit Game.state.Menu as ExitGame { Var.trace = "{Var.trace} exit:{Game.state == Menu}/{Link.state == Down}"; }
on exit Link.state.Down as ExitLink after ExitGame { Var.trace = "{Var.trace} link:{Game.state == Menu}"; }
on enter Game.state.Loading as Load {
    Var.trace = "{Var.trace} load:{Link.state == Up}";
    transition Game.state -> Running;
    emit Hit {player, 2, "{Var.trace}"};
}
on enter Link.state.Up as LinkReady after Load {}
on enter Game.state.Running as Launch { Var.trace = "{Var.trace} launch"; }
on enter Game.state.Committed as Confirm {
    if let permit = gate[Permit] { gate.add(Confirmed); }
}

fn eligible() -> bool {
    if Game.state == Running { return true; }
    if let confirmed = gate[Confirmed] { return Game.state == Committed; }
    return false;
}

system Produce in Update after Mirror {
    if Var.tick == 0 {
        emit Hit {player, 3, "first"};
        emit Hit {player, 1, "second"};
        gate.add(Permit);
        transition Game.state -> Committed;
    }
    Var.tick += 1;
}
on Hit(hit) as Apply in Render when eligible() && Link.state == Up {
    if let life = hit.target[Health] {
        life.value -= hit.damage;
        Var.trace = "{Var.trace} HP={life.value}";
    }
    if hit.label == "first" {
        emit Hit {player, 1, "deferred"};
        transition Game.state -> Paused;
    }
}
on Hit(hit) as Mirror in Update when eligible() {
    Var.trace = "{Var.trace} saw={hit.damage}";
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
resource Var(trace: string = "", Frame: duration = bind frame_delta(), Text: string = bind "delta={Var.Frame}")
fn frame_delta() -> duration { return time.delta; }
system Begin in Startup { Var.trace = "{Var.trace} start:{time.delta}"; }
on changed(Var.Text) as Changed before Log { Var.trace = "{Var.trace} {Var.Text}"; }
system Log { Var.trace = "{Var.trace} frame:{frame_delta()}"; }
system End in Shutdown { Var.trace = "{Var.trace} end:{time.delta}"; }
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
resource Var(trace: string = "")
system Advance in Physics for (pos: Position, vel: Velocity) when vel.x > 0.0 {
    pos.x += vel.x * (time.step.seconds() as f32);
}
system Sample in Shutdown {
    if let pos = body[Position] { Var.trace = "{pos.x}"; }
}
"#,
            1,
            20_000_000,
            "2 20000000 20000000 2\n",
        ),
        (
            r#"
enum RunState { Active, Paused }
resource Run(state: RunState = Active)
enum StartupOnlyState { Entry }
resource StartupOnly(state: StartupOnlyState = Entry)
resource Var(tick: i32 = 0, score: i32 = 0, trace: string = "")
on enter StartupOnly.state.Entry { Var.trace = "initial"; }
fn running() -> bool { return Run.state == Active; }
fn active() -> bool {
    let running_now = running();
    return running_now && running_now;
}
system Edit {
    Var.tick += 1;
    if Var.tick == 2 { transition Run.state -> Paused; }
    if Var.tick == 3 { Var.score += 1; }
    if Var.tick == 4 { transition Run.state -> Active; }
}
on changed(Var.score) as Sample every 2ns when active() after Edit {
    Var.trace = "{Var.trace} {time.elapsed.seconds()}:{Var.score}";
}
"#,
            6,
            1,
            "0 0 0 initial\n1 1 1 initial\n1 2 2 initial\n1 3 3 initial\n1 4 4 initial\n1 5 5 initial\n1 6 6 initial 0.000000006:1\n2 6 6 initial 0.000000006:1\n",
        ),
        (
            r#"
enum ModeState { Running, Paused, ResumeInHook }
resource Mode(state: ModeState = Running)
resource Var(tick: u32 = 0u32, trace: string = "")

on enter Mode.state.ResumeInHook { transition Mode.state -> Running; }
system Pause {
    Var.tick += 1;
    if Var.tick == 2 { transition Mode.state -> Paused; }
    if Var.tick == 4 { transition Mode.state -> ResumeInHook; }
}
system Resume after Pause {
    if Var.tick == 2 { transition Mode.state -> Running; }
}
system Physics every 16ms when Mode.state == Running after Resume {
    Var.trace = "{Var.trace} S{time.elapsed}/{time.delta}";
}
system Observe every 16ms when Mode.state == Running after Physics {
    Var.trace = "{Var.trace} R{time.elapsed}/{time.delta}";
}
"#,
            4,
            16_000_000,
            "2 64000000 64000000  S16000000ns/16000000ns R16000000ns/16000000ns S48000000ns/16000000ns R48000000ns/16000000ns S64000000ns/16000000ns R64000000ns/16000000ns\n",
        ),
        (
            r#"
enum ModeState { Paused, Running }
resource Mode(state: ModeState = Paused)
resource Var(trace: string = "")
system Resume every 10ms when Mode.state == Paused {
    Var.trace = "{Var.trace} resume:{time.elapsed}/{time.delta}";
    transition Mode.state -> Running;
}
system Physics every 16ms when Mode.state == Running after Resume {
    Var.trace = "{Var.trace} physics:{time.elapsed}/{time.delta}";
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
resource Var(tick: i32 = 0, trace: string = "")
fn bump(weight: &mut i32) { weight += 1; }
system Edit {
    Var.tick += 1;
    if Var.tick == 2 {
        if let pair = a[(Link, left)] { bump(&mut pair.weight); }
        if let pair = a[(Link, right)] { pair.weight = 19; }
        a.remove((Link, right));
        a.add((Parent, right));
        // MIGRATE
    }
    if Var.tick == 3 {
        a.add((Link, left), {9});
        b.add((Link, right), {7});
        a.add((Parent, right));
    }
    if Var.tick == 4 { left.despawn(); }
}
system Watch after Edit {
    mut links = 0;
    mut selected = 0;
    mut parents = 0;
    for e, pair, target in Links { links += pair.weight; }
    for e, pair in Filtered { selected += pair.weight; }
    for e in Parents { parents += 1; }
    Var.trace = "{Var.trace} {links}/{selected}/{parents}";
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
resource Var(tick: i32 = 0, trace: string = "")
fn tally() -> i32 {
    mut total = 0;
    for row in Pending { total += row.x; }
    return total;
}
fn store(x: &mut i32, next: i32) { x = next; }
system Write {
    Var.tick += 1;
    if Var.tick == 2 { if let row = a[Data] { store(&mut row.x, 10); } }
    if Var.tick == 4 { for row: Data { row.x += 1; } }
}
system Observe after Write {
    let count = tally();
    if Var.tick == 2 { if let row = b[Data] { row.x = 20; } }
    Var.trace = "{Var.trace} {count}/{tally()}";
}
system Independent after Observe {
    if Var.tick == 1 || Var.tick >= 4 {
        Var.trace = "{Var.trace} [{tally()}]";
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
resource Var(tick: i32 = 0, trace: string = "")
system Edit {
    Var.tick += 1;
    if Var.tick == 2 {
        if let row = first[Data] { row.x = 99; }
        if let row = second[Data] { row.x = 9; }
        first.despawn();
    }
    if Var.tick == 3 { spawn Seed {}; }
}
system Watch after Edit {
    mut sum = 0;
    for row in Pending { sum += row.x; }
    Var.trace = "{Var.trace} {sum}";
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
resource Var(tick: i32 = 0, trace: string = "")
fn adjust(value: &mut i32) { value += 1; }
system Edit {
    Var.tick += 1;
    if Var.tick == 2 {
        if let row = first[Data] { row.x += 1; }
        if let row = second[Data] { adjust(&mut row.x); }
        if let row = third[Data] { adjust(&mut row.x); }
        if let row = wide[Wide] { adjust(&mut row.x); }
        first.add(Mark);
        second.despawn();
    }
    if Var.tick == 3 {
        first.remove(Mark);
        third.add(Mark);
    }
    if Var.tick == 4 {
        third.remove(Data);
        first.add(Data, {10});
    }
    if Var.tick == 5 {
        third.add(Data, {20});
        spawn Seed {};
    }
}
system Watch after Edit {
    mut sum = 0;
    for row in Pending { sum += row.x; }
    mut delayed = 0;
    if Var.tick != 2 { for row in Deferred { delayed += row.x; } }
    mut other = 0;
    for row in WideChanges { other += row.x; }
    mut marked = 0;
    if Var.tick != 2 {
        for row in Marked { marked += 1; }
    }
    Var.trace = "{Var.trace} {sum}/{marked}/{delayed}/{other}";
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
resource Var(raw: Pair = Pair {}, flag: i32 = 0, pulse: i32 = 0, trace: string = "", Number: f64 = bind (Var.raw.x as f64) * 0.0)

fn set(dst: &mut i32, value: i32) { dst = value; }
fn restore() { set(&mut Var.raw.x, -1); Var.Number; set(&mut Var.raw.x, 1); }
system Work {
    Var.flag += 1;
    if Var.flag == 1 { restore(); }
    if Var.flag == 2 { set(&mut Var.raw.y, -1); }
    if Var.flag == 3 { set(&mut Var.raw.x, -1); }
}
fn skip() -> bool {
    if Var.flag == 4 { let current = Var.pulse; set(&mut Var.pulse, current); }
    return false;
}
system Skip when skip() after Work before Sample {}
on changed(Var.Number, Var.pulse) as Sample after Work { Var.trace = "{Var.trace} notified"; }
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

/// A reaction whose own effects, or those of the work it triggers, can change
/// what it observes is a compile error at that effect.
#[test]
fn reactions_cannot_change_their_sources() {
    let count = |body: &str, effect: &str| {
        format!(
            r#"{body}
tag Extra()
prefab Plain {{}}
resource Var(Count: i32 = bind count())
on changed(Var.Count) as React {{
    println(Var.Count);
    {effect}
}}
system Finish in Shutdown {{ println("finished"); }}
"#
        )
    };
    let entities = r#"anchor {}
query Entities(row: entity)
fn count() -> i32 {
    mut total = 0;
    for row in Entities { total += 1; }
    return total;
}"#;
    let tagged = r#"tag Visible()
tag Hidden()
prefab Seed { Visible }
anchor : Seed {}
fn count() -> i32 {
    mut total = 0;
    for row: entity, Visible, !Hidden { total += 1; }
    return total;
}"#;
    let pairs = r#"relation Link(weight: i32 = 1) exclusive
target {}
left {}
prefab Seed { (Link, target) }
fn count() -> i32 {
    mut total = 0;
    for edge: (Link, as to) { total += 1; }
    return total;
}"#;
    let optional = r#"struct Data(value: i32)
anchor { Data: {1} }
fn count() -> i32 {
    mut total = 0;
    for row: entity, input: ?Data { if let data = input { total += data.value; } }
    return total;
}"#;
    let point = r#"struct Data(value: i32)
left { Data: {1} }
right { Data: {2} }
fn count() -> i32 {
    if let data = left[Data] { return data.value; }
    return 0;
}"#;
    // (program, effect, count printed when it is accepted)
    let cases = [
        (entities, "spawn Plain {};", None),
        (entities, "anchor.despawn();", None),
        (entities, "anchor.add(Extra);", Some("1")),
        (tagged, "spawn Seed {};", None),
        (tagged, "spawn Plain { Visible };", None),
        (tagged, "anchor.add(Hidden);", None),
        (tagged, "anchor.remove(Visible);", None),
        (tagged, "spawn Plain {};", Some("1")),
        (tagged, "anchor.add(Extra);", Some("1")),
        (pairs, "left.add((Link, target));", None),
        (pairs, "left.remove((Link, target));", None),
        (pairs, "spawn Seed {};", None),
        (pairs, "target.despawn();", None),
        (pairs, "spawn Plain {};", Some("0")),
        (optional, "anchor.add(Data, {2});", None),
        (optional, "anchor.remove(Data);", None),
        (point, "if let data = left[Data] { data.value = 3; }", None),
        (point, "left.remove(Data);", None),
        (point, "left.despawn();", None),
        (
            point,
            "if let data = right[Data] { data.value = 3; }",
            Some("1"),
        ),
        (point, "right.remove(Data);", Some("1")),
        (point, "spawn Plain { Data: {4} };", Some("1")),
    ];
    each_case(&cases, |&(body, effect, accepted)| {
        let text = count(body, effect);
        match accepted {
            Some(count) => {
                check(&text, 1, 1, &format!("{count}\nfinished\n"));
            }
            None => rejects_feedback(&text, effect),
        }
    });
}

fn rejects_feedback(text: &str, effect: &str) {
    let Err(errors) = crate::lower(&source(text)) else {
        panic!("accepted: {text}")
    };
    assert_eq!(errors.len(), 1, "{text}\n{errors:?}");
    let start = errors[0].primary.start as usize;
    let at = text.find(effect).unwrap();
    assert_eq!(errors[0].code, "E327", "{text}");
    assert!(
        (at..at + effect.len()).contains(&start),
        "{text}\n{errors:?}"
    );
}

#[test]
fn selected_derived_values_refresh_before_reads_and_notify_after_publication() {
    let text = r#"
struct Health(value: i32)
first { Health: {3} }
second { Health: {7} }
resource Var(selected: entity = first, tick: i32 = 0, trace: string = "", Current: i32 = bind read_health(), Double: i32 = bind Var.Current * 2, Text: string = bind "HP {Var.Double}")
fn read_health() -> i32 {
    if let health = Var.selected[Health] { return health.value; }
    return 0;
}
system Edit {
    Var.tick += 1;
    if Var.tick == 1 {
        if let health = first[Health] {
            health.value = 4;
            Var.trace = "{Var.trace} during={Var.Text}";
            health.value = 3;
        }
    }
    if Var.tick == 2 { Var.selected = second; }
    if Var.tick == 3 { second.remove(Health); }
    if Var.tick == 4 {
        if let health = first[Health] { health.value = 9; }
    }
}
on changed(Var.Text) as Watch after Edit { Var.trace = "{Var.trace} watch={Var.Text}"; }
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
fn publication_and_deadline_faults_preserve_prior_effects_and_skip_shutdown() {
    for (text, code, at, period, remaining) in [
        (
            r#"
enum ModeState { A, B, C }
resource Mode(state: ModeState = A)
resource Var(conflict: bool = true, trace: string = "initial")
on exit Mode.state.A { Var.trace = "unexpected exit"; }
system Work {
    transition Mode.state -> B;
    if Var.conflict { transition Mode.state -> C; }
    Var.trace = "body completed";
}
system End in Shutdown { Var.trace = "unexpected shutdown"; }
"#,
            "R012",
            "transition Mode.state -> C",
            "1ns",
            "body completed",
        ),
        (
            r#"
resource Var(trace: string = "initial")
system Work every 18446744073709551615ns { Var.trace = "deadline"; }
system End in Shutdown { Var.trace = "unexpected shutdown"; }
"#,
            "R011",
            "18446744073709551615ns",
            "18446744073709551615ns",
            "deadline",
        ),
    ] {
        let source = source(text);
        let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
        let module = ecs::Module::new(&hir).unwrap();
        let mut machine = oracle::Machine::new(&module);
        let period_ns = period.strip_suffix("ns").unwrap().parse().unwrap();
        let mut seen = vec![];
        let fault = machine
            .run(&module, 1, period_ns, 8, |boundary, _| {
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
resource Var(selected: entity = later, trace: string = "")
second : Seed {}
later { Data: {"later", first} }
enum ModeState { Initial }
resource Mode(state: ModeState = Initial)
fn observe() {
    if let a = first[Data] { if let b = second[Data] {
        if let target = a.target[Data] {
            if let link = second[(Link, Var.selected)] {
                Var.trace = "{a.text}/{b.text}/{target.text}/{link.weight}";
                println(Var.trace);
            }
        }
    } }
}
on enter Mode.state.Initial {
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
