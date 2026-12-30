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
machine Trip {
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
mut n = 0;
fn log(id: entity, what: string) { println("{n} {if id == a { "a" } else { "b" }} {what}"); }
on enter Trip.Eating(id, e) { log(id, "sits"); if let &mut d = e.desk[Desk] { d.taken = true; } }
on exit Trip.Eating(id, e) { log(id, "leaves"); if let &mut d = e.desk[Desk] { d.taken = false; } }
on enter Trip.Home(id) { log(id, "home"); }
after 30ms in Trip.Home(id) { transition id -> Trip.Waiting {desk, 1}; }
after 40ms in Trip.Eating(id, e) { if e.desk == desk { transition id -> Trip.Home; } }
system Serve for (id: entity, trip: Trip) {
    match trip {
        Waiting(w) => { if trip.age >= 20ms { transition id -> Trip.Eating {w.desk}; } }
        _ => {}
    }
}
system Count after Serve {
    n += 1;
    let eating = count for t: Trip where t == Trip.Eating;
    println("{n} {eating} {desk[Desk].taken ?? false} {b[Trip.Waiting].ticket ?? -1} {a.has(Trip.Home)}");
    if n == 8 { despawn a; }
    if n == 12 { stop; }
}
"#
    );
    // A tick is 10 ms.
    runs(
        &text,
        20,
        "1 0 false 7 true\n1 a home\n2 0 false 7 true\n2 b sits\n3 1 true -1 true\n4 1 true -1 true\n5 1 true -1 false\n5 a sits\n6 2 true -1 false\n7 2 true -1 false\n7 b leaves\n7 b home\n8 1 false -1 false\n8 a leaves\n9 0 false -1 false\n10 0 false -1 false\n11 0 false 1 false\n11 b sits\n12 1 true -1 false\n",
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
mut late = desk;
mut n = 0;
on enter Trip.Home(id) { println("home {n}"); }
on exit Trip.Home(id) { println("out {n}"); }
after 25ms in Trip.Home(id) { println("due {n}"); }
system Run {
    n += 1;
    if n == 1 { late = spawn { Trip: Home }; }
    if n == 3 { transition late -> Trip.Home; }
    if n == 7 { transition late -> Trip.Home; transition late -> Trip.Waiting {late, 1}; }
    if n == 8 { late.add(Trip, Trip.Home); }
    if n == 9 { late.remove(Trip); }
    if n == 11 { stop; }
}
"#
    );
    runs(
        &text,
        20,
        "home 1\nout 3\nhome 3\ndue 6\nout 7\nhome 7\nout 7\nhome 8\nout 9\n",
    );
}

#[test]
fn a_component_ends_by_itself() {
    let text = r#"
state Game { Play, Pause }
struct Slowed(factor: f32)
tag Stunned()
a {}
b {}
mut n = 0;
system Run {
    n += 1;
    if n == 1 {
        a.add(Slowed, {0.5}) for 30ms;
        b.add(Slowed, {0.5}) for 30ms when Game.Play;
        b.add(Stunned) for 1s;
        transition Game.Pause;
    }
    if n == 3 { a.add(Slowed, {0.25}) for 30ms; b.remove(Stunned); transition Game.Play; }
    print("{a[Slowed].factor ?? 0.0} {b.has(Slowed)} {b.has(Stunned)} {a.left(Slowed)} {b.left(Slowed)}, ");
    if n == 5 { b.add(Slowed, {1.0}); }
    if n == 9 { println(""); stop; }
}
"#;
    let states = [
        "0 false false 0ns 0ns",
        "0.5 true true 20000000ns 30000000ns",
        "0.5 true true 10000000ns 30000000ns",
        "0.25 true false 20000000ns 20000000ns",
        "0.25 true false 10000000ns 10000000ns",
        "0.25 true false 0ns 0ns",
        "0 true false 0ns 0ns",
        "0 true false 0ns 0ns",
        "0 true false 0ns 0ns",
    ];
    runs(text, 20, &format!("{}, \n", states.join(", ")));
    // Each entity has its own time, given in any order.
    let text = r#"
struct Gun(mark: u32)
tag Reload()
mut n = 0;
system Run {
    n += 1;
    if n == 1 {
        let waits: [duration; 6] = [30ms, 10ms, 50ms, 20ms, 60ms, 40ms];
        for i in 0..6 {
            let wait = waits[i];
            let id = spawn { Gun: {1u32 << i} };
            id.add(Reload) for wait;
        }
    }
}
system Look after Run {
    mut left: u32 = 0;
    for g: Gun, Reload { left += g.mark; }
    print("{left} ");
    if n == 8 { println(""); stop; }
}
"#;
    runs(text, 20, "63 63 61 53 52 20 16 0 \n");
}

#[test]
fn machines_refuse_what_they_cannot_keep() {
    let show = |body: &str| format!("{TRIP}a {{ Trip }}\nsystem S {{ {body} }}");
    refused(
        &show("transition a -> Trip.Gone;"),
        "E308",
        "unknown variant",
    );
    refused(
        &show("transition a -> Desk.Home;"),
        "E303",
        "machine Trip {",
    );
    refused(
        &show("transition a -> Trip.Waiting {desk};"),
        "E313",
        "missing",
    );
    refused(
        &show("transition a -> Trip.Home {desk};"),
        "E313",
        "no field",
    );
    refused(
        &show("if let t = a[Trip] { println(t.ticket); }"),
        "E308",
        "unknown field",
    );
    refused(&show("println(a[Trip.Waiting].ticket);"), "E306", "if let");
    refused(
        &show("if let t = a[Trip] { match t { Home => {} Waiting(w) => {} } }"),
        "E346",
        "Eating",
    );
    refused(&show("println(a.left(Desk));"), "E303", "for 2s");
    refused(
        "use persist;\nmachine M { A }\nsave Slot { persist M; }",
        "E209",
        "after the load",
    );
    refused("machine M { A(list: Buffer<i32>) }", "E304", "buffer");
    refused(
        &format!("{TRIP}query Q(w: Trip.Waiting)\n"),
        "E207",
        "where trip == Trip.Home",
    );
}
