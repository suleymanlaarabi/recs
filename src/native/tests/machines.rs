use super::frictions::refused;
use super::search::agrees;
use super::*;

/// The oracle has no buffer: the levels check each other.
fn runs(text: &str, ticks: u64, expected: &str) {
    for output in run_llvm(
        text,
        &["--ticks", &ticks.to_string(), "--tick-period", "10ms"],
    ) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), expected);
    }
}

const TRIP: &str = r#"
struct Desk(taken: bool = false)
enum Trip {
    Home,
    Waiting(desk: entity, ticket: i32),
    Eating(desk: entity),
}
desk { Desk }
"#;

#[test]
fn a_machine_runs_its_hooks_and_timers() {
    let text = format!(
        "{TRIP}{}",
        r#"
a { Trip: Home }
b { Trip: Trip.Waiting {desk, 7} }
resource Var(n: i32 = 0)
fn log(id: entity, what: string) { println("{Var.n} {if id == a { "a" } else { "b" }} {what}"); }
on enter Trip.Eating(id, e) { log(id, "sits"); if let &mut d = e.desk[Desk] { d.taken = true; } }
on exit Trip.Eating(id, e) { log(id, "leaves"); if let &mut d = e.desk[Desk] { d.taken = false; } }
on enter Trip.Home(id) { log(id, "home"); }
system Leave for (id: entity, trip: Trip) where trip == Trip.Home && trip.age >= 30ms { transition id[Trip] -> Waiting {desk, 1}; }
system Rise for (id: entity, trip: Trip) where trip == Trip.Eating && trip.age >= 40ms { transition id[Trip] -> Home; }
system Serve for (id: entity, trip: Trip) {
    match trip {
        Waiting(w) => { if trip.age >= 20ms { transition id[Trip] -> Eating {w.desk}; } }
        _ => {}
    }
}
system Count after Serve {
    Var.n += 1;
    let eating = count for t: Trip where t == Trip.Eating;
    println("{Var.n} {eating} {desk[Desk].taken ?? false} {b[Trip.Waiting].ticket ?? -1} {a.has(Trip.Home)}");
    if Var.n == 8 { a.despawn(); }
    if Var.n == 12 { stop; }
}
"#
    );
    // A tick is 10 ms.
    runs(
        &text,
        20,
        "1 0 false 7 true\n1 a home\n2 0 false 7 true\n2 b sits\n3 1 true -1 true\n4 1 true -1 false\n5 1 true -1 false\n5 a sits\n6 2 true -1 false\n6 b leaves\n6 b home\n7 1 false -1 false\n8 1 false -1 false\n8 a leaves\n9 0 false -1 false\n10 0 false 1 false\n11 0 false 1 false\n11 b sits\n12 1 true -1 false\n",
    );
}

#[test]
fn a_payload_exists_in_its_variant() {
    let text = format!(
        "{TRIP}{}",
        r#"
a { Trip: Trip.Waiting {desk, 2} }
b { Trip: Trip.Waiting {desk, 5} }
c { Trip }
system Change {
    for id: entity, &mut w: Trip.Waiting where w.ticket > 1 { w.ticket *= 10; }
    if let id, &mut w = first for id: entity, w: Trip.Waiting by -w.ticket { w.ticket += 1; println("{id == b} {w.ticket}"); }
    if let &mut w = a[Trip.Waiting] && w.ticket == 20 { w.ticket = 21; }
    let w = a[Trip.Waiting] else { return; };
    println("{w.ticket} {any for w: Trip.Waiting where w.ticket == 51} {count for Trip.Waiting}");
    if let t = a[Trip] {
        println(match t { Waiting(w) => w.ticket + 1, _ => 0 });
        match t { Home => { println("home"); } Waiting(k) | Eating(k) => { println("x"); } }
    }
    if let t = c[Trip] { println("{t == Trip.Home} {t != Trip.Eating}"); }
}
"#
    );
    let text = text.replace(
        "Waiting(k) | Eating(k) => { println(\"x\"); }",
        "Waiting(k) => { println(k.ticket); } Eating => {}",
    );
    agrees(&text, 1, "true 51\n21 true 2\n22\n21\ntrue true\n");
}

