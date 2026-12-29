use super::codegen::{Build, TestHooks, build_program, engine_probe, run_build};
use super::{Optimization, ecs, lower, oracle, verify};
use crate::{
    ir::Constant,
    source::{FileId, Source},
};
use oracle::host::Time;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("recs-native-test-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn source(text: &str) -> Source<'_> {
    Source::new(FileId(0), "fixture.ecs", text).unwrap()
}

fn lowered(text: &str) -> (Source<'_>, crate::ir::Hir) {
    let source = source(text);
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{text}\n{errors:?}"));
    (source, hir)
}

fn probe<'a>(source: &'a Source<'_>, fixture: &'a str) -> Build<'a> {
    Build {
        text: source.text(),
        fixture,
        hooks: TestHooks {
            export: true,
            ..TestHooks::default()
        },
        ..Build::default()
    }
}

fn run_probe(source: &Source<'_>, fixture: &str) -> Vec<Output> {
    let mut build = probe(source, fixture);
    build.hooks.boundary = fixture.contains("void fixture_boundary(");
    OPTIMIZATIONS.map(|opt| run_build(&build, opt, &[])).into()
}

fn unoptimized(source: &Source<'_>) -> String {
    super::codegen::inspect_source(source.text(), Optimization::O0)
}

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    output.stdout
}

fn assert_fault(source: &Source<'_>, fault: &oracle::Fault, output: Output) -> String {
    let diagnostic = String::from_utf8(output.stderr).unwrap();
    let prefix = &source.text()[..fault.span.start as usize];
    let line = prefix.lines().count() + usize::from(prefix.ends_with('\n'));
    let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
    assert_eq!(output.status.code(), Some(1), "{diagnostic}");
    assert!(
        diagnostic.contains(&format!("error[{}]", fault.code)),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains(&format!("--> fixture.ecs:{line}:{column}")),
        "{diagnostic}"
    );
    diagnostic
}

const OPTIMIZATIONS: [Optimization; 3] = [Optimization::O0, Optimization::O1, Optimization::O3];

/// Builds `text` with the LLVM backend at each optimization level and runs it.
fn run_llvm(text: &str, args: &[&str]) -> Vec<Output> {
    OPTIMIZATIONS
        .iter()
        .map(|&opt| super::codegen::run_source(text, opt, args, None))
        .collect()
}

/// The optimized LLVM IR of `text`.
fn llvm_ir(text: &str) -> String {
    super::codegen::inspect_source(text, Optimization::O3)
}

/// Runs `text` for `ticks` in the oracle and in both native builds. Both must
/// print `expected`. With `fault = Some((code, at))`, both must stop with
/// `code` at the first occurrence of `at`. Returns the optimized IR.
fn check_run(
    text: &str,
    ticks: u64,
    period: u64,
    expected: &str,
    fault: Option<(&str, &str)>,
) -> String {
    let (source, hir) = lowered(text);
    let module = ecs::Module::new(&hir).unwrap();
    let mut machine = oracle::Machine::new(&module);
    let result = machine.run(&module, Time::Finite(ticks), period, 8, |_, _| {});
    assert_eq!(machine.stdout, expected, "{text}");
    let fault = match (result, fault) {
        (Ok(()), None) => None,
        (Err(found), Some((code, at))) => {
            let at = text
                .find(at)
                .unwrap_or_else(|| panic!("{at:?} not in {text}"));
            assert_eq!(
                (found.code, found.span.start as usize),
                (code, at),
                "{text}"
            );
            Some(found)
        }
        (result, _) => panic!("{text}\nunexpected oracle result {:?}", result.err()),
    };
    let code = llvm_ir(text);
    let (ticks, period) = (ticks.to_string(), format!("{period}ns"));
    for output in OPTIMIZATIONS.map(|opt| {
        super::codegen::run_source(
            text,
            opt,
            &["--ticks", &ticks, "--tick-period", &period],
            None,
        )
    }) {
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{text}");
        match &fault {
            Some(fault) => drop(assert_fault(&source, fault, output)),
            None => drop(success(output)),
        }
    }
    code
}

fn check(text: &str, ticks: u64, period: u64, expected: &str) -> String {
    check_run(text, ticks, period, expected, None)
}

/// Runs independent cases concurrently. Each case builds its own programs.
fn each_case<T: Sync>(cases: &[T], run: impl Fn(&T) + Sync) {
    std::thread::scope(|scope| {
        for case in cases {
            scope.spawn(|| run(case));
        }
    });
}

fn sdl_available() -> bool {
    Command::new("pkg-config")
        .args(["--exists", "sdl3 >= 3.2"])
        .status()
        .is_ok_and(|status| status.success())
}

pub(super) const SCALAR_STARTUP: &str = r#"
struct Label(text: string = "default")
struct Outer(number: i32, label: Label)
struct Empty()
struct Padding(small: u8, wide: i64, last: Empty)
mut log: i64 = 0;
mut text: string = "";
const defaultLabel = Label {};
const padding = Padding {1u8, 6i64, Empty {}};
fn mark(value: i32) -> i32 {
    log = log * 10 + (value as i64);
    return value;
}
fn bump() -> i64 {
    log = 10;
    return 2;
}
fn factorial(n: i32) -> i32 {
    if n <= 1 { return 1; }
    return n * factorial(n - 1);
}
fn use_args(a: i32, b: i32) -> i32 { return a + b; }
fn transfer(value: Outer) -> Outer {
    let clone = copy(value);
    return clone;
}
fn packed() -> Outer {
    return Outer {label: Label { "{mark(6)}" }, number: mark(7)};
}
fn tail(value: string) {}
system Prepare in Startup {
    log = 3;
    log += bump();
    let previous = log;
    let sum = use_args(mark(1), mark(2)) + mark(3);
    let skipped = false && mark(9) == 0;
    let taken = false || (mark(4) == 4 && mark(5) == 5);
    mut item = packed();
    let clone = transfer(item);
    item.label.text = "changed";
    tail(clone.label.text);
    let first = clone.label.text;
    let copyText = "{first}{""}";
    let same = first == copyText;
    let returned = packed().label.text;
    let order = log;
    mut remaining = 3;
    while remaining > 0 {
        let loopText = "loop{remaining}";
        remaining -= min(remaining, 1);
        if remaining == 2 { continue; }
        if remaining == 0 { break; }
        if loopText == "loop2" { log = 42; }
    }
    let zero = Empty {};
    let other = Empty {};
    if zero == other && defaultLabel.text == "default" && same {
        text = "{previous}:{sum}:{factorial(6)}:{skipped}:{taken}:{first}:{returned}:{item.label.text}:{padding.wide}:{order}:{log}";
    }
}
"#;

#[test]
fn scalar_startup_matches_oracle_at_all_optimization_levels() {
    let source = source(SCALAR_STARTUP);
    let hir = crate::lower(&source).unwrap();
    let ecs = ecs::Module::new(&hir).unwrap();
    let mut oracle = oracle::Machine::new(&ecs);
    oracle.startup(&ecs).unwrap();
    let oracle::Value::Scalar(Constant::String(expected)) = oracle.globals[5].as_ref().unwrap()
    else {
        panic!()
    };
    assert_eq!(
        expected.as_ref(),
        "5:6:720:false:true:6:6:changed:6:5123456767:42"
    );
    let ir = unoptimized(&source);
    assert_eq!(ir, unoptimized(&source));
    assert!(ir.contains("recs_join"));
    let fixture = r#"
extern recs_string g5;
extern void f15(void);
int main(void) {
    f15();
    fwrite(g5.data, 1, g5.length, stdout);
    if(g5.refs) free(g5.refs);
    return 0;
}
"#;
    for output in run_probe(&source, fixture) {
        assert_eq!(success(output), expected.as_bytes());
    }
}

