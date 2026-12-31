use super::*;

/// Runs a program natively at every level and in the reference interpreter.
pub(super) fn agrees(text: &str, ticks: u64, expected: &str) {
    let source = source(text);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let module = ecs::Module::from_hir(&hir);
    let mut machine = oracle::Machine::new(&module);
    machine.run(&module, ticks, 1, 8, |_, _| {}).unwrap();
    assert_eq!(machine.stdout, expected);
    for output in run_llvm(text, &["--ticks", &ticks.to_string()]) {
        assert_eq!(success(output), expected.as_bytes());
    }
}

const SHOPS: &str = r#"
relation In() exclusive
struct Till(lane: i32, busy: bool = false)
struct Size(value: f32)
tag Closed()
nobody {}
north {}
south {}
empty {}
a { Till: {1} Size: {3.0} (In, north) }
b { Till: {2} Size: {1.0} (In, south) }
c { Till: {3} Size: {2.0} (In, north) Closed }
d { Till: {4} (In, north) }
e { Till: {5} Size: {1.0} (In, north) }
query Tills(id: entity, q: Till, s: Size, (In, as home))
"#;

#[test]
fn where_keeps_the_rows_of_named_and_plain_loops() {
    let text = format!(
        "{SHOPS}{}",
        r#"
system Show in Startup {
    let home = north;
    mut total = 0;
    for id, q, s, place in Tills where place == home && s.value < 3.0 { total += q.lane; }
    for q: Till where q.lane == 4 { total += 100; }
    let sizes = [1, 2, 3];
    for size in sizes where size != 2 { total += size * 1000; }
    println("{total}");
}
"#
    );
    agrees(&text, 1, "4108\n");
}

#[test]
fn searches_run_on_the_right_of_logic_only_when_it_is_reached() {
    let text = format!(
        "{SHOPS}{}",
        r#"
resource Var(part: i32 = 0)
fn none() -> bool { println("left"); return false; }
fn crowded(min: u32) -> bool { return min == 0 || (count for q: Till where q.lane > 1) >= min; }
system Show in Startup {
    let far = Var.part != 0 && any for q: Till where q.lane == 6 / Var.part;
    println("{far} {crowded(0)} {crowded(4)} {crowded(5)}");
    if none() || !(any for Closed) || north == south { println("no"); } else { println("closed"); }
    Var.part = 2;
    let near = Var.part != 0 && any for q: Till where q.lane == 6 / Var.part;
    mut left = 3;
    while left > 0 && (north == south || any for q: Till where q.lane == left) { left -= 1; }
    println("{near} {left} {tan(0.5f32) > 0.546 && tan(0.5f32) < 0.547}");
}
"#
    );
    agrees(
        &text,
        1,
        "false true true false\nleft\nclosed\ntrue 0 true\n",
    );
}

#[test]
fn first_takes_the_smallest_key_then_the_lowest_handle() {
    let text = format!(
        "{SHOPS}{}",
        r#"
fn lane(id: entity) -> i32 { if let q = id[Till] { return q.lane; } return 0; }
system Show in Startup {
    if let id, q, home = first Tills by s.value { println("{lane(id)} {q.lane} {home == south}"); }
    if let q = first Tills by -s.value { println("{q.lane}"); }
    if let id = first Tills where q.lane > 90 { println("no"); } else { println("none"); }
    let id, &mut q = first for id: entity, q: Till, (In, = north) by -q.lane else { return; };
    q.busy = true;
    println("{lane(id)} {count Tills where home == north} {any Tills where q.busy}");
    let zero = 0.0f32;
    if let id = first Tills by s.value * (zero / zero) { println("no"); } else { println("nan"); }
}
"#
    );
    agrees(&text, 1, "2 2 true\n1\nnone\n5 3 true\nnan\n");
}

#[test]
fn a_dead_target_has_no_rows_and_new_pairs_are_found() {
    let text = r#"
relation In() exclusive
relation Knows(since: i32 = 0)
struct Till(lane: i32)
nobody {}
north {}
prefab Lane { Till: {0} }
resource Var(home: entity = nobody, tick: i32 = 0)
fn lanes() -> i32 {
    mut total = 0;
    for q: Till, (In, = Var.home) { total += q.lane; }
    return total;
}
system Play {
    Var.tick += 1;
    if Var.tick == 1 {
        Var.home = spawn {};
        for i in 1..5 { spawn Lane { Till: {i as i32} (In, Var.home) (Knows, north): {i as i32} }; }
        return;
    }
    println("{lanes()} {count for (In, = Var.home)}");
    if Var.tick == 2 {
        let friend = Var.home;
        mut since = 0;
        for id: entity, k: (Knows, = north), (In, = friend) { since += k.since; }
        println("{since}");
        if let id = first for id: entity, q: Till, (In, = Var.home) by -q.lane { id.despawn(); }
    }
    if Var.tick == 3 { Var.home.despawn(); }
}
"#;
    agrees(text, 4, "10 4\n10\n6 3\n0 0\n");
}

#[test]
fn absent_components_have_a_test_and_a_default() {
    let text = r#"
struct Look(name: string = "none", hem: f32 = 1.0)
struct Hole(turn: i32, look: Look)
tag Pin()
a { Hole: {3, {"a", 2.0}} Pin }
b { Pin }
c {}
fn calm(id: entity) -> bool { return id.has(Pin) && !id.has(Hole); }
system Show in Startup {
    for id: entity {
        if id.has(Pin) && id.has(Hole) { println("both"); }
        else if id.has(Pin) { println("pin"); }
        println("{id[Hole].turn ?? -1} {id[Hole].look.name ?? "?"} {(id[Hole] ?? Hole {7, {}}).turn + 1} {calm(id)}");
    }
    println("{(a[Hole].look.hem ?? 0) * 2.0}");
}
"#;
    agrees(
        text,
        1,
        "both\n3 a 4 false\npin\n-1 ? 8 true\n-1 ? 8 false\n4\n",
    );
}

fn refused(text: &str, code: &str, help: &str) {
    let text = format!("{SHOPS}{text}");
    let source = source(&text);
    let Err(errors) = crate::lower(&source) else {
        panic!("accepted: {text}");
    };
    let shown = format!("{errors:?}");
    assert!(shown.contains(code) && shown.contains(help), "{shown}");
}

#[test]
fn refused_searches_say_what_to_write() {
    let show = |body: &str| format!("system S in Startup {{ {body} }}");
    refused(&show("let id = first Tills;"), "E315", "else { return; }");
    refused(
        &show("let id = first Tills else { println(1); }"),
        "E310",
        "end it with return",
    );
    refused(
        &show("let ok = if north == south { any Tills } else { false }; println(ok);"),
        "E315",
        "name it before",
    );
    refused(
        &show("if let q = a[Till] || north == south { }"),
        "E201",
        "write one if",
    );
    refused(&show("if let t = first Tills { }"), "E302", "by the names");
    refused(&show("for q: ?Till, (In, = a[Till]) { }"), "E305", "");
    refused(
        &show("let p = north; for q: ?Till, (In, = p) { }"),
        "E314",
        "if let value",
    );
    refused(
        "resource Var(p: entity = north)\nquery Near(id: entity, (In, = Var.p))",
        "E209",
        "",
    );
    refused(&show("println(any Tills by 3);"), "E201", "remove by");
    refused(&show("println(north ?? 3);"), "E306", "?? default");
}