#[test]
fn an_entity_enters_again_and_starts_later() {
    let text = format!(
        "{TRIP}{}",
        r#"
resource Var(late: entity = desk, n: i32 = 0)
on enter Trip.Home(id) { println("home {Var.n}"); }
on exit Trip.Home(id) { println("out {Var.n}"); }
system Run {
    Var.n += 1;
    if Var.n == 1 { Var.late = spawn { Trip: Home }; }
    if Var.n == 3 { transition Var.late[Trip] -> Home; }
    if Var.n == 7 { transition Var.late[Trip] -> Home; transition Var.late[Trip] -> Waiting {Var.late, 1}; }
    if Var.n == 8 { Var.late.add(Trip, Trip.Home); }
    if Var.n == 9 { Var.late.remove(Trip); }
    if Var.n == 11 { stop; }
}
"#
    );
    runs(
        &text,
        20,
        "home 1\nout 3\nhome 3\nout 7\nhome 7\nout 7\nhome 8\nout 9\n",
    );
}

#[test]
fn a_component_ends_by_itself() {
    let text = r#"
use std;
struct Slowed(factor: f32)
tag Stunned()
a {}
b { Expires<Stunned>: {20ms} Stunned }
resource Var(n: i32 = 0)
system Run {
    Var.n += 1;
    if Var.n == 1 {
        a.add(Slowed, {0.5}); a.add(Expires<Slowed>, {30ms});
        b.add(Slowed, {0.5}); b.add(Expires<Slowed>, {30ms});
        b.add(Paused);
    }
    if Var.n == 3 { a.add(Slowed, {0.25}); a.add(Expires<Slowed>, {30ms}); b.remove(Paused); }
    if Var.n == 5 { a.remove(Slowed); }
    print("{a[Slowed].factor ?? 0.0} {b.has(Slowed)} {b.has(Stunned)} {a[Expires<Slowed>].left ?? 0ns} {b[Expires<Slowed>].left ?? 0ns}, ");
    if Var.n == 8 { println(""); stop; }
}
on Expired<Slowed>(e) after Run { print("{e.target == b} "); }
"#;
    let states = [
        "0 false true 0ns 0ns",
        "0.5 true true 20000000ns 30000000ns",
        "0.5 true true 10000000ns 30000000ns",
        "0.25 true false 20000000ns 20000000ns",
        "0.25 true false 10000000ns 10000000ns",
        "0 false false 0ns 0ns",
        "true 0 false false 0ns 0ns",
        "0 false false 0ns 0ns",
    ];
    runs(text, 20, &format!("{}, \n", states.join(", ")));
}

#[test]
fn machines_refuse_what_they_cannot_keep() {
    let show = |body: &str| format!("{TRIP}a {{ Trip }}\nsystem S {{ {body} }}");
    refused(
        &show("transition a[Trip] -> Gone;"),
        "E308",
        "unknown variant",
    );
    refused(&show("transition a[Desk] -> Home;"), "E303", "enum Trip {");
    refused(
        &show("transition a[Trip] -> Waiting {desk};"),
        "E313",
        "missing",
    );
    refused(
        &show("transition a[Trip] -> Home {desk};"),
        "E313",
        "no field",
    );
    refused(
        &show("if let t = a[Trip] { println(t.ticket); }"),
        "E308",
        "has no field",
    );
    refused(&show("println(a[Trip.Waiting].ticket);"), "E306", "if let");
    refused(
        &show("if let t = a[Trip] { match t { Home => {} Waiting(w) => {} } }"),
        "E346",
        "Eating",
    );
    refused(
        "use persist;\nenum M { A }\nsave Slot { persist M; }",
        "E209",
        "after the load",
    );
    refused("enum M { A(list: Buffer<i32>) }", "E304", "buffer");
    refused(
        &format!("{TRIP}query Q(w: Trip.Waiting)\n"),
        "E207",
        "where trip == Trip.Home",
    );
}