pub(super) const ENUM_ARRAYS: &str = r#"
enum Dir { East, South, West, North }
const ARC: [f32; 3] = [0.0, 0.5, 1.0];
struct Exits(to: [entity; Dir], last: [f64; Dir] = [0.0; Dir])
hub { Exits: {to: [hub; Dir]} }
mut grid: [[i32; 3]; 2] = [[0; 3]; 2];
fn turn(d: Dir) -> Dir {
    match d {
        East => return Dir.South,
        South | West => return Dir.North,
        North => {}
    }
    return ((d as u8 + 1) % 4) as Dir;
}
system Run in Startup {
    if let x = hub[Exits] {
        x.last[turn(Dir.East)] += 1.5;
        println("{turn(Dir.North)} {x.last[Dir.South]} {x.to[Dir.West] == hub}");
    }
    mut i = 0;
    while i < 6 { grid[i / 3][i % 3] = i * ARC[2] as i32; i += 1; }
    println("{grid[1][2]} {grid == [[0, 1, 2], [3, 4, 5]]}");
    let k = i - 3;
    println("{grid[0][k]}");
}
"#;
#[test]
fn enums_matches_and_arrays_match_the_oracle() {
    // Enum indices need no check; an integer index fails at its own location.
    let text = ENUM_ARRAYS;
    check_run(text, 1, 1, "East 1.5 true\n5 true\n", Some(("N111", "k]")));
}

