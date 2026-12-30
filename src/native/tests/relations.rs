use super::*;

const RUN: &str = r#"recs_delivery_main(3, (char *[]){"program", "--ticks", "0"})"#;

#[test]
fn immutable_exclusive_targets_follow_source_order_without_a_pair_index() {
    let input = source(
        r#"
relation Parent() exclusive
root {}
first { (Parent, root) }
second { (Parent, first) }
system Visit {
    for id: entity, (Parent, as parent) {
        println(id == first);
        println(parent == root);
    }
}
"#,
    );
    let code = unoptimized(&input);
    assert!(code.contains("_targets"));
    assert!(!code.contains("recs_pair_first"));
    let output =
        super::super::codegen::run_source(input.text(), Optimization::O3, &["--ticks", "1"], None);
    assert_eq!(success(output), b"true\ntrue\nfalse\nfalse\n");
}

#[test]
fn pair_indexes_match_the_oracle_after_growth_and_generation_reuse() {
    let mut program = String::from(
        r#"
struct Label(text: string = "seed")
struct Number(value: i32 = 1)
tag Marked()
relation Link(weight: i32 = 2, label: Label = Label {})
relation Parent() exclusive acyclic
relation Unused()
state Mode { Initial }
prefab Seed { (Link, later): {3, Label {}} }
first : Seed {}
later { Number }
isolated {}
mut saved: entity = first;
mut recycled: entity = first;
mut observed = 0;
on enter Mode.Initial {
    if let link = first[(Link, later)] { observed = link.weight; }
}
system Batch in Startup {
    let root = spawn Seed { (Link, first): {5, Label {}} };
    saved = root;
    if let early = root[(Link, later)] { observed += early.weight * 10000; }
    first.add((Parent, later));
    first.add((Parent, root));
    root.add(Number, {9});
    root.add(Marked);
"#,
    );
    for index in 0..40 {
        writeln!(
            program,
            r#"
    let e{index} = spawn {{ (Link, later): {{3, Label {{}}}} }};
    e{index}.add((Link, root), {{{index}, Label {{"edge{index}-{{observed}}"}}}});
    root.add((Link, e{index}));
    e{index}.add((Parent, root));
    e{index}.remove((Link, later));
    e{index}.remove((Link, later));
    {}
"#,
            if index % 4 == 0 {
                format!("despawn e{index};")
            } else {
                format!("e{index}.add((Link, root), {{{index} + 80, Label {{}}}});")
            }
        )
        .unwrap();
    }
    program.push_str(
        r#"
}
query Fixed(d: (Link, = later))
query Fanout(e: entity, d: (Link, as target))
system Read in Startup after Batch {
    for d in Fixed { observed += d.weight; }
    for e, d, target in Fanout {
        if let same = e[(Link, target)] { observed += same.weight; }
        if let number = e[Number] { observed += number.value; }
        if let number = target[Number] { observed += number.value; }
    }
    for n: Number, Marked, d: (Link, as near), ?(Parent, as parent), ! (Link, = isolated) {
        if let to = parent { if to == isolated { observed += 10000; } }
        if near == first { observed += n.value + d.weight; }
    }
    despawn saved;
}
system Recycle in Startup after Read {
    recycled = spawn Seed {};
    first.remove((Link, saved));
    first.remove((Parent, saved));
    first.add((Link, recycled), {31, Label {"new{observed}"}});
}
system Verify in Startup after Recycle {
    for a: (Link, as x), b: ?(Link, as y) {
        if let alternate = b { observed += a.weight + alternate.weight; }
        if let other = y { if x == other { observed += 1; } }
    }
    if let dangling = first[(Link, saved)] { observed += dangling.weight * 10000; }
}
"#,
    );
    let source = source(&program);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&ecs);
    machine.startup(&ecs).unwrap();
    let decl = |name| declaration(&hir, &source, name);
    let (link, parent, label, total) = (
        decl("Link"),
        decl("Parent"),
        decl("Label"),
        decl("observed"),
    );
    let unused = decl("Unused");
    let oracle::Value::Scalar(Constant::Int(observed)) = machine.globals[total].as_ref().unwrap()
    else {
        panic!("expected total")
    };
    let mut expected = format!("total {observed}\n");
    let mut pairs = Vec::new();
    for (&(source, relation, target), value) in &machine.pairs {
        if relation.index() == link {
            let Some(oracle::Value::Record(_, values)) = value else {
                panic!("expected link data")
            };
            let oracle::Value::Scalar(Constant::Int(weight)) = values[0] else {
                panic!("expected weight")
            };
            let oracle::Value::Record(_, label) = &values[1] else {
                panic!("expected label")
            };
            let oracle::Value::Scalar(Constant::String(label)) = &label[0] else {
                panic!("expected label text")
            };
            pairs.push(format!(
                "{} {} {} {weight} {label}",
                relation.index(),
                source.0,
                target.0
            ));
        } else {
            pairs.push(format!("{} {} {}", relation.index(), source.0, target.0));
        }
    }
    pairs.sort_unstable();
    writeln!(expected, "{}", pairs.join("\n")).unwrap();
    let fields = &hir.declarations[link].fields;
    let weight = fields.start;
    let nested = weight + 1;
    let label = hir.declarations[label].fields.start;
    let ir = unoptimized(&source);
    assert!(!ir.contains(&format!("@r{unused} =")));
    assert!(!ir.contains("recs_reachability"));
    assert!(ir.contains("call i32 @recs_pair_first("));
    let code = format!(
        r#"
    typedef struct {{uint64_t endpoint[2];uint32_t links[6];uint64_t incidence[4];}} recs_pair;
    typedef struct {{recs_pair *rows;uint32_t *buckets[3];uint32_t count,capacity;}} relation;
    typedef struct {{int32_t m{weight};struct {{recs_string m{label};}} m{nested};}} link_data;
    extern relation r{link},r{parent};
    extern link_data *r{link}_values;
    extern int32_t g{total};
    extern uint32_t recs_pair_find(relation *,uint64_t,uint64_t,bool);
    void fixture_boundary(int kind) {{
    if ((kind) == 2) {{ \
        printf("total %d\n", g{total}); \
        for (uint32_t i = 0; i < r{link}.count; ++i) {{ \
            recs_pair row = r{link}.rows[i]; \
            recs_string label = r{link}_values[i].m{nested}.m{label}; \
            if (recs_pair_find(&r{link}, row.endpoint[0], row.endpoint[1], false) != i + 1) abort(); \
            printf("{link} %" PRIu64 " %" PRIu64 " %d %.*s\n", row.endpoint[0], row.endpoint[1], \
                r{link}_values[i].m{weight}, (int)label.length, label.data); \
        }} \
        for (uint32_t i = 0; i < r{parent}.count; ++i) {{ \
            recs_pair row = r{parent}.rows[i]; \
            printf("{parent} %" PRIu64 " %" PRIu64 "\n", row.endpoint[0], row.endpoint[1]); \
        }} \
    }} \
    }}
    int main(void){{return {RUN};}}
    "#
    );
    for output in run_probe(&source, &code) {
        let bytes = success(output);
        let output = String::from_utf8(bytes).unwrap();
        let (first, rest) = output.split_once('\n').unwrap();
        let mut actual: Vec<_> = rest.lines().collect();
        actual.sort_unstable();
        assert_eq!(format!("{first}\n{}\n", actual.join("\n")), expected);
    }
}