/// An enum without fields is a value and a component, a resource goes back to
/// its first values, and a hook waits for a plain component.
#[test]
fn enums_resources_and_hooks_agree() {
    runs(
        r#"
enum Mood { Calm, Angry }
struct Info(mood: Mood = Mood.Angry)
resource Match(score: u32 = 2, list: Buffer<u32>, last: Mood = Mood.Calm)
resource Other(score: f32 = 1)
tag Hot()
a { Mood Info }
b { Mood: Angry Hot }
fn next(m: Mood) -> Mood { return match m { Calm => Mood.Angry, Angry => Mood.Calm }; }
on enter Mood.Angry(id) { println("angry {id == a}"); }
on enter Hot(id) { println("hot {id == b}"); }
on exit Hot(id) { println("cold {id == b}"); }
resource Var(n: i32 = 0)
system Run {
    Var.n += 1;
    if Var.n > 1 { return; }
    Match.score += 3; Match.list.push(4); Match.last = Mood.Angry; Other.score = 9;
    println("{Match.score} {Match.list.count} {Match.last == Mood.Angry}");
    Match.reset();
    println("{Match.score} {Match.list.count} {Match.last == Mood.Angry} {Other.score}");
    for m: Mood { print("{m == Mood.Calm} {next(m) == Mood.Angry} "); }
    if let i = a[Info] { a.add(Mood, i.mood); }
    println("{count for m: Mood where m == Mood.Angry}");
    b.remove(Hot);
}
"#,
        3,
        "hot true\n5 1 true\n2 0 false 9\ntrue true false false 1\nangry true\nangry false\ncold true\n",
    );
}

/// An exit handler reads the component as it was before the publication, for a
/// removal, a despawn and a replaced value, also once rows moved.
#[test]
fn exits_carry_the_old_component() {
    runs(
        r#"
struct Spot(x: i32, size: [i32; 2])
struct Other(v: i32)
resource Var(n: i32 = 0)
a { Spot: {1, [2, 3]} Other: {7} }
b { Spot: {4, [5, 6]} }
c { Spot: {7, [8, 9]} }
d { Spot: {10, [11, 12]} }
on exit Spot(id, old) as Old { println("{id == a} {old.x} {old.size[1]}"); }
on exit Spot(id) as Plain after Old { if id == c { println("plain"); } }
system Run {
    Var.n += 1;
    if Var.n == 1 {
        if let &mut s = a[Spot] { s.x = 20; }
        a.remove(Spot);
        b.add(Spot, {40, [0, 0]});
        b.despawn();
        d.remove(Spot);
        d.add(Spot, {50, [0, 51]});
        for i in 0..5 { spawn { Spot: {100 + i as i32, [0, i as i32]} }; }
    }
    if Var.n == 2 {
        for id: entity, s: Spot { if s.x > 7 && s.x < 103 { id.despawn(); } }
        c.despawn();
    }
}
"#,
        4,
        "true 20 3\nfalse 4 6\nfalse 50 51\nfalse 100 0\nfalse 101 1\nfalse 102 2\nfalse 7 9\nplain\n",
    );
}

#[test]
fn a_member_keeps_its_row_until_its_exit_handlers_ran() {
    runs(
        r#"
struct Mark(n: u32)
tag Extra()
query Marks(id: entity, m: Mark) { local seen: u32 = 0; }
resource Var(tick: u32 = 0)
a { Mark: {1} } b { Mark: {2} } c { Mark: {3} }
on enter Marks(id) as Came { Marks.seen[Marks.index(id)] = id[Mark].n ?? 0; }
on exit Marks(id, row) as Left after Came { println("left {Marks.seen[row]}"); }
system Act after Left {
    Var.tick += 1;
    if Var.tick == 1 { a.despawn(); b.add(Extra); }
    if Var.tick == 3 { spawn { Mark: {4} }; }
}
system Show after Act {
    mut sum: u32 = 0;
    for row in 0..Marks.rows { sum = sum*10 + Marks.seen[row]; }
    println("{Var.tick} {sum} {Marks.count} {Marks.nth(Marks.index(c)) == c}");
}
"#,
        4,
        "1 123 2 true\nleft 1\n2 23 2 true\n3 23 3 true\n4 423 3 true\n",
    );
}

#[test]
fn a_repeated_phase_runs_whole_and_parallel_pushes_keep_their_order() {
    runs(
        r#"
const TURNS: u32 = 3;
resource Var(log: u32 = 0, list: Buffer<u32> = [])
phase Work after Update
phase Turn TURNS times in Work after Open before Close
system Open in Work { Var.log = 9; }
system First in Turn { Var.log = Var.log*10 + 1; }
system Second in Turn after First { Var.log = Var.log*10 + 2; }
system Close in Work {
    Var.list.clear();
    parallel for i in 0..50000 { if i % 3 != 0 { Var.list.push(i); } }
    mut wrong: u32 = 0;
    for k, v in Var.list { if v != k/2*3 + k%2 + 1 { wrong += 1; } }
    println("{Var.log} {Var.list.count} {wrong}");
}
"#,
        1,
        "9121212 33333 0\n",
    );
}