#[test]
fn dynamic_arithmetic_and_cast_faults_match_oracle_locations() {
    let source = source(
        r#"
mut mode: i32 = 0;
mut a: i64 = 0;
mut b: i64 = 0;
mut x: f64 = 0.0;
mut actual: i64 = 0;
fn calculate(mode: i32, a: i64, b: i64, x: f64) -> i64 {
    if mode == 0 { return a / b; }
    if mode == 1 { return a % b; }
    if mode == 2 { return a + b; }
    if mode == 3 { return -(a); }
    if mode == 4 { return (a as i8) as i64; }
    if mode == 5 { return (x as i8) as i64; }
    if mode == 6 { return ((b as u16) * (a as u16)) as i64; }
    if mode == 7 { return ((a as duration) + (b as duration)) as i64; }
    if mode == 8 { return ((x as u64) % 10u64) as i64; }
    return a - b;
}
system Test in Startup { actual = calculate(mode, a, b, x); }
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let ecs = ecs::Module::new(&hir).unwrap();
    let c = r#"extern int32_t g0; extern int64_t g1,g2,g4; extern double g3;
int main(int argc, char **argv) {
    if (argc != 5) return 2;
    g0 = (int32_t)strtol(argv[1], NULL, 10);
    g1 = (int64_t)strtoll(argv[2], NULL, 10);
    g2 = (int64_t)strtoll(argv[3], NULL, 10);
    g3 = strtod(argv[4], NULL);
    recs_delivery_main(3, (char *[]){"program", "--ticks", "0"});
    printf("%" PRId64, g4);
    return 0;
}
"#;
    let samples = [
        (0, i64::MIN, -1, 0.0),
        (0, 42, 0, 0.0),
        (0, -3, 2, 0.0),
        (1, i64::MIN, -1, 0.0),
        (1, 42, 0, 0.0),
        (1, -3, 2, 0.0),
        (2, i64::MAX, 1, 0.0),
        (3, i64::MIN, 0, 0.0),
        (4, 128, 0, 0.0),
        (4, -128, 0, 0.0),
        (4, -129, 0, 0.0),
        (5, 0, 0, f64::NAN),
        (5, 0, 0, f64::INFINITY),
        (5, 0, 0, -128.75),
        (5, 0, 0, -129.0),
        (5, 0, 0, 128.0),
        (5, 0, 0, 127.99),
        (6, 65535, 65535, 0.0),
        (6, 9, 11, 0.0),
        (7, -1, 0, 0.0),
        (7, i64::MAX, 1, 0.0),
        (8, 0, 0, 18446744073709551616.0),
        (8, 0, 0, 18446744073709549568.0),
        (8, 0, 0, -0.9),
        (9, i64::MIN, 1, 0.0),
    ];
    for opt in OPTIMIZATIONS {
        let built = build_program(&probe(&source, c), opt);
        let program = &built.path;
        for (mode, a, b, x) in samples {
            let args = [
                mode.to_string(),
                a.to_string(),
                b.to_string(),
                x.to_string(),
            ];
            let mut oracle = oracle::Machine::new(&ecs);
            set_inputs(
                &mut oracle,
                [
                    Constant::Int(mode.into()),
                    Constant::Int(a.into()),
                    Constant::Int(b.into()),
                    Constant::F64(x),
                ],
            );
            let expected = oracle.startup(&ecs);
            let output = Command::new(&program).args(&args).output().unwrap();
            match expected {
                Ok(()) => {
                    let oracle::Value::Scalar(Constant::Int(value)) =
                        oracle.globals[4].as_ref().unwrap()
                    else {
                        panic!()
                    };
                    assert_eq!(success(output), value.to_string().as_bytes(), "{args:?}");
                }
                Err(fault) => {
                    assert_eq!(output.status.code(), Some(1), "{args:?}");
                    assert!(output.stdout.is_empty());
                    let diagnostic = String::from_utf8(output.stderr).unwrap();
                    let prefix = &source.text()[..fault.span.start as usize];
                    let line = prefix.bytes().filter(|&byte| byte == b'\n').count() + 1;
                    let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
                    assert!(
                        diagnostic.starts_with(&format!("error[{}]", fault.code)),
                        "{args:?} {diagnostic}"
                    );
                    assert!(
                        diagnostic.contains(&format!("fixture.ecs:{line}:{column}\n")),
                        "{args:?} {diagnostic}"
                    );
                }
            }
        }
    }
}

#[test]
fn strings_hold_variants_durations_and_handles_like_print_does() {
    let text = r#"
enum Team { Red, Blue }
a {}
mut team: Team = Team.Red;
mut wait: duration = 5ms;
mut held: entity = a;
fn line(team: Team, wait: duration, held: entity) -> string { return "{team} {wait} {held}"; }
system Show in Startup {
    team = Team.Blue;
    println(line(team, wait, held));
    println("{team} {wait} {held}");
}
"#;
    for output in run_llvm(text, &["--ticks", "0"]) {
        let text = String::from_utf8(success(output)).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert!(lines[0].starts_with("Blue ") && lines[0] == lines[1], "{text}");
    }
}

#[test]
fn string_formatting_matches_prepared_values_and_runtime_inputs() {
    let text = r#"
mut wide: f64 = 0.0;
mut narrow: f32 = 0.0f32;
mut nanos: duration = 0ns;
mut line: string = "";
const prepared = "{-9223372036854775808i64}:{18446744073709551615u64}:{true}:{8ms}";
fn format(wide: f64, narrow: f32, nanos: duration) -> string {
    return "{prepared}:{wide}:{narrow}:{nanos.seconds()}:{nanos}:a\0é:{sqrt(min(wide, -0.0))}:{max(narrow, -0.0f32)}:{narrow % 3.0f32}";
}
system Format in Startup {
    line = format(wide, narrow, nanos);
    if "a\0é" == "a\0A" {
        line = "incorrect equality";
    }
}
"#.replace("\\0", "\0");
    let source = source(&text);
    let hir = crate::lower(&source).unwrap();
    let ecs = ecs::Module::new(&hir).unwrap();
    let scratch = Scratch::new();
    let c = r#"extern double g0;extern float g1;extern uint64_t g2;extern recs_string g3;extern void f6(void);
#include <string.h>
int main(void) {
    uint64_t wide, nanos;
    uint32_t narrow;
    while (scanf("%" SCNx64 " %" SCNx32 " %" SCNx64, &wide, &narrow, &nanos) == 3) {
        memcpy(&g0, &wide, sizeof wide);
        memcpy(&g1, &narrow, sizeof narrow);
        g2 = nanos;
        f6();
        fwrite(g3.data, 1, g3.length, stdout);
        putchar('\n');
    }
    if(g3.refs) free(g3.refs);
    return 0;
}
"#;
    let boundary = [
        (0, 0, 0),
        (1, 1, 1),
        (f64::MAX.to_bits(), f32::MAX.to_bits(), u64::MAX),
        ((-0.0f64).to_bits(), (-0.0f32).to_bits(), 999_999_999),
        (
            f64::INFINITY.to_bits(),
            f32::NEG_INFINITY.to_bits(),
            1_000_000_001,
        ),
        (
            f64::NAN.to_bits(),
            f32::NAN.to_bits(),
            17_234_192_992_283_308_177,
        ),
    ];
    let mut random = 0x2c0a_cd9c_6dbc_fd31u64;
    let mut samples: Vec<_> = boundary.into_iter().collect();
    for exponent in 1..2047u64 {
        let power = exponent << 52;
        let small = ((exponent % 254 + 1) as u32) << 23;
        samples.push((power - 1, small - 1, exponent));
        samples.push((power, small, exponent));
        samples.push((power + 1, small + 1, exponent));
    }
    for _ in 0..1024 {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        samples.push((random, (random >> 30) as u32, random.rotate_left(29)));
    }
    let mut input = String::new();
    let mut expected = Vec::new();
    for (a, b, n) in samples {
        writeln!(input, "{a:x} {b:x} {n:x}").unwrap();
        let mut oracle = oracle::Machine::new(&ecs);
        set_inputs(
            &mut oracle,
            [
                Constant::F64(f64::from_bits(a)),
                Constant::F32(f32::from_bits(b)),
                Constant::Duration(n),
            ],
        );
        oracle.startup(&ecs).unwrap();
        let oracle::Value::Scalar(Constant::String(text)) = oracle.globals[3].as_ref().unwrap()
        else {
            panic!()
        };
        expected.push(text.clone());
    }
    let input_file = scratch.0.join("samples");
    fs::write(&input_file, input).unwrap();
    for opt in OPTIMIZATIONS {
        let built = build_program(&probe(&source, c), opt);
        let program = &built.path;
        let output = success(
            Command::new(program)
                .env("LC_ALL", "de_DE.UTF-8")
                .stdin(fs::File::open(&input_file).unwrap())
                .output()
                .unwrap(),
        );
        let output = std::str::from_utf8(&output).unwrap();
        assert_eq!(output.lines().count(), expected.len());
        for (i, (line, expected)) in output.lines().zip(&expected).enumerate() {
            assert_eq!(line, expected.as_ref(), "format input {i}");
        }
    }
}

#[test]
fn verifies_types_cleanup_edges_and_required_guards_before_emission() {
    let source = source(
        r#"
mut input: i32 = 1;
fn calculate(x: i32) -> i32 {
    let owned = "x{x}";
    if x == 0 { return 1; }
    return 10 / x;
}
system Execute in Startup { calculate(input); }
"#,
    );
    let hir = crate::lower(&source).unwrap();
    let ecs = ecs::Module::new(&hir).unwrap();
    for expected in [
        "missing guard",
        "missing cleanup",
        "outside function",
        "alignment",
        "place type",
    ] {
        let mut low = lower::lower(&ecs).unwrap();
        assert!(verify::verify(&ecs, &low).is_ok());
        match expected {
            "missing guard" => {
                for step in &mut low.steps {
                    if let super::low::Op::Compute { guard, .. } = &mut step.op
                        && matches!(guard, super::low::Guard::Division { .. })
                    {
                        *guard = super::low::Guard::None;
                    }
                }
            }
            "missing cleanup" => {
                let block = low
                    .blocks
                    .iter_mut()
                    .find(|block| {
                        matches!(block.exit, super::low::Exit::Return(Some(_)))
                            && matches!(
                                low.steps[block.code.end - 1].op,
                                super::low::Op::EndLocal(_)
                            )
                    })
                    .unwrap();
                block.code.end -= 1;
            }
            "outside function" => {
                let entry = low.functions[2].as_ref().unwrap().entry;
                low.blocks[entry.0].exit = super::low::Exit::Jump(super::low::BlockId(usize::MAX));
            }
            "alignment" => low.places[0].align *= 2,
            "place type" => low.places[0].ty = crate::ir::Type::Bool,
            _ => unreachable!(),
        }
        let error = verify::verify(&ecs, &low).err().unwrap();
        assert!(error.contains(expected), "{error}");
    }
}

fn set_inputs(oracle: &mut oracle::Machine<'_>, values: impl IntoIterator<Item = Constant>) {
    for (slot, value) in oracle.globals.iter_mut().zip(values) {
        *slot = Some(oracle::Value::Scalar(value));
    }
}

fn declaration(hir: &crate::ir::Hir, source: &Source<'_>, name: &str) -> usize {
    hir.declarations
        .iter()
        .position(|decl| {
            decl.name
                .is_some_and(|span| &source.text()[span.start as usize..span.end as usize] == name)
        })
        .unwrap()
}

#[test]
fn static_world_scans_and_reference_writes_match_the_oracle() {
    let source = source(
        r#"
struct Data(x: f64 = 1.0, y: i32 = 2, target: entity = later)
struct Text(value: string = "seed")
struct Missing()
tag Active()
prefab Seed { Data Text Active }
first : Seed {}
later { Data: {x: 2.0} }
last : Seed {}
alone { Active }
query Scan(e: entity, d: Data, opt: ?Text)
state Mode { Ready }
mut snapshot: string = "";
mut total: f64 = 0.0;
mut initial: string = "";
fn add(x: &mut f64, y: &i32) { x += y as f64; }
fn reborrow(d: &mut Data) { add(&mut d.x, &d.y); }
fn find(wanted: entity) -> string {
    for e, d, opt in Scan {
        let temporary = "row{d.x}";
        if e != wanted { continue; }
        if let t = opt { return "{t.value}{temporary}"; }
        break;
    }
    return "absent";
}
fn unreachable_scan(target: entity) {
    if let item = target[Data] { snapshot = "dead{item.x}"; }
}
fn observe(value: string) -> string { return value; }
fn change(value: &mut string) -> string { value = "changed"; return "append"; }
on enter Mode.Ready {
    if let d = first[Data] { initial = find(d.target); }
    let other = find(last);
    initial = "{initial}:{other}";
}
system Start in Startup {
    if let d = first[Data] {
        reborrow(&mut d);
        if d.target == later { total = 1.0; }
    } else { unreachable_scan(first); }
    for e, d, opt in Scan {
        if let checked = e[Data] { total += checked.x; }
        if let t = opt {
            if e == first { t.value = "owned{d.x}"; }
        }
    }
    for Active, !Data { total += 10.0; }
    for d: Missing { unreachable_scan(first); }
    if let missing = first[Missing] { unreachable_scan(first); }
    for d: Data, !Active { total += d.x; }
    if let d = first[Data] {
        let previous = copy(d);
        d.x = d.x + 1.0;
        total += previous.x + d.x;
    }
    mut local = observe("old");
    let captured = "{local}{change(&mut local)}";
    let firstText = find(first);
    let lastText = find(last);
    let absent = find(later);
    snapshot = "{initial}:{firstText}:{lastText}:{absent}:{total}:{captured}:{local}";
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let mut oracle = oracle::Machine::new(&ecs);
    oracle.startup(&ecs).unwrap();
    let snapshot = declaration(&hir, &source, "snapshot");
    let oracle::Value::Scalar(Constant::String(expected)) =
        oracle.globals[snapshot].as_ref().unwrap()
    else {
        panic!()
    };
    assert_eq!(
        expected.as_ref(),
        "absent:seedrow1:owned3row4:seedrow1:absent:26:oldappend:changed"
    );
    let mut invalid = lower::lower(&ecs).unwrap();
    let first = declaration(&hir, &source, "first");
    invalid.world.locations[first].as_mut().unwrap().row += 1;
    let defect = verify::verify(&ecs, &invalid).err().unwrap();
    assert!(defect.contains("static row assignment"), "{defect}");
    assert!(!llvm_ir(source.text()).contains("recs_find_"));
    let fixture = r#"void recs_test_boundary(int kind,uint64_t sim,uint64_t real,const recs_string *text){
        if(!kind) fwrite(text->data,1,text->length,stdout);
    }"#;
    let build = Build {
        text: source.text(),
        fixture,
        hooks: TestHooks {
            trace: Some(snapshot),
            ..TestHooks::default()
        },
        ..Build::default()
    };
    for output in OPTIMIZATIONS.map(|opt| run_build(&build, opt, &["--ticks", "0"])) {
        let native = success(output);
        assert_eq!(native, expected.as_bytes());
    }
}

#[test]
fn static_world_residual_routes_preserve_absence_and_loan_witnesses() {
    let source = source(
        r#"
struct Data(x: i32 = 0, y: i32 = 0)
tag Other()
first { Data }
empty {}
other { Data Other }
mut selection: entity = first;
mut test: i32 = 0;
mut result: i32 = 0;
fn inspect(target: entity) {
    if let second = target[Data] { second.x = 7; }
}
fn relay(target: entity, flag: bool) {
    if flag { inspect(target); }
    else { inspect(target); }
}
fn set(x: &mut i32) { x = 7; }
fn pass(target: entity, own: &mut Data) {
    set(&mut own.x);
    if let external = target[Data] { set(&mut external.x); }
}
fn recurse(target: entity, depth: u32) -> unit {
    if depth > 0 {
        recurse(target, depth - 1);
        return;
    }
    inspect(target);
}
fn both(x: &mut i32, y: &mut i32) { x = 8; y = 9; }
system Start in Startup {
    if let firstLoan = first[Data] {
        if test == 0 {
            if let second = selection[Data] { second.x = 3; }
        } else if test == 1 || test == 3 {
            relay(selection, test == 1);
        } else if test == 4 {
            for row: Data { row.x = 9; }
        } else if test == 5 {
            pass(selection, &mut firstLoan);
        } else if test == 6 {
            recurse(selection, 2);
        } else {
            if let second = selection[Data] {
                both(&mut firstLoan.x, &mut second.y);
            }
        }
        firstLoan.y = firstLoan.y + 4;
        result = firstLoan.y;
    }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let ecs = ecs::Module::new(&hir).unwrap();
    let id = |name| crate::syntax::ast::DeclId::from_index(declaration(&hir, &source, name));

    let selection = id("selection").index();
    let test = id("test").index();
    let result = id("result").index();
    let code = format!(
        r#"extern uint64_t g{selection};extern int32_t g{test},g{result};int main(int argc,char **argv) {{
            (void)argc;
            g{selection} = strtoull(argv[1], NULL, 10);
            g{test} = atoi(argv[2]);
            recs_delivery_main(3, (char *[]){{"program", "--ticks", "0"}});
            printf("%d\n", g{result});
        }}"#
    );
    let cases = [
        (1u64 << 32, 0),
        (1u64 << 32, 1),
        (1u64 << 32, 3),
        (1u64 << 32, 4),
        (1u64 << 32, 5),
        ((1u64 << 32) | 1, 5),
        (1u64 << 32, 6),
        ((1u64 << 32) | 1, 0),
        ((1u64 << 32) | 2, 1),
        (1u64 << 33, 0),
        ((1u64 << 32) | 99, 1),
        (0, 0),
        ((1u64 << 32) | 2, 2),
    ];
    for opt in OPTIMIZATIONS {
        let built = build_program(&probe(&source, &code), opt);
        let bin = &built.path;
        for (handle, mode) in cases {
            let mut oracle = oracle::Machine::new(&ecs);
            oracle.globals[selection] = Some(oracle::Value::Entity(oracle::world::Handle(handle)));
            oracle.globals[test] = Some(oracle::Value::Scalar(Constant::Int(mode)));
            let expected = oracle.startup(&ecs);
            let output = Command::new(&bin)
                .args([handle.to_string(), mode.to_string()])
                .output()
                .unwrap();
            if let Err(fault) = expected {
                assert_eq!(fault.code, "N105");
                let diagnostic = String::from_utf8(output.stderr).unwrap();
                assert_eq!(output.status.code(), Some(1), "{diagnostic}");
                let line = source.text()[..fault.span.start as usize]
                    .bytes()
                    .filter(|&byte| byte == b'\n')
                    .count()
                    + 1;
                let column = source.text()[..fault.span.start as usize]
                    .rsplit('\n')
                    .next()
                    .unwrap()
                    .chars()
                    .count()
                    + 1;
                assert!(
                    diagnostic.contains(&format!("fixture.ecs:{line}:{column}")),
                    "{diagnostic}"
                );
                assert!(
                    diagnostic.contains("error[N105]") && diagnostic.contains("loan starts here"),
                    "{diagnostic}"
                );
                if mode == 1 || mode == 3 {
                    assert_eq!(
                        diagnostic.matches("effect reaches this call").count(),
                        2,
                        "{diagnostic}"
                    );
                }
            } else {
                assert_eq!(success(output), b"4\n");
            }
        }
    }
}

#[test]
fn point_routes_check_slots_and_generations() {
    let source = source(
        r#"
struct Data(x: i32 = 0)
struct Other()
empty {}
first { Data: {x: 11} }
gap {}
middle { Data: {x: 23} }
irregularFirst { Other }
last { Data: {x: 37} }
irregularMiddle { Other }
anotherGap {}
twoMore {}
threeMore {}
fourMore {}
fiveMore {}
irregularLast { Other }
mut selected: entity = first;
mut result: i32 = 0;
system Start in Startup {
    if let d = selected[Data] { result = d.x; }
    if let d = selected[Other] { result += 100; }
}
"#,
    );
    let hir = crate::lower(&source).unwrap_or_else(|errors| panic!("{errors:?}"));
    let selected = declaration(&hir, &source, "selected");
    let result = declaration(&hir, &source, "result");
    let code = format!(
        r#"extern uint64_t g{selected};extern int32_t g{result};int main(int argc,char **argv) {{
            (void)argc;
            g{selected} = strtoull(argv[1], NULL, 10);
            recs_delivery_main(3, (char *[]){{"program", "--ticks", "0"}});
            printf("%d\n", g{result});
        }}"#
    );
    let base = 1u64 << 32;
    let cases = [
        (base + 1, 11),
        (base + 3, 23),
        (base + 5, 37),
        (base + 4, 100),
        (base + 6, 100),
        (base + 12, 100),
        (base, 0),
        (base + 2, 0),
        (base + 7, 0),
        (base + 8, 0),
        (base + 13, 0),
        (2 * base + 1, 0),
        (1, 0),
        (0, 0),
    ];

    for opt in OPTIMIZATIONS {
        let built = build_program(&probe(&source, &code), opt);
        let binary = &built.path;
        for (handle, expected) in cases {
            let output = Command::new(&binary)
                .arg(handle.to_string())
                .output()
                .unwrap();
            assert_eq!(
                success(output),
                format!("{expected}\n").into_bytes(),
                "{handle}"
            );
        }
    }
}