#[test]
fn pair_command_faults_preserve_prior_edges() {
    for (modifier, command, code) in [
        ("exclusive acyclic", "a.add((Edge, c));", "N108"),
        ("acyclic", "a.add((Edge, c));", "N108"),
        ("exclusive acyclic", "despawn c; a.add((Edge, c));", "N106"),
    ] {
        let program = format!(
            r#"
relation Edge() {modifier}
prefab Seed {{}}
a {{}}
b {{}}
c {{}}
system Run in Startup {{
    let created = spawn Seed {{}};
    a.add((Edge, b));
    c.add((Edge, created));
    created.add((Edge, a));
    {command}
}}
"#,
        );
        let source = source(&program);
        let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
        let ecs = ecs::Module::new(&hir).unwrap();
        let mut machine = oracle::Machine::new(&ecs);
        let fault = machine.startup(&ecs).unwrap_err();
        assert_eq!(fault.code, code);
        assert_eq!(
            &source.text()[fault.span.start as usize..fault.span.end as usize],
            "a.add((Edge, c))"
        );
        let edge = declaration(&hir, &source, "Edge");
        let a = oracle::world::Handle(1 << 32);
        let b = oracle::world::Handle((1 << 32) + 1);
        assert!(
            machine
                .pairs
                .contains_key(&(a, crate::syntax::ast::DeclId::from_index(edge), b))
        );
        let exclusive = modifier.starts_with("exclusive");
        let generated = format!(
            "extern char r{edge};extern uint32_t recs_pair_find(void*,uint64_t,uint64_t,bool);static void check(void) {{\n\
                    if (!recs_pair_find(&r{edge}, UINT64_C({}), UINT64_C({}), {exclusive})) abort();\n\
                }}\n\
                int main(void) {{ if (atexit(check)) return 3; return {RUN}; }}",
            a.0, b.0
        );
        for output in run_probe(&source, &generated) {
            let diagnostic = assert_fault(&source, &fault, output);
            assert!(diagnostic.contains("relation declared here at fixture.ecs:2:1"));
        }
    }
}

