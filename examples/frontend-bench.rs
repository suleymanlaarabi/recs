//! Run each workload in its own process so peak RSS is comparable.
use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use recs::profile::{self, Stage};
use recs::source::{FileId, Source, render_diagnostics};

struct Allocator;

static COUNT: AtomicBool = AtomicBool::new(false);
static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

fn allocation(ptr: *mut u8, bytes: usize) -> *mut u8 {
    if COUNT.load(Relaxed) && !ptr.is_null() {
        ALLOCATIONS.fetch_add(1, Relaxed);
        BYTES.fetch_add(bytes as u64, Relaxed);
    }
    ptr
}

// SAFETY: All pointers and layouts go directly to the system allocator.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        allocation(unsafe { System.alloc(layout) }, layout.size())
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        allocation(unsafe { System.alloc_zeroed(layout) }, layout.size())
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        allocation(unsafe { System.realloc(ptr, layout, size) }, size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

#[derive(Clone, Copy, Default)]
struct Sample {
    time: Duration,
    allocations: u64,
    bytes: u64,
}

impl Sample {
    fn since(start: Instant) -> Self {
        Self {
            time: start.elapsed(),
            allocations: ALLOCATIONS.swap(0, Relaxed),
            bytes: BYTES.swap(0, Relaxed),
        }
    }
}

fn measure<T>(samples: &mut Vec<Sample>, stage: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = black_box(stage());
    samples.push(Sample::since(start));
    value
}

fn workload(mode: &str, count: usize) -> String {
    let mut text = String::new();
    match mode {
        "main" => return include_str!("../main.ecs").into(),
        "independent" => {
            for i in 0..count {
                writeln!(text, "system S{i} {{}}").unwrap();
            }
        }
        "constants" => {
            for i in 0..count - 1 {
                writeln!(text, "const C{i} = C{} + 1;", i + 1).unwrap();
            }
            writeln!(text, "const C{} = 0;", count - 1).unwrap();
        }
        "world" => {
            text.push_str("relation Parent() exclusive acyclic\nstruct Data(x: i32 = 0)\nprefab Base { Data }\n");
            for i in 0..count - 1 {
                writeln!(text, "E{i}: Base {{ (Parent, E{}) }}", i + 1).unwrap();
            }
            writeln!(text, "E{}: Base {{}}", count - 1).unwrap();
        }
        "recursive" => {
            text.push_str("const seed = 1;\n");
            for first in (0..count).step_by(16) {
                let end = (first + 16).min(count);
                for i in first..end {
                    let next = if i + 1 == end { first } else { i + 1 };
                    writeln!(text, "fn F{i}(flag: bool) -> i32 {{ if flag {{ return seed; }} return F{next}(flag); }}").unwrap();
                }
            }
        }
        "branches" => {
            text.push_str("fn Branch(flag: bool) { mut x = 0;\n");
            for _ in 0..count {
                text.push_str("if flag { x += 1; } else { x = x - 1; }\n");
            }
            text.push_str("}\n");
        }
        "queries" => {
            text.push_str("struct Data(x: i32, y: i32)\ntag Physics()\n");
            for i in 0..count {
                let field = if i % 2 == 0 { "x" } else { "y" };
                writeln!(
                    text,
                    "tag T{i}()\nsystem S{i} {{ for d: Data, Physics, T{i} {{ d.{field}; }} }}"
                )
                .unwrap();
            }
        }
        "fields" => {
            text.push_str("struct Data(\n");
            for i in 0..count {
                writeln!(text, "f{i}: i32 = 0,").unwrap();
            }
            text.push_str(")\nmut g = Data {};\n");
            for i in 0..count {
                writeln!(text, "system S{i} {{ g.f{i} = 1; }}").unwrap();
            }
        }
        "conflicts" | "ordered" => {
            for i in 0..count {
                let bucket = i / 16;
                if i % 16 == 0 {
                    writeln!(text, "mut G{bucket} = 0;").unwrap();
                }
                if mode == "ordered" && i % 16 != 0 {
                    writeln!(text, "system S{i} after S{} {{ G{bucket} = {i}; }}", i - 1).unwrap();
                } else {
                    writeln!(text, "system S{i} {{ G{bucket} = {i}; }}").unwrap();
                }
            }
        }
        "diagnostics" => {
            for i in 0..count {
                writeln!(text, "const C{i}: i8 = 128; // Ω").unwrap();
            }
        }
        _ => panic!("unknown workload {mode}"),
    }
    text
}

fn print_samples(name: &str, mut runs: Vec<Sample>, counted: Sample) {
    if runs.is_empty() {
        return;
    }
    runs.sort_unstable_by_key(|sample| sample.time);
    let median = runs[runs.len() / 2].time.as_nanos();
    println!(
        "{name:12} {median:12} {:12} {:12} {:12} {:14}",
        runs[0].time.as_nanos(),
        runs.last().unwrap().time.as_nanos(),
        counted.allocations,
        counted.bytes,
    );
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode, count, ..] = args.as_slice() else {
        panic!("usage: frontend-bench MODE COUNT [--write PATH]");
    };
    let count: usize = count.parse().expect("positive workload size");
    assert!(count > 0);
    let text = workload(mode, count);
    if let [_, _, flag, path] = args.as_slice() {
        assert_eq!(flag, "--write");
        fs::write(path, text).unwrap();
        return;
    }
    assert_eq!(args.len(), 2);

    let expected_failure =
        matches!(mode.as_str(), "diagnostics" | "conflicts") && (mode != "conflicts" || count > 1);
    let path = std::env::temp_dir().join(format!("recs-bench-{}.ecs", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    std::io::Write::write_all(&mut file, text.as_bytes()).unwrap();
    drop(file);
    let mut loading = Vec::with_capacity(12);
    let mut lexing = Vec::with_capacity(12);
    let mut parsing = Vec::with_capacity(12);
    let mut syntax = Vec::with_capacity(12);
    let mut semantic = Vec::with_capacity(12);
    let mut types = Vec::with_capacity(12);
    let mut constants = Vec::with_capacity(12);
    let mut analysis = Vec::with_capacity(12);
    let mut verifier = Vec::with_capacity(12);
    let mut rendering = Vec::with_capacity(12);
    let mut tokens = 0;
    let mut work = None;
    let mut sizes = None;

    // Two warmups, nine timings, then a separate allocation run.
    for run in 0..12 {
        COUNT.store(run == 11, Relaxed);
        let input = measure(&mut loading, || fs::read_to_string(&path).unwrap());
        let source = Source::new(FileId(0), "bench", &input).unwrap();
        let buffered = measure(&mut lexing, || profile::tokenize(&source).unwrap());
        tokens = buffered.token_count();
        let replay = measure(&mut parsing, || buffered.parse().unwrap());
        drop(replay);
        drop(buffered);
        let ast = measure(&mut syntax, || recs::parse(&source).unwrap());
        let mut stage_start = Instant::now();
        let semantic_start = stage_start;
        let mut totals = Sample::default();
        let (result, counters) = profile::analyze(&source, &ast, |stage| {
            let now = Instant::now();
            let sample = Sample::since(stage_start);
            stage_start = now;
            totals.allocations += sample.allocations;
            totals.bytes += sample.bytes;
            match stage {
                Stage::Types => types.push(sample),
                Stage::Constants => constants.push(sample),
                Stage::Analysis => analysis.push(sample),
                Stage::Verify => verifier.push(sample),
            }
        });
        let remainder = Sample::since(semantic_start);
        totals.time = remainder.time;
        totals.allocations += remainder.allocations;
        totals.bytes += remainder.bytes;
        semantic.push(totals);
        work = Some(counters);
        match result {
            Ok(hir) => {
                assert!(!expected_failure);
                sizes = Some([
                    hir.declarations.len(),
                    hir.values.len(),
                    hir.flows.len(),
                    hir.locals.len(),
                    hir.queries.len(),
                    hir.constants.len(),
                    hir.analysis.effects.len(),
                    hir.analysis.accesses.len(),
                    hir.analysis.effect_lists.len(),
                ]);
                black_box(hir);
            }
            Err(diags) => {
                assert!(
                    expected_failure && diags.iter().all(|d| d.code != "I001"),
                    "{diags:?}"
                );
                measure(&mut rendering, || {
                    let mut output = String::new();
                    render_diagnostics(&mut output, &source, &diags).unwrap();
                    output
                });
            }
        }
        COUNT.store(false, Relaxed);
    }

    fs::remove_file(path).unwrap();
    println!(
        "{mode} count={count} source_bytes={} tokens={tokens}",
        text.len()
    );
    println!(
        "{:12} {:>12} {:>12} {:>12} {:>12} {:>14}",
        "stage", "median_ns", "min_ns", "max_ns", "allocations", "allocated_B"
    );
    let mut syntax_times: Vec<_> = syntax[2..11].iter().map(|sample| sample.time).collect();
    syntax_times.sort_unstable();
    for (name, mut samples) in [
        ("load", loading),
        ("lex+buffer", lexing),
        ("parse replay", parsing),
        ("syntax", syntax),
        ("types", types),
        ("constants", constants),
        ("analysis", analysis),
        ("verify", verifier),
        ("semantic", semantic),
        ("render", rendering),
    ] {
        if let Some(counted) = samples.pop() {
            print_samples(name, samples.split_off(2), counted);
        }
    }
    println!(
        "syntax median throughput {:.1} MB/s, {:.1} Mtokens/s",
        text.len() as f64 / syntax_times[4].as_secs_f64() / 1e6,
        tokens as f64 / syntax_times[4].as_secs_f64() / 1e6
    );
    let work = work.unwrap();
    println!(
        "work flow_nodes={} flow_edges={} call_edges={} summary_updates={} conflict_candidates={} order_nodes={} order_edges={}",
        work.flow_nodes,
        work.flow_edges,
        work.call_edges,
        work.summary_updates,
        work.conflict_candidates,
        work.order_nodes,
        work.order_edges
    );
    if let Some(
        [
            declarations,
            values,
            flows,
            locals,
            queries,
            constants,
            effects,
            accesses,
            effect_refs,
        ],
    ) = sizes
    {
        println!(
            "tables declarations={declarations} values={values} flows={flows} locals={locals} queries={queries} constants={constants} effects={effects} accesses={accesses} effect_refs={effect_refs}"
        );
    }
    if let Ok(status) = fs::read_to_string("/proc/self/status")
        && let Some(peak) = status.lines().find(|line| line.starts_with("VmHWM:"))
    {
        println!("{peak}");
    }
}