mod bindings;
mod conformance;
mod host;
mod meshes;
mod optimizations;

mod commands;
mod relations;
mod frictions;
mod libraries;
mod machines;
mod search;
mod watches;

pub(super) const PRINT_EFFECTS: &str = r#"
struct Label(text: string)
item { Label: {"été"} }
mut label = "before";
mut zero = 0.0;
mut duration_value = 4ms;
fn replace() -> bool {
    print("nested ");
    label = "after";
    return true;
}
system First in Startup {
    if let value = item[Label] { print(value.text); }
    print(" {label} {replace()} ");
    println(duration_value);
    println("{label}");
    println(-zero);
    println(zero / zero);
    println(1.0 / zero);
    let done = println("");
}
system Second in Startup after First { println("last"); }
"#;

#[test]
fn print_preserves_interpolation_values_and_effect_order() {
    let c = check(
        PRINT_EFFECTS,
        0,
        1,
        "éténested  before true 4000000ns\nafter\n-0\nNaN\ninf\n\nlast\n",
    );
    assert!(!c.contains("recs_join"));
}

#[test]
fn scene_constructors_bind_parameters_and_children_per_instance() {
    for (name, text, ticks, expected) in [
        (
            "constant bounds build independent rows",
            r#"
            use engine;
            const size: u32 = grid_size(2);
            inline const fn grid_size(seed: u32) -> u32 {
                mut result = seed;
                while result < 5 { result += 1; }
                return result;
            }
            tag IslandMarker()
            prefab Island { IslandMarker Transform3d: {} }
            for x in 0..size {
                for z in 0..size {
                    _ : Island { Transform3d: {position: {x: x * 14, z: z * 14}} }
                }
            }
            system Inspect in Startup {
                mut count = 0;
                mut x_total: f32 = 0;
                mut z_total: f32 = 0;
                for &t: Transform3d, IslandMarker {
                    count += 1;
                    x_total += t.position.x;
                    z_total += t.position.z;
                }
                println("{count} {x_total} {z_total} {grid_size(count as u32)}");
            }
            "#,
            "0",
            "25 700 700 25\n",
        ),
        (
            "parameters and children",
            r#"
            struct Size(x: i32, y: i32)
            tag Selected()
            prefab Part {
                Size: {1, 7}
                expose Size.x as width
            }
            prefab Rack(const shelves: u32 = 3, width: i32 = 3) {
                shelf : Part { width: width }
                with Selected {
                    for i in 0..shelves { Part { width: width + i } }
                }
            }
            room { rack : Rack {} }
            query Items(size: Size, Selected, (ChildOf, = room.rack))
            query All(size: Size, (ChildOf, as parent))
            system Begin in Startup {
                let n = 20;
                let rack = spawn Rack(shelves: 3, width: n) {};
            }
            system Check {
                if let s = room.rack.shelf[Size] { println(s.y); }
                mut sum = 0;
                for size in Items { sum += size.x; }
                println(sum);
                for size, parent in All { sum += size.x; }
                println(sum);
                stop;
            }
            "#,
            "1",
            "7\n12\n110\n",
        ),
    ] {
        for output in run_llvm(text, &["--ticks", ticks]) {
            assert_eq!(success(output), expected.as_bytes(), "{name}");
        }
    }
}

