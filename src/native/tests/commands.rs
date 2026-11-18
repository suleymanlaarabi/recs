use super::*;

#[test]
fn commands_publish_at_the_invocation_boundary() {
    let source = source(
        r#"
struct Data(value: i32 = 2)
struct Text(value: string = "seed")
tag Active()
tag Absent()
prefab Seed { Data Text }
first : Seed {}
second : Seed {}
mut saved: entity = first;
mut replacement: entity = first;
mut trace: string = "";
mut total: i32 = 0;
fn mark(n: i32) -> i32 { trace = "{trace}{n}"; return n; }
fn create(n: i32) -> entity {
    let e = spawn Seed { Active Text: {"value{mark(n)}"} Data: {mark(n + 1)} };
    if let d = e[Data] { trace = "{trace}early"; }
    return e;
}
system Queue in Startup {
    saved = create(1);
    saved.add(Data, {7});
    saved.add(Text, {"new{total + 3}"});
    saved.remove(Absent);
    for e: entity, d: Data {
        total += d.value;
        despawn e;
        if e == first { continue; }
        break;
    }
    despawn first;
    for d: Data { total += d.value; }
}
system Observe in Startup after Queue {
    if let d = saved[Data] { trace = "{trace}new{d.value}"; }
    if let d = first[Data] { trace = "{trace}stale"; }
    for t: Text, Active { trace = "{trace}:{t.value}"; }
    replacement = spawn Seed {};
    if replacement == first || replacement == second { trace = "{trace}alias"; }
    despawn saved;
}
system Verify in Startup after Observe {
    for e: entity, d: Data, t: ?Text {
        if e == replacement {
            total += d.value;
            if let text = t { trace = "{trace}:{text.value}"; }
        }
    }
    if let d = saved[Data] { trace = "{trace}stale"; }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&ecs);
    machine.startup(&ecs).unwrap();
    let global = |name| declaration(&hir, &source, name);
    let (trace, total, replacement) = (global("trace"), global("total"), global("replacement"));
    let oracle::Value::Scalar(Constant::String(expected)) =
        machine.globals[trace].as_ref().unwrap()
    else {
        panic!("expected trace");
    };
    assert_eq!(expected.as_ref(), "12new7:new3:seed");
    assert_eq!(
        machine.globals[total],
        Some(oracle::Value::Scalar(Constant::Int(10)))
    );
    let Some(oracle::Value::Entity(reused)) = machine.globals[replacement] else {
        panic!("expected replacement handle");
    };
    assert_eq!(reused.0, (2u64 << 32) | 1);
    assert_eq!(machine.entities.len(), 1);

    let mut invalid = lower::lower(&ecs).unwrap();
    let payload = invalid
        .steps
        .iter_mut()
        .find_map(|step| match &mut step.op {
            crate::native::low::Op::Command { payload, .. } if payload.start < payload.end => {
                Some(payload)
            }
            _ => None,
        })
        .unwrap();
    payload.end = usize::MAX;
    let error = verify::verify(&ecs, &invalid).err().unwrap();
    assert!(error.contains("payload references"), "{error}");

    let mut c = observable(
        emit_c(&source, &hir).unwrap(),
        r#"int main(void) {
            return recs_delivery_main(3, (char *[]){"program", "--ticks", "0"});
        }"#,
    );
    // Host teardown releases the string after this observation.
    c.insert_str(
        0,
        &format!(
            r#"
#define _POSIX_C_SOURCE 200809L
#include <inttypes.h>
#define RECS_TEST_BOUNDARY(kind, sim, real) do {{ \
    if ((kind) == 2) printf("%.*s %d %" PRIu64 "\n", (int)g{trace}.length, \
        g{trace}.data, g{total}, g{replacement}); \
}} while (0)
"#
        ),
    );
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&c, opt)).output().unwrap();
        assert_eq!(
            success(output),
            format!("{expected} 10 {}\n", reused.0).as_bytes()
        );
    }
}

