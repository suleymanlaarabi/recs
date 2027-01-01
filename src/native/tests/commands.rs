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
resource Var(saved: entity = first, replacement: entity = first, trace: string = "", total: i32 = 0)
fn mark(n: i32) -> i32 { Var.trace = "{Var.trace}{n}"; return n; }
fn create(n: i32) -> entity {
    let e = spawn Seed { Active Text: {"value{mark(n)}"} Data: {mark(n + 1)} };
    if let d = e[Data] { Var.trace = "{Var.trace}early"; }
    return e;
}
system Queue in Startup {
    Var.saved = create(1);
    Var.saved.add(Data, {7});
    Var.saved.add(Text, {"new{Var.total + 3}"});
    Var.saved.remove(Absent);
    for e: entity, d: Data {
        Var.total += d.value;
        e.despawn();
        if e == first { continue; }
        break;
    }
    first.despawn();
    for d: Data { Var.total += d.value; }
}
system Observe in Startup after Queue {
    if let d = Var.saved[Data] { Var.trace = "{Var.trace}new{d.value}"; }
    if let d = first[Data] { Var.trace = "{Var.trace}stale"; }
    for t: Text, Active { Var.trace = "{Var.trace}:{t.value}"; }
    Var.replacement = spawn Seed {};
    if Var.replacement == first || Var.replacement == second { Var.trace = "{Var.trace}alias"; }
    Var.saved.despawn();
}
system Verify in Startup after Observe {
    for e: entity, d: Data, t: ?Text {
        if e == Var.replacement {
            Var.total += d.value;
            if let text = t { Var.trace = "{Var.trace}:{text.value}"; }
        }
    }
    if let d = Var.saved[Data] { Var.trace = "{Var.trace}stale"; }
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

    let fixture = format!(
        r#"extern recs_string g{trace};extern int32_t g{total};extern uint64_t g{replacement};
    void fixture_boundary(int kind) {{
        if(kind==2)printf("%.*s %d %" PRIu64 "\n",(int)g{trace}.length,g{trace}.data,g{total},g{replacement});
    }}
    int main(void){{return recs_delivery_main(3,(char *[]){{"program","--ticks","0"}});}}"#
    );
    for output in run_probe(&source, &fixture) {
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
tag Added()
prefab Seed { Data Text }
first : Seed {}
resource Var(high: entity = first, live: entity = first, lastGeneration: entity = first, trace: i32 = 0)
fn fault_target() -> entity { Var.trace = Var.trace * 10 + 1; return Var.high; }
fn payload() -> Text { Var.trace = Var.trace * 10 + 2; return Text {"owned{Var.trace}"}; }
system Release in Startup {
    Var.high.despawn();
    Var.high.despawn();
}
system Reuse in Startup after Release {
    Var.lastGeneration = spawn Seed {};
}
system Retire in Startup after Reuse {
    Var.lastGeneration.despawn();
    Var.lastGeneration.despawn();
}
system Fault in Startup after Retire {
    Var.live = spawn Seed { Text: {"first{Var.trace}"} };
    Var.live.add(Added);
    Var.trace = 3;
    fault_target().add(Text, payload());
    spawn Seed { Text: {"unapplied{Var.trace}"} };
}
system Read in Startup after Fault {
    if let t = Var.live[Text] { if t.value == "read" { Var.trace += 1; } }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&ecs);
    let global = |name| declaration(&hir, &source, name);
    let (high, live, trace) = (global("high"), global("live"), global("trace"));
    let last_generation = global("lastGeneration");
    let text = global("Text");
    let field = hir.declarations[text].fields.start;
    let original = oracle::world::Handle(1u64 << 32);
    let maximal = oracle::world::Handle(u64::from(crate::native::world::LAST_GENERATION) << 32);
    let injected =
        oracle::world::Handle(u64::from(crate::native::world::LAST_GENERATION - 1) << 32);
    let entries = machine.entities.remove(&original).unwrap();
    machine.entities.insert(injected, entries);
    machine.handles.states[0] =
        oracle::world::State::Live(crate::native::world::LAST_GENERATION - 1);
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
    assert!(
        machine.entities[&spawned]
            .contains_key(&crate::syntax::ast::DeclId::from_index(global("Added")))
    );
    let fixture = format!(
        r#"
    typedef struct {{uint64_t at;}} recs_slot;
    typedef struct {{uint32_t id,count;}} recs_table;
    typedef struct {{recs_string m{field};}} text;
    extern recs_slot *recs_slots;
    extern recs_slot *recs_live_slot(uint64_t);
    extern recs_table *recs_tables[];
    extern text *recs_find_{text}(uint64_t);
    extern uint64_t g{live},g{last_generation},g{high};
    extern int32_t g{trace};
    #define RECS_RETIRED (UINT16_MAX-2)
    #define SLOT_TABLE(slot) ((uint16_t)((slot).at >> 28))
    static void snapshot(void) {{
                const recs_slot *slot = recs_live_slot(g{live});
                const recs_string text = recs_find_{text}(g{live})->m{field};
                printf("%d %" PRIu64 " %" PRIu64 " %" PRIu32 " %d %.*s\n", g{trace}, g{live},
                    g{last_generation}, recs_tables[SLOT_TABLE(*slot)]->count,
                    SLOT_TABLE(recs_slots[0]) == RECS_RETIRED, (int)text.length, text.data);
            }}
            int main(void) {{
                atexit(snapshot);
                recs_slots[0].at = (UINT64_C({}) << 44) | (recs_slots[0].at & ((UINT64_C(1) << 44) - 1));
                g{high} = UINT64_C({});
                return recs_delivery_main(3, (char *[]){{"program", "--ticks", "0"}});
            }}"#,
        crate::native::world::LAST_GENERATION - 1,
        injected.0
    );
    for output in run_probe(&source, &fixture) {
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            output.stdout,
            format!("312 {} {} 1 1 first0\n", spawned.0, maximal.0).as_bytes()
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
tag Published()
prefab Seed { Data }
placeholder {}
enum ModeState { First, Last }
resource Mode(state: ModeState = First)
resource Var(previous: entity = placeholder, latest: entity = placeholder, answer: i32 = 0)
fn make() -> entity { let e = spawn Seed {}; e.add(Published); return e; }
fn skip() -> bool { Var.latest = make(); return false; }
on enter Mode.state.First as Initial { Var.previous = make(); }
on enter Mode.state.First as CheckInitial after Initial {
    for e: entity, d: Data, Published { if e == Var.previous { Var.answer += d.value; } }
}
on exit Mode.state.First { Var.previous.despawn(); }
on enter Mode.state.Last {
    if let d = Var.previous[Data] { Var.answer += 100; }
    else { Var.answer += 1; }
}
system Start in Startup { transition Mode.state -> Last; }
system Skip in Startup when skip() after Start { Var.answer += 100; }
system Read in Startup after Skip {
    for e: entity, d: Data, Published { if e == Var.latest { Var.answer += d.value; } }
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
    let fixture = format!(
        r#"extern int32_t g{answer};
int main(void) {{
    recs_delivery_main(3, (char *[]){{"program", "--ticks", "0"}});
    printf("%d\n", g{answer});
}}
"#
    );
    for output in run_probe(&source, &fixture) {
        assert_eq!(success(output), b"15\n");
    }
}

#[test]
fn migration_matches_live_rows_after_growth_and_compaction() {
    let source = source(
        r#"
struct Data(value: i32 = -1)
struct Label(value: string = "default")
struct Text(label: Label = Label {})
tag A()
tag B()
tag C()
tag D()
tag E()
tag Excluded()
prefab Seed { Data Text }
prefab Marked { Data Text A }
first : Seed {}
middle : Seed {}
last : Seed {}
known : Marked {}
resource Var(recycled: entity = first, total: i32 = 0)
query Named(e: entity, d: Data, t: ?Text, A, !Excluded)

fn queue(e: entity, value: &mut Data) {
    value.value += 1;
    e.add(A);
}

fn read(e: entity) -> i32 {
    if let d = e[Data] { return d.value; }
    return 0;
}

system Prepare in Startup {
    for e: entity, d: Data, !A {
        queue(e, &mut d);
        if e == middle { continue; }
        if e == last { break; }
    }
    first.add(A);
    first.add(Text, {Label {"first{read(first)}"}});
    middle.remove(Text);
    middle.remove(Text);
    middle.add(Text, {Label {"discard{read(middle)}"}});
    middle.add(Text, {Label {"middle{read(middle)}"}});
    last.remove(Data);
    last.remove(Data);
    last.add(Data, {99});
    known.remove(A);
    known.add(A);
    known.add(Excluded);
    for e, d, t in Named { Var.total += d.value; }

    mut i = 0;
    while i < 80 {
        let e = spawn { Data: {i} Text: {Label {"row{i}"}} };
        e.add(A);
        if i % 2 == 0 { e.add(B); }
        if i % 4 < 2 { e.add(C); }
        if i % 8 < 4 { e.add(D); }
        if i % 16 < 8 { e.add(E); }
        if i % 3 == 0 { e.remove(Text); }
        i += 1;
    }
}

system Migrate in Startup after Prepare {
    for e, d, t in Named {
        if let text = t { Var.total += 1; }
        Var.total += d.value;
        if d.value % 7 == 0 { e.despawn(); }
        else {
            e.remove(A);
            e.remove(A);
            e.add(A);
        }
    }
    known.despawn();
    known.despawn();
}

system Recycle in Startup after Migrate {
    Var.recycled = spawn Marked { Data: {101} Text: {Label {"reused{Var.total}"}} };
}

system Read in Startup after Recycle {
    for e, d, t in Named { Var.total += read(e) - d.value; }
    for e: entity, d: Data, A, B, !Excluded { Var.total += d.value; }
    for e: entity, d: Data, !Excluded { Var.total += d.value; }
    if let old = known[Data] { Var.total += 1000; }
    if let t = Var.recycled[Text] { if t.label.value != "" { Var.total += 1; } }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&ecs);
    machine.startup(&ecs).unwrap();

    let global = |name| declaration(&hir, &source, name);
    let (data, text, total, recycled) = (
        global("Data"),
        global("Text"),
        global("total"),
        global("recycled"),
    );
    let decl = crate::syntax::ast::DeclId::from_index;
    let oracle::Value::Scalar(Constant::Int(sum)) = machine.globals[total].as_ref().unwrap() else {
        panic!("expected total");
    };
    let oracle::Value::Entity(reuse) = machine.globals[recycled].as_ref().unwrap() else {
        panic!("expected reused slot");
    };
    assert_eq!(reuse.0, (2u64 << 32) | 3);
    let mut rows: Vec<_> = machine.entities.iter().collect();
    rows.sort_unstable_by_key(|(entity, _)| entity.0 as u32);
    let mut expected = format!("{sum} {}\n", reuse.0);
    for (entity, entries) in rows {
        let Some(oracle::Value::Record(_, values)) = &entries[&decl(data)] else {
            panic!("expected Data");
        };
        let oracle::Value::Scalar(Constant::Int(value)) = values[0] else {
            panic!("expected Data.value");
        };
        write!(expected, "{} {value} ", entity.0).unwrap();
        if let Some(Some(oracle::Value::Record(_, values))) = entries.get(&decl(text)) {
            let oracle::Value::Record(_, label) = &values[0] else {
                panic!("expected Label");
            };
            let oracle::Value::Scalar(Constant::String(value)) = &label[0] else {
                panic!("expected Label.value");
            };
            write!(expected, "{value}").unwrap();
        }
        expected.push('\n');
    }
    let observed = format!(
        "{}\nsystem Report in Shutdown {{ println(Var.total); }}",
        source.text()
    );
    for output in run_llvm(&observed, &["--ticks", "0"]) {
        assert_eq!(success(output), format!("{sum}\n").as_bytes());
    }
    let data_field = hir.declarations[data].fields.start;
    let label_field = hir.declarations[text].fields.start;
    let value_field = hir.declarations[global("Label")].fields.start;
    let fixture = format!(
        r#"
    typedef struct {{uint64_t at;}} recs_slot;
    typedef struct {{uint32_t id,count,capacity,width,stored,owned;uint64_t hash,*entities;}} recs_table;
    typedef struct {{struct {{recs_string m{value_field};}} m{label_field};}} recs_r{text};
    typedef struct {{int32_t m{data_field};}} recs_r{data};
    extern recs_r{text} *recs_find_{text}(uint64_t);
    extern recs_r{data} *recs_find_{data}(uint64_t);
    extern uint32_t recs_slot_count;
    extern recs_slot *recs_slots;
    extern recs_table **recs_tables;
    extern uint64_t g{recycled};
    extern int32_t g{total};
    #define RECS_RETIRED (UINT16_MAX-2)
    #define SLOT_TABLE(slot) ((uint16_t)((slot).at >> 28))
    void fixture_boundary(int kind) {{ if(kind==2) {{
        printf("%d %" PRIu64 "\n", g{total}, g{recycled}); \
        for (uint32_t i = 0; i < recs_slot_count; ++i) {{ \
            const recs_slot *slot = &recs_slots[i]; \
            if (SLOT_TABLE(*slot) >= RECS_RETIRED) continue; \
            const uint64_t entity = ((slot->at >> 44) << 32) | i; \
            if (recs_tables[SLOT_TABLE(*slot)]->entities[slot->at & 0xfffffff] != entity) abort(); \
            printf("%" PRIu64 " %d ", entity, recs_find_{data}(entity)->m{data_field}); \
            const recs_r{text} *part = recs_find_{text}(entity); \
            if (part) {{ \
                recs_string label = part->m{label_field}.m{value_field}; \
                fwrite(label.data, 1, label.length, stdout); \
            }} \
            putchar('\n'); \
        }} \
    }} \
    }}
    int main(void){{return recs_delivery_main(3,(char *[]){{"program","--ticks","0"}});}}
    "#
    );
    for output in run_probe(&source, &fixture) {
        assert_eq!(success(output), expected.as_bytes());
    }
}