#[test]
fn local_transforms_propagate_once_per_changed_branch() {
    if !sdl_available() {
        return;
    }
    let scene = r#"
        use engine;
        screen : Window { camera : Camera3d { position: {0, 0, 8} } }
        root : Spatial {
            position: {2, 0, 0}
            rotation: {0, 0, 90deg}
            scale: 2
            branch { leaf : Cube { position: {1, 0, 0} } }
        }
        other : Sphere { position: {-3, 0, 0} }
        mut tick = 0;
        system Move {
            tick += 1;
            if tick == 2 {
                if let t = root[Transform3d] { t.position.x += 3; }
            }
            if tick == 3 {
                if let t = root.branch.leaf[Transform3d] { t.position.x += 1; }
            }
        }
    "#;
    let reparent = "system Edit after Move { if tick == 4 { root.branch.add((ChildOf, other)); } }";
    for (extra, expected) in [
        ("", "0 2 2\n3 5 2\n1 5 4\n0 5 4\n0 5 4\n"),
        (reparent, "5 2 2\n3 5 2\n1 5 4\n5 -1 0\n0 -1 0\n"),
    ] {
        let input = format!("{scene}{extra}");
        let output = engine_probe(&input, false, Optimization::O3, 5, |code| {
            code.replace(
                "static void eng_move_branches(",
                "static int visits;\nstatic void eng_move_branches(",
            )
            .replace("node->queued = false;", "node->queued = false; visits++;")
            .replace(
                "/* probe */",
                r#"
                printf("%d %.0f %.0f\n", visits, eng_instance_bounds[0].x, eng_instance_bounds[0].y);
                visits = 0;
"#,
            )
        });
        assert_eq!(success(output), expected.as_bytes());
    }
}

#[test]
fn hidden_branches_draw_nothing_and_keep_their_poses() {
    if !sdl_available() {
        return;
    }
    let scene = r#"
        use engine;
        screen : Window { camera : Camera3d { position: {0, 0, 8} } }
        root : Spatial {
            position: {2, 0, 0}
            Visible: {false}
            branch { leaf : Cube { position: {1, 0, 0} } PointLight {} }
        }
        other : Sphere { position: {-3, 0, 0} }
        mut tick = 0;
        system Toggle {
            tick += 1;
            if tick == 2 { if let v = root[Visible] { v.shown = true; } }
            if tick == 3 { if let t = root[Transform3d] { t.position.x = 4; } }
            if tick == 4 { if let v = root[Visible] { v.shown = false; } }
        }
    "#;
    // Adding or removing the component relinks the tree at runtime.
    let removed = "system Edit after Toggle { if tick == 4 { root.remove(Visible); } }";
    for (extra, expected) in [
        (
            "",
            "0.0 1.0 0\n1.7 1.0 1\n1.7 1.0 1\n0.0 1.0 0\n0.0 1.0 0\n",
        ),
        (
            removed,
            "0.0 1.0 0\n1.7 1.0 1\n1.7 1.0 1\n1.7 1.0 1\n1.7 1.0 1\n",
        ),
    ] {
        let input = format!("{scene}{extra}");
        let output = engine_probe(&input, false, Optimization::O3, 5, |code| {
            code.replace(
                "/* probe */",
                r#"
                printf("%.1f %.1f %zu\n", 2 * eng_instance_bounds[0].radius,
                       2 * eng_instance_bounds[1].radius, eng_local_count);
"#,
            )
        });
        assert_eq!(success(output), expected.as_bytes());
    }
}