#[test]
fn publication_fault_preserves_applied_commands_and_retires_max_generation() {
    let source = source(
        r#"
struct Data(value: i32 = 1)
struct Text(value: string = "default")
prefab Seed { Data Text }
first : Seed {}
mut high: entity = first;
mut live: entity = first;
mut lastGeneration: entity = first;
mut trace: i32 = 0;
fn fault_target() -> entity { trace = trace * 10 + 1; return high; }
fn payload() -> Text { trace = trace * 10 + 2; return Text {"owned{trace}"}; }
system Release in Startup {
    despawn high;
    despawn high;
}
system Reuse in Startup after Release {
    lastGeneration = spawn Seed {};
}
system Retire in Startup after Reuse {
    despawn lastGeneration;
    despawn lastGeneration;
}
system Fault in Startup after Retire {
    live = spawn Seed { Text: {"first{trace}"} };
    trace = 3;
    fault_target().add(Text, payload());
    spawn Seed { Text: {"unapplied{trace}"} };
}
system Read in Startup after Fault {
    for d: Data, t: Text { trace += d.value; }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&ecs);
    let global = |name| declaration(&hir, &source, name);
    let (high, live, trace) = (global("high"), global("live"), global("trace"));
    let last_generation = global("lastGeneration");
    let original = oracle::world::Handle(1u64 << 32);
    let maximal = oracle::world::Handle(u64::from(u32::MAX) << 32);
    let injected = oracle::world::Handle(u64::from(u32::MAX - 1) << 32);
    let entries = machine.entities.remove(&original).unwrap();
    machine.entities.insert(injected, entries);
    machine.handles.states[0] = oracle::world::State::Live(u32::MAX - 1);
    machine.globals[high] = Some(oracle::Value::Entity(injected));
    let fault = machine.startup(&ecs).unwrap_err();
    assert_eq!(fault.code, "N106");
    assert_eq!(
        machine.globals[last_generation],
        Some(oracle::Value::Entity(maximal))
    );
    assert_eq!(machine.handles.states[0], oracle::world::State::Retired);
    assert_eq!(
        machine.globals[trace],
        Some(oracle::Value::Scalar(Constant::Int(312)))
    );
    let spawned = oracle::world::Handle((1u64 << 32) | 1);
    assert_eq!(machine.globals[live], Some(oracle::Value::Entity(spawned)));
    assert_eq!(machine.entities.len(), 1);
    assert!(machine.entities.contains_key(&spawned));
    let c = observable(
        emit_c(&source, &hir).unwrap(),
        &format!(
            r#"static void snapshot(void) {{
                printf("%d %" PRIu64 " %" PRIu64 " %" PRIu32 " %d\n", g{trace}, g{live},
                    g{last_generation}, w0_count,
                    recs_slots[0].table == RECS_RETIRED);
            }}
            int main(void) {{
                atexit(snapshot);
                recs_slots[0].generation = UINT32_MAX - 1;
                g{high} = UINT64_C({});
                return recs_delivery_main(3, (char *[]){{"program", "--ticks", "0"}});
            }}"#,
            injected.0
        ),
    );
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        let output = Command::new(scratch.build(&c, opt)).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            output.stdout,
            format!("312 {} {} 1 1\n", spawned.0, maximal.0).as_bytes()
        );
        let diagnostic = String::from_utf8(output.stderr).unwrap();
        assert!(diagnostic.contains("error[N106]"), "{diagnostic}");
        let prefix = &source.text()[..fault.span.start as usize];
        let line = prefix.lines().count();
        let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
        let span = format!("fixture.ecs:{line}:{column}");
        assert!(diagnostic.contains(&span), "{diagnostic}");
    }
}

#[test]
fn structural_commands_cross_each_hook_and_a_false_guard_boundary() {
    let source = source(
        r#"
struct Data(value: i32 = 7)
prefab Seed { Data }
placeholder {}
state Mode { First, Last }
mut previous: entity = placeholder;
mut latest: entity = placeholder;
mut answer: i32 = 0;
fn make() -> entity { return spawn Seed {}; }
fn skip() -> bool { latest = make(); return false; }
on enter Mode.First as Initial { previous = make(); }
on enter Mode.First as CheckInitial after Initial {
    if let d = previous[Data] { answer += d.value; }
}
on exit Mode.First { despawn previous; }
on enter Mode.Last {
    if let d = previous[Data] { answer += 100; }
    else { answer += 1; }
}
system Start in Startup { transition Mode.Last; }
system Skip in Startup when skip() after Start { answer += 100; }
system Read in Startup after Skip {
    if let d = latest[Data] { answer += d.value; }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let global = |name| declaration(&hir, &source, name);
    let answer = global("answer");
    let start = ecs
        .schedule
        .publication(super::ecs::WorkId(crate::syntax::ast::DeclId::from_index(
            global("Start"),
        )))
        .unwrap();
    let point = &ecs.schedule.points[start.0];
    assert!(point.slot.is_some());
    assert!(
        ecs.schedule.routes[point.routes.clone()]
            .iter()
            .any(|route| {
                let super::ecs::Consumer::Work(id) = route.consumer else {
                    return false;
                };
                ecs.schedule.points[id.0].kind == crate::ir::Boundary::Hook
            })
    );

    let mut machine = oracle::Machine::new(&ecs);
    machine.startup(&ecs).unwrap();
    assert_eq!(
        machine.globals[answer],
        Some(oracle::Value::Scalar(Constant::Int(15)))
    );
    let c = observable(
        emit_c(&source, &hir).unwrap(),
        &format!(
            r#"
int main(void) {{
    recs_delivery_main(3, (char *[]){{"program", "--ticks", "0"}});
    printf("%d\n", g{answer});
}}
"#
        ),
    );
    let scratch = Scratch::new();
    for opt in OPTIMIZATIONS {
        assert_eq!(
            success(Command::new(scratch.build(&c, opt)).output().unwrap()),
            b"15\n"
        );
    }
}