#[test]
fn pair_loans_check_the_successful_binding_with_call_context() {
    let source = source(
        r#"
struct Data(x: i32 = 1, y: i32 = 2)
relation Link(weight: i32 = 0, spare: i32 = 1)
a { (Link, victim) (Link, missing) }
b { (Link, victim) }
victim { Data }
missing {}
mut mode = 0;
mut total = 0;
fn both(x: &mut i32, y: &mut i32) { x = 3; y = 5; }
fn inspect(source: entity, endpoint: entity) {
    if let nested = source[(Link, endpoint)] { nested.spare = 19; }
}
fn relay(source: entity, endpoint: entity) { inspect(source, endpoint); }
fn via_argument(x: &mut i32, source: entity, endpoint: entity) {
    relay(source, endpoint);
    x = 2;
}
query Links(e: entity, p: (Link, as target))
system Run in Startup {
    for e, p, target in Links {
        both(&mut p.weight, &mut p.spare);
        if mode == 1 && e == a && target == victim {
            via_argument(&mut p.weight, e, target);
        }
        if let first = victim[Data] {
            if mode == 2 { if let second = target[Data] { second.x = 9; } }
            total += first.y;
        }
        if let first = target[Data] { total += first.x; }
        relay(e, missing);
    }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let (mode, total) = (
        declaration(&hir, &source, "mode"),
        declaration(&hir, &source, "total"),
    );
    let generated = format!(
        "extern int32_t g{mode},g{total};int main(int argc, char **argv) {{ (void)argc; g{mode} = atoi(argv[1]);\n\
                int status = {RUN}; printf(\"%d\\n\", g{total}); return status; }}"
    );
    for opt in OPTIMIZATIONS {
        let built = build_program(&probe(&source, &generated), opt);
        let binary = &built.path;
        for case in 0..=2 {
            let mut machine = oracle::Machine::new(&ecs);
            machine.globals[mode] = Some(oracle::Value::Scalar(Constant::Int(case)));
            let output = Command::new(&binary)
                .arg(case.to_string())
                .output()
                .unwrap();
            match machine.startup(&ecs) {
                Ok(()) => {
                    assert_eq!(case, 0);
                    assert_eq!(success(output), b"8\n");
                }
                Err(fault) => {
                    assert_eq!(fault.code, "N105");
                    let location = if case == 1 {
                        "if let nested"
                    } else {
                        "if let second"
                    };
                    assert!(source.text()[fault.span.start as usize..].starts_with(location));
                    let diagnostic = assert_fault(&source, &fault, output);
                    assert!(diagnostic.contains("loan starts here"));
                    if case == 1 {
                        assert!(diagnostic.matches("effect reaches this call").count() >= 2);
                    }
                }
            }
        }
    }
}

#[test]
fn a_component_scan_has_local_pair_lookup_temporaries() {
    let source = source(
        r#"
struct Data(value: i32 = 2)
struct Other(value: i32 = 3)
relation Edge(weight: i32 = 1)
a { Data Other (Edge, b) }
b { Data (Edge, a): {4} }
mut total = 0;
mut chosen = 0;
system Read in Startup {
    for e: entity, d: Data, extra: ?Other {
        if let item = extra { total += item.value; }
        if let pair = e[(Edge, b)] { total += pair.weight; }
        total += d.value;
    }
    for pair: (Edge, as target) { chosen = pair.weight; break; }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let total = declaration(&hir, &source, "total");
    let chosen = declaration(&hir, &source, "chosen");
    let mut oracle = oracle::Machine::new(&ecs);
    oracle.startup(&ecs).unwrap();
    assert!(matches!(
        oracle.globals[chosen],
        Some(oracle::Value::Scalar(Constant::Int(1 | 4)))
    ));
    let generated = llvm_ir(source.text());
    assert!(!generated.contains("recs_fail_loan"));
    assert!(!generated.contains("recs_command_count"));
    let generated = format!(
        "extern int32_t g{total},g{chosen};int main(void) {{ int status = {RUN}; return status || g{total} != 8 || (g{chosen} != 1 && g{chosen} != 4); }}"
    );
    for output in run_probe(&source, &generated) {
        assert!(success(output).is_empty());
    }
}

#[test]
fn a_lookup_follows_a_chain_of_exclusive_relations() {
    check(
        r#"
relation Under() exclusive acyclic
relation Owned() exclusive
struct Shop(n: i32)
struct Part(k: i32)
tag Room()
a { Shop: {1} }
b { Shop: {2} }
r1 { Room (Under, a) }
r2 { Room (Owned, b) }
p1 { Part: {10} (Under, r1) }
p2 { Part: {20} (Under, r2) }
p3 { Part: {30} (Under, a) }
mut n = 0;
system Go {
    n += 1;
    for p: Part, s: Shop of Under of Under { println("up {p.k} {s.n}"); }
    for p: Part, s: Shop of Owned of Under { println("owner {p.k} {s.n}"); }
    for &p: Part, &s: Shop of Under { println("read {p.k} {s.n}"); }
    for &mut s: Shop of Under of Under, p: Part { s.n += p.k; }
    if n == 1 { r1.add((Under, b)); }
}
"#,
        2,
        16_000_000,
        "up 10 1\nowner 20 2\nread 30 1\nup 10 2\nowner 20 2\nread 30 11\n",
    );
}

#[test]
fn a_pair_that_a_loop_visits_can_be_removed_alone() {
    check(
        r#"
relation Near() exclusive
struct Part(k: i32)
tag Seen()
a { Part: {1} }
b { Part: {2} (Near, a) }
system Go {
    for p: Part, other: Part of Near { println("near {p.k}"); }
    for id: entity, (Near, as to) { id.remove((Near, to)); }
}
"#,
        2,
        16_000_000,
        "near 2\n",
    );
}

#[test]
fn lookups_through_one_relation_read_the_same_pair() {
    check(
        r#"
struct A(v: i32)
struct B(v: i32)
relation T(w: i32 = 0)
s { A: {0} (T, p): {10} (T, q): {20} }
p { A: {1} B: {1} }
q { A: {2} B: {2} }
mut rows = 0;
mut same = 0;
mut pairs = 0;
system S {
    for id: entity, a: A of T, b: B of T, w: (T, as t) {
        rows += 1;
        if a.v == b.v && w.w == a.v * 10 && (t == p) == (a.v == 1) { same += 1; }
    }
    for (T, as t), b: B of T { rows += 1; if (t == q) == (b.v == 2) { same += 1; } }
    for id: entity, (T, as t), (T, as u) { pairs += 1; }
    println("{rows} {same} {pairs}");
}
"#,
        1,
        16_000_000,
        "4 4 4\n",
    );
}

#[test]
fn a_borrow_chooses_among_functions_of_one_name() {
    check(
        r#"
struct Dice(seed: u32 = 1)
fn roll(distance: f32) -> f32 { return distance * 2; }
fn roll(d: &mut Dice) -> f32 { d.seed += 1; return 0.5; }
fn twice(d: &mut Dice) -> f32 { return roll(&mut d) + roll(&mut d); }
a { Dice }
system S { for &mut d: Dice { let sum = twice(&mut d) + roll(3f32); println("{sum} {d.seed}"); } }
"#,
        1,
        16_000_000,
        "7 3\n",
    );
}