#[test]
fn text_places_one_instance_per_visible_glyph() {
    if !sdl_available() {
        return;
    }
    let input = r#"
        use engine;
        screen : Window { camera : Camera3d { position: {0, 0, 8} } }
        root : Spatial {
            sign : Text3d { value: "I é\nII" size: 2 color: #ff0000 }
        }
        mut tick = 0;
        system Edit {
            tick += 1;
            if tick == 2 { if let t = root[Transform3d] { t.position.x = 10; } }
            if tick == 3 { if let t = root.sign[Text3d] { t.value = "{tick}"; } }
            if tick == 4 { if let t = root.sign[Text3d] { t.value = ""; } }
        }
    "#;
    let output = engine_probe(input, false, Optimization::O3, 4, |code| {
        code.replace(
            "/* probe */",
            r#"
            float x = 0;
            for (size_t i = 0; i < eng_instance_count; ++i) x += eng_instance_bounds[i].x;
            printf("%zu %.0f %d\n", eng_instance_count, fabsf(roundf(x)),
                   eng_instance_count > 2 && eng_instance_bounds[0].y > eng_instance_bounds[2].y);
"#,
        )
    });
    assert_eq!(success(output), b"4 0 1\n4 40 1\n1 10 0\n0 0 0\n");
}

#[test]
fn billboards_face_the_first_view_through_their_parents() {
    if !sdl_available() {
        return;
    }
    let input = r#"
        use engine;
        screen : Window { camera : Camera3d { position: {5, 3, 0} look_at: {0, 0, 0} } }
        root : Spatial {
            rotation: {0, 90deg, 0}
            sign : Text3d { value: "I" Billboard }
            Text3d { value: "I" Billboard: {upright: false} }
        }
        for i in 0..100 { Cube { position: {i, 0, -20} } }
        mut tick = 0;
        system Check in PostUpdate {
            tick += 1;
            let sign = world_pose(root.sign).rotation * Vec3 {0, 0, 1};
            if tick > 1 { print("{sign.x > 0.999} {abs(sign.y) < 0.001}"); }
        }
        phase PostUpdate after Update
        system Turn { if tick == 2 { if let t = root[Transform3d] { t.rotation = rotation_y(1); } } }
    "#;
    let output = engine_probe(input, false, Optimization::O3, 4, |code| {
        code.replace("/* probe */", r#"printf("%zu\n", eng_instance_count);"#)
    });
    // Static cubes stay frozen. A turned parent is corrected before drawing.
    assert_eq!(success(output), b"2\ntrue true2\nfalse true2\ntrue true2\n");
}

#[test]
fn frozen_scene_loops_render_the_same_world_as_expanded_ones() {
    use super::instances;
    let scene = r#"
        use engine;
        screen : Window { camera : Camera3d {} }
        prefab Tree(const branches: u32 = 2) : Spatial {
            Cylinder { RenderLayers: {mask: 3} color: #66372c scale: {0.1, 2, 0.1} NoShadowCast Bloom: {color: #ffb74c, intensity: 0.62} }
            Spatial {
                rotation: {0, 30deg, 0}
                for i in 0..branches {
                    Cone { position: {i * 0.5, 1 + i, 0} rotation: {0, 0, i * 20deg} }
                }
            }
        }
        const gap: f32 = 3;
        for x in 0..3 {
            for z in 1..5 {
                _ : Tree(branches: 3) {
                    Transform3d: {
                        position: {x: -x * gap, y: x as f32 / z as f32, z: z * gap},
                        rotation: Quat {y: 1, w: 1},
                        scale: Vec3 {2, 2, 2}
                    }
                }
            }
        }
    "#;
    let input = source(scene);
    let mut hir = crate::lower_compact(&input).unwrap();
    assert_eq!(hir.instances[0].count, 12);
    let cells = instances::freeze(&mut hir).expect("unobserved instances are frozen");
    let [cells] = &cells[..] else {
        panic!("one root per instance")
    };
    fn value(expr: &crate::ir::SceneFloat, indices: &[u32]) -> f32 {
        use crate::ir::SceneExpr;
        use crate::syntax::ast::Binary;
        match &expr.expression {
            SceneExpr::Constant(value) => *value,
            SceneExpr::Index(axis, sign) => {
                let index = i64::from(indices[*axis]);
                (if *sign { -index } else { index }) as f32
            }
            SceneExpr::Negate(input) => -value(input, indices),
            SceneExpr::Binary(op, left, right) => {
                let left = value(left, indices);
                let right = value(right, indices);
                match op {
                    Binary::Add => left + right,
                    Binary::Subtract => left - right,
                    Binary::Multiply => left * right,
                    Binary::Divide => left / right,
                    _ => unreachable!(),
                }
            }
        }
    }

    let repeated = r#"use engine;
        screen : Window { camera : Camera3d {} }
        prefab A : Spatial { Cube {} Cone { position: {1,0,0} } }
        prefab B : Spatial { Cube {} Cone { position: {1,0,0} } }
        _ : A { position: {4,0,0} }
        _ : B { position: {8,0,0} }
    "#;
    let mut ordinary = crate::lower_compact(&source(repeated)).unwrap();
    let shared = instances::RenderPlan::new(instances::freeze(&mut ordinary).unwrap());
    assert_eq!(shared.templates.len(), 1);
    assert_eq!(shared.templates[0].len(), 2);
    assert_eq!(shared.sets.len(), 1);
    assert_eq!(
        shared.sets[0].columns[0].as_deref(),
        Some([4., 8.].as_slice())
    );

    let mut frozen = Vec::new();
    for row in 0..cells.count as usize {
        let mut remaining = row as u32;
        let mut indices = vec![0; cells.ranges.len()];
        for (index, &(start, end)) in indices.iter_mut().zip(&cells.ranges).rev() {
            *index = start + remaining % (end - start);
            remaining /= end - start;
        }
        let field = |axis: usize, base: f32| {
            if let Some(expr) = &cells.expressions[axis] {
                value(expr, &indices)
            } else {
                cells.columns[axis].as_ref().map_or(base, |c| c[row])
            }
        };
        let root = super::pose::Pose {
            position: std::array::from_fn(|i| field(i, cells.root.position[i])),
            rotation: std::array::from_fn(|i| field(i + 3, cells.root.rotation[i])),
            scale: std::array::from_fn(|i| field(i + 7, cells.root.scale[i])),
        };
        for leaf in &cells.leaves {
            let pose = root.compose(leaf.pose).unwrap();
            let [x, y, z] = pose.position;
            let [a, b, c, d] = pose.normalized().unwrap().rotation;
            let [sx, sy, sz] = pose.scale;
            let [x_scale, y_scale, z_scale] = pose.scale;
            let radial = x_scale.abs().max(z_scale.abs());
            let radius = match leaf.mesh {
                2 => 0.50003 * radial.max(y_scale.abs()),
                1 | 4 => 0.50003 * (radial * radial + y_scale * y_scale).sqrt(),
                _ => pose.scale.iter().map(|v| v * v).sum::<f32>().sqrt() * 0.5,
            };
            frozen.push(format!(
                "{} {} {x:.4} {y:.4} {z:.4} {radius:.4} {a:.4} {b:.4} {c:.4} {d:.4} {sx:.4} {sy:.4} {sz:.4} {:?} {} {:?} {:.4}",
                leaf.mesh,leaf.layers,leaf.color,leaf.casts as u8,leaf.bloom.color,leaf.bloom.intensity
            ));
        }
    }
    for line in &mut frozen {
        *line = line.replace("-0.0000", "0.0000");
    }
    frozen.sort();

    if !sdl_available() {
        return;
    }
    let output = success(engine_probe(scene, true, Optimization::O1, 1, |code| {
        code.replace(
        "eng_instance_bounds[eng_instance_count] = bounds;",
        r#"eng_instance_bounds[eng_instance_count] = bounds;
        printf("%d %llu %.4f %.4f %.4f %.4f %.4f %.4f %.4f %.4f %.4f %.4f %.4f [%d, %d, %d] %d [%d, %d, %d] %.4f\n",
            mesh, (unsigned long long)layers, pose.position.x, pose.position.y, pose.position.z,
            eng_instance_bounds[eng_instance_count].radius,
            item.rotation[0],item.rotation[1],item.rotation[2],item.rotation[3],
            s.x,s.y,s.z,color.r,color.g,color.b,casts,
            bloom.color.r,bloom.color.g,bloom.color.b,bloom.intensity);"#,
    )
    }));
    let mut expanded: Vec<_> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| line.replace("-0.0000", "0.0000"))
        .collect();
    expanded.sort();
    assert_eq!(frozen, expanded);
}

#[test]
fn prefab_shape_uses_only_selected_fields_and_indices() {
    let text = r#"
        struct Style(line: u32, x: f32)
        struct Position(x: f32)
        struct Route(line: u32)
        const STARTS = [Route {1}, Route {3}];
        prefab House(const style: Style) {
            Position: {style.x}
            if style.line == 3 {
                for j in 0..style.line { _ { Position: {j} } }
            }
        }
        for i in 0..9 {
            for start in STARTS {
                House(style: Style {start.line, i}) {}
            }
        }
    "#;
    let hir = crate::lower_compact(&source(text)).unwrap();
    let [set] = &hir.instances[..] else {
        panic!("expected one grid")
    };
    assert_eq!(set.count, 9);
    assert_eq!(set.declarations.len(), 5);
}

#[test]
fn prefab_shape_splits_keep_grid_order_and_local_edges() {
    let text = r#"
        struct Position(x: f32)
        struct Code(id: u32)
        prefab Tile(const n: u32) {
            Position: {n as f32}
            if n < 3 { _ { Code: {n} } }
        }
        for i in 0..8 {
            for j in 0..2 {
                Tile(n: i) {}
            }
        }
        system Visit { for p: Position { println(p.x); } }
    "#;
    let mut hir = crate::lower_compact(&source(text)).unwrap();
    let [a, b] = &hir.instances[..] else {
        panic!("expected two variants")
    };
    assert_eq!((a.count, b.count), (6, 10));
    assert_eq!((a.declarations.len(), b.declarations.len()), (2, 1));
    let scene = super::instances::freeze_selected(&mut hir).unwrap();
    let mut ecs = super::ecs::Module::new(&hir).unwrap();
    ecs.batches = scene.batches;
    let rows = ecs.rows().collect::<Vec<_>>();
    assert_eq!(rows.len(), 22);
    for pair in rows[..12].chunks_exact(2) {
        assert!(
            pair[1]
                .entries
                .clone()
                .any(|e| matches!(pair[1].entry(&hir,e).key,
            crate::ir::StaticKey::Pair(_, target) if target == pair[0].id))
        );
    }
}

#[test]
fn repeated_nested_handles_and_data_match_the_expanded_world() {
    let text = r#"
        struct Code(id: u32)
        struct Link(owners: [entity; 2])
        struct Data(link: Link)
        prefab Tile(const n: u32) {
            Code: {n}
            if n < 3 { _ { Data: {Link {[self, self]}} } }
            _ { Data: {Link {[self, self]}} }
        }
        for i in 0..6 { Tile(n: i) {} }
        system Visit {
            for d: Data {
                let owner = d.link.owners[1];
                if let code = owner[Code] { println(code.id); }
            }
        }
    "#;
    check(text, 1, 1, "0\n0\n1\n1\n2\n2\n3\n4\n5\n");
}

#[test]
fn inner_shape_keeps_an_independent_outer_range() {
    let text = r#"
        struct Position(x: f32)
        for x in 0..100 {
            for z in 0..4 {
                if z % 2 == 0 { _ { Position: {x} } }
            }
        }
    "#;
    let hir = crate::lower_compact(&source(text)).unwrap();
    let [set] = &hir.instances[..] else {
        panic!("expected one outer range")
    };
    assert_eq!(set.count, 100);
    assert_eq!(set.declarations.len(), 2);
}

#[test]
fn unused_prefab_arguments_preserve_late_diagnostics() {
    for text in [
        "prefab Tile(n: u8) {} for i in 254..257 { Tile(n: i) {} }",
        "prefab Tile(n: i32) {} for i in 0..4 { Tile(n: 1 / (2 - i)) {} }",
    ] {
        let input = source(text);
        let full = crate::lower(&input).err().unwrap();
        let compact = crate::lower_compact(&input).err().unwrap();
        assert_eq!(full[0].code, compact[0].code);
        assert_eq!(full[0].primary, compact[0].primary);
    }
}

#[test]
fn symbolic_positions_survive_individually_checked_indices() {
    let text = r#"
        struct Position(x: f32)
        struct Code(id: u32)
        prefab Tile(x: f32) { Position: {x} }
        for i in 0..8 { Tile(x: i * 2) { Code: {i % 3} } }
    "#;
    let hir = crate::lower_compact(&source(text)).unwrap();
    let set = &hir.instances[0];
    assert!(set.varying.iter().any(|v| v.expressions.len() == 1));
    assert!(
        set.varying
            .iter()
            .any(|v| v.columns == [vec![0, 1, 2, 0, 1, 2, 0, 1]])
    );
}

#[test]
fn scene_loops_expand_when_instances_need_their_own_entities() {
    use super::instances;
    let frozen = |text: &str| {
        let text = format!("use engine; screen : Window {{ camera : Camera3d {{}} }} {text}");
        let source = source(&text);
        let mut hir = crate::lower_compact(&source).unwrap();
        hir.instances.len() == 1 && instances::freeze(&mut hir).is_some()
    };
    let scene = "tag Mark() for i in 0..4 { _ : Cube { Mark position: {i, 0, 0} } }";
    assert!(frozen(scene));
    for (query, expected) in [
        ("for t: Transform3d, Mark { println(t.scale.x); }", false),
        ("for e: entity, Cylinder { println(1); }", true),
        ("for e: entity, !Window { println(1); }", false),
    ] {
        let system = format!("{scene} system Read {{ {query} }}");
        assert_eq!(frozen(&system), expected, "{query}");
    }
    for expanded in [
        // The shape depends on the instance.
        "for i in 1..4 { _ : Spatial { for j in 0..i { Cube {} } } }",
        // The root scale skews a rotated child differently in each axis.
        "for i in 1..4 { _ : Spatial { scale: {1, i, 1} Spatial { rotation: {0, 0, 1} Cube {} } } }",
        "for i in 0..4 { _ : Cube { color: Color {r: i as u8} } }",
    ] {
        assert!(!frozen(expanded), "{expanded}");
    }

    // A retained parent and its animated child keep distinct handles in
    // every copy. The sibling still uses the original symbolic domain.
    let mixed = r#"use engine;
        screen : Window { camera : Camera3d {} }
        tag Door()
        for i in 0..6 {
            _ : Spatial { position: {i * 10,0,0}
                Cube { position: {2,0,0} }
                Cube { Door Cone {} }
            }
        }
        system Animate { for &mut t: Transform3d, Door { t.position.x += 1; } }
    "#;
    let mut hir = crate::lower_compact(&source(mixed)).unwrap();
    let scene = instances::freeze_selected(&mut hir).unwrap();
    assert_eq!(scene.cells.len(), 1);
    assert_eq!(scene.cells[0].count, 6);
    assert_eq!(scene.cells[0].leaves.len(), 1);
    let mut ecs = super::ecs::Module::new(&hir).unwrap();
    ecs.batches = scene.batches;
    let rows = ecs.rows().collect::<Vec<_>>();
    assert_eq!(rows.len(), 2 + 6 * 3);
    for house in rows[2..].chunks_exact(3) {
        for pair in house.windows(2) {
            assert!(
                pair[1]
                    .entries
                    .clone()
                    .any(|e| matches!(pair[1].entry(&hir,e).key,
                crate::ir::StaticKey::Pair(_, target) if target == pair[0].id))
            );
        }
    }
    let all = format!("{mixed} system Visit {{ for t: Transform3d {{ println(t.position.x); }} }}");
    let mut hir = crate::lower_compact(&source(&all)).unwrap();
    assert!(
        instances::freeze_selected(&mut hir)
            .unwrap()
            .cells
            .is_empty()
    );

    // A failure in a later instance keeps its diagnostic.
    let text = "struct Cell(v: i32) for i in 0..4 { _ { Cell: {12 / (2 - i)} } }";
    let source = source(text);
    let codes = |result: Result<crate::ir::Hir, Vec<crate::source::Diagnostic>>| {
        let errors = result.err().unwrap();
        errors
            .iter()
            .map(|e| (e.code, e.primary.start))
            .collect::<Vec<_>>()
    };
    let expected = codes(crate::lower(&source));
    assert!(!expected.is_empty());
    assert_eq!(codes(crate::lower_compact(&source)), expected);
}

#[test]
fn indexed_placements_match_linear_visibility_after_motion() {
    if !sdl_available() {
        return;
    }
    let mut scene = String::from(
        r#"
        use engine;
        screen : Window { camera : Camera3d {} }
        tag Car()
        tag Wheel()
        query Entities()
        system Count in Startup { println(Entities.count); }
        prefab House : Spatial { Cube {} Cone { position: {1,0,0} } }
        for i in 0..137 {
            _ : Spatial { Car position: {i * 3, 0, -10}
                Spatial { position: {1,0,0}
                    for j in 0..20 { Cube { position: {0,j * 0.1,0} } }
                }
                Spatial { position: {2,0,0} Sphere { Wheel Cube { NoShadowCast } Cube { NoShadowCast } } }
            }
        }
        system Move {
            for &mut t: Transform3d, Wheel { t.position.y += 1; }
            for &mut t: Transform3d, Car { t.position.x -= 9; }
        }
    "#,
    );
    for i in 0..137 {
        writeln!(scene, "_ : House {{ position: {{{}, 0, -10}} }}", i * 2).unwrap();
    }
    let output = success(engine_probe(&scene, false, Optimization::O3, 4, |code| {
        code.replace("/* probe */",r#"
        static int tick;
        ++tick;
        if (!ENG_COMPACT || eng_scene.route_count != 274 || eng_scene.set_count != 3 || eng_instance_count != 137) eng_error("indexed visibility mismatch");
        if (eng_scene.leaf_count != 24 || !eng_scene.sets[0].caster_layers ||
            eng_scene.sets[1].caster_layers || eng_scene.sets[1].layers != 1)
            eng_error("rigid geometry or shadow mask mismatch");
        eng_prepare_tree();
        for (int x = -50; x < 500; x += 17) {
            const eng_frustum f = {.origin = {x,0,0}, .matrix = {1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1},
                .near = 0.1f, .far = 24, .side_x = 0.707107f, .side_y = 0.707107f,
                .limit_x = 0.707107f, .limit_y = 0.707107f};
            for (size_t s = 0; s < eng_scene.set_count; ++s) {
                eng_set set = eng_scene.sets[s];
                if (!set.base || set.count != 137) eng_error("indexed visibility mismatch");
                eng_retained_count = 0;
                eng_cell_cull a = {.frustum = &f, .set = &set, .focal = 400, .radius = 3}, b = a;
                eng_cull_cells(&a);
                size_t n = eng_retained_count;
                set.base = 0;
                eng_cull_cells(&b);
                if (eng_retained_count != n*2 || memcmp(a.counts,b.counts,sizeof a.counts)) eng_error("indexed visibility mismatch");
                for (size_t i = 0; i < n; ++i)
                    if (eng_retained_cells[i].slice != eng_retained_cells[n+i].slice ||
                        memcmp(&eng_retained_cells[i].pose,&eng_retained_cells[n+i].pose,sizeof(eng_pose))) eng_error("indexed visibility mismatch");
            }
            size_t next = 0;
            for (size_t i = 0; i < eng_instance_count; ++i) {
                if (!(i & 7) && i >= next) next = eng_next_block(&f,eng_tree,eng_base,i,eng_instance_count);
                const eng_bounds b = eng_instance_bounds[i];
                if (b.x != 3*(int)i + 2 - 9*tick || b.y != tick) eng_error("indexed visibility mismatch");
                if (i < next && eng_visible_depth(&f,b.x,b.y,b.z,b.radius) >= 0) eng_error("indexed visibility mismatch");
            }
        }

    "#)
    }));
    // Window, camera and 137 copies of a 26-entity car and a 3-entity house.
    assert_eq!(output, b"3975\n");
}

#[test]
fn billion_root_scenes_cull_only_local_poses() {
    if !sdl_available() {
        return;
    }

    for dimensions in 1..=3 {
        let bounds = [(1_000_000, 1_000_000_000), (1_000, 31_623), (100, 1_000)];
        let (small, large) = bounds[dimensions - 1];
        let loops = |size| {
            let mut scene = String::from(
                r#"
                use engine;
                screen : Window { camera : Camera3d {} }
                prefab Tower : Spatial {
                    Cube { scale: {0.5, 2, 0.5} }
                    Cone { position: {0, 2, 0} }
                }
                tag Mark()
                for i in 0..4 { _ { Mark } }
                system Immediate in Startup { for e: entity, Mark { println(1); } }
            "#,
            );
            let mut axes = ["0".to_string(), "0".to_string(), "0".to_string()];
            for axis in 0..dimensions {
                let name = ["z", "x", "y"][axis];
                scene.push_str(&format!("for {name} in 0..{size} {{"));
                axes[axis] = format!("{}({name} * 4)", if axis == 0 { "-" } else { "" });
            }
            let [z, x, y] = axes;
            let base = if dimensions == 1 { "Cube" } else { "Tower" };
            scene.push_str(&format!("{base} {{ position: {{{x}, {y}, {z}}} }}"));
            scene.push_str(&"}".repeat(dimensions));
            scene
        };
        let small_c = loops(small);
        let large_c = loops(large);
        assert!(
            unoptimized(&source(&small_c))
                .len()
                .abs_diff(unoptimized(&source(&large_c)).len())
                < 512
        );
        let run = |text: &str| {
            success(engine_probe(text, false, Optimization::O3, 1, |code| {
                code.replace(
                    "static eng_retained_cell *eng_retained_cells;",
                    "static uint32_t examined;\nstatic eng_retained_cell *eng_retained_cells;",
                )
                .replace(
                    "    if (!width) {",
                    "    if (!width) {\n        ++examined;",
                )
                .replace(
                    "/* probe */",
                    r#"
                    const eng_frustum frustum = {.matrix = {1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1},
                        .near = 0.1f, .far = 24,
                        .side_x = 0.707107f, .side_y = 0.707107f,
                        .limit_x = 0.707107f, .limit_y = 0.707107f};
                    eng_cell_cull cull = {.frustum = &frustum, .set = eng_scene.sets,
                        .focal = 400, .radius = 3};
                    eng_cull_cells(&cull);
                    uint64_t digest = 0;
                    for (size_t row = 0; row < eng_retained_count; ++row) {
                        uint32_t bits[3];
                        memcpy(bits, &eng_retained_cells[row].pose.position, sizeof(bits));
                        digest += ((uint64_t)bits[0] * 37 + bits[1]) * 31 + bits[2];
                    }
                    printf("%llu\n", (unsigned long long)digest);
                    printf("%u %zu\n", examined, eng_retained_count);

                "#,
                )
            }))
        };
        let small = run(&small_c);
        let large = run(&large_c);
        assert_eq!(small, large);
        let output = String::from_utf8(large).unwrap();
        let coverage = output
            .lines()
            .last()
            .unwrap()
            .split_ascii_whitespace()
            .map(|part| part.parse::<u32>().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(output.lines().filter(|line| *line == "1").count(), 4);
        assert!(coverage[1] > 0 && coverage[0] < 10_000, "{coverage:?}");
    }
}

#[test]
fn camera_canvas_projects_parented_targets_and_expires_bursts() {
    let source = r#"
        use ui;
        rig : Spatial {
            position: {3,0,0}
            cam : Camera3d {
                CameraCanvas: {width: 320, height: 180, layers: 0}
                CameraRoot {
                    marker : Node {
                        width: 8 height: 8
                        UiWorldAnchor: {camera: rig.cam, point: {3,0,-2}}
                    }
                }
            }
            target : Cube { position: {0,0,-2} }
        }
        screen : Window { (View, rig.cam): {x: 0.5, width: 0.5} }
        display : Cube { (CameraDisplay, rig.cam) position: {0,0,-5} }
        system Begin in Startup {
            emit SpawnParticleBurst(ParticleBurst {position: {0,0,-2}, count: 7, lifetime: 0.01});
            emit SpawnParticleBurst(ParticleBurst {position: {0,0,-2}, count: 4, lifetime: 1});
        }
        system Verify {
            let pose = world_pose(rig.target);
            let projected = project_to_view(screen, rig.cam, pose.position);
            println("{projected.position.x} {projected.position.y}");
        }
    "#;
    let output = engine_probe(source, false, Optimization::O1, 3, |code| {
        code.replace("/* probe */",r#"
            printf("%zu %zu %u %zu\n", eng_canvas_count, eng_panel_count, eng_live_particles, eng_burst_count);
        "#)
    });
    let text = String::from_utf8(success(output)).unwrap();
    assert!(text.contains("720 270"), "{text}");
    assert!(text.contains("1 1 4 1"), "{text}");
}

/// Frames between two steps show the motion between them. A jump, an entity
/// spawned by a step and a pose written every frame are shown at once.
#[test]
fn poses_of_a_cadence_glide_between_its_steps() {
    if !sdl_available() {
        return;
    }
    let source = r#"
        use engine;
        tag Slow()
        tag Jumping()
        tag Immediate()
        prefab Late : Cube { position: {0, 0, 7} Slow }
        screen : Window { camera : Camera3d {} }
        slow : Cube { position: {0, 0, 1} Slow
            child : Cube { position: {0.5, 1, 0} }
        }
        jumping : Cube { position: {0, 0, 3} Jumping }
        immediate : Cube { position: {0, 0, 5} Immediate }
        mut steps: i32 = 0;
        phase Step every 16ms after Update
        system Glide in Step for (t: Transform3d, Slow) { t.position.x += 4; }
        system Jump in Step for (t: Transform3d, Jumping) { t.position.x += 100; }
        system Spawn in Step {
            steps += 1;
            if steps == 2 { spawn Late {}; }
        }
        system Run for (t: Transform3d, Immediate) { t.position.x += 1; }
    "#;
    let output = success(engine_probe(source, false, Optimization::O1, 14, |code| {
        code.replace(
            "/* probe */",
            r#"
            for (uint32_t i = 0; i < eng_node_capacity; ++i) {
                const eng_pose p = eng_shown_pose(i);
                if (eng_nodes[i].motion && p.position.z > 0) printf("%g:%g ", p.position.z + p.position.y / 2, p.position.x);
            }
            printf("\n");
        "#,
        )
    }));
    let text = String::from_utf8(output).unwrap();
    let frames: Vec<_> = text.lines().map(str::trim).collect();
    // Steps end at frames 4, 8 and 12. The first one has no start to show.
    assert_eq!(
        frames[6..13],
        [
            "1:4 3:100 5:7 1.5:4.5",
            "1:4 3:200 5:8 1.5:4.5 7:0",
            "1:5 3:200 5:9 1.5:5.5 7:0",
            "1:6 3:200 5:10 1.5:6.5 7:0",
            "1:7 3:200 5:11 1.5:7.5 7:0",
            "1:8 3:300 5:12 1.5:8.5 7:0",
            "1:9 3:300 5:13 1.5:9.5 7:1",
        ]
    );
}
