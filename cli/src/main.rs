mod persist_cli;
use std::ffi::OsString;
use std::io::{self, BufWriter, Write};
use std::num::NonZeroU32;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitCode;

use recs::native::{self, Artifact, CompileError, Diagnostics, Optimization, Target};

use recs::source::{Diagnostic, FileId, Program, Source, render_diagnostics};
use recs::{lower_compact, parse_compact};

const USAGE: &str = "Usage: recs persist inspect|freeze|validate <file>\n       recs save list|inspect|validate|export|diff [slots] [--profile ID] [--game FILE]\n       recs check <file> [--emit=ast|--emit=hir|--emit=meshes]\n       recs mesh <file> ['Name(argument: value)'] [-o sheet.png]\n       recs build <file> [-o PATH] [--target=web] [--emit=llvm-ir|obj] [-O0|-O1|-O3] [--max-catch-up N] [--max-transition-waves N] [--explain PATH]\n       recs run <file> [-O0|-O1|-O3] [--max-catch-up N] [--max-transition-waves N] [--ticks N] [--tick-period D] [--report-lag] [--profile PATH] [--state NAMES] [--inspect] [--ticks N --input SCRIPT] [--ticks N --screenshot PNG]";
const FILE: FileId = FileId(0);
const RUNTIME: native::Runtime = native::Runtime {
    bitcode: native::Archives {
        core: recs_runtime::CORE,
        audio: recs_runtime::AUDIO,
        engine: recs_runtime::ENGINE,
    },
    native: native::Archives {
        core: recs_runtime::NATIVE_CORE,
        audio: recs_runtime::NATIVE_AUDIO,
        engine: recs_runtime::NATIVE_ENGINE,
    },
    hot: recs_runtime::HOT_ENGINE,
    web: native::WebRuntime {
        bitcode: recs_runtime::WEB_CORE,
        native: recs_runtime::WEB_NATIVE_CORE,
    },
};

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> ExitCode {
    if let Some(result) = persist_cli::dispatch() {
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("recs: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let Some((path, action)) = arguments(std::env::args_os().skip(1)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match compile(path, action) {
        Ok(code) => ExitCode::from(code),
        Err(()) => ExitCode::FAILURE,
    }
}

enum Emit {
    Ast,
    Hir,
    Meshes,
}

enum Action {
    Check(Option<Emit>),
    Mesh {
        name: Option<OsString>,
        sheet: Option<OsString>,
    },
    Build {
        destination: Option<OsString>,
        artifact: Artifact,
        target: Target,
        optimization: Optimization,
        max_catch_up: Option<NonZeroU32>,
        max_transition_waves: Option<NonZeroU32>,
        run: Option<Vec<OsString>>,
        report: Option<OsString>,
        state: Option<OsString>,
        inspect: bool,
    },
}

fn arguments(mut args: impl Iterator<Item = OsString>) -> Option<(OsString, Action)> {
    let command = args.next()?;
    let path = args.next()?;
    if path.as_encoded_bytes().starts_with(b"--") || path.is_empty() {
        return None;
    }
    let action = match command.to_str()? {
        "check" => {
            let emit = match args.next() {
                None => None,
                Some(flag) if flag == "--emit=ast" => Some(Emit::Ast),
                Some(flag) if flag == "--emit=hir" => Some(Emit::Hir),
                Some(flag) if flag == "--emit=meshes" => Some(Emit::Meshes),
                _ => return None,
            };
            if args.next().is_some() {
                return None;
            }
            Action::Check(emit)
        }
        "mesh" => {
            let (mut name, mut sheet) = (None, None);
            while let Some(arg) = args.next() {
                if arg == "-o" && sheet.is_none() {
                    sheet = Some(args.next()?);
                } else if name.is_none() && !arg.as_encoded_bytes().starts_with(b"-") {
                    name = Some(arg);
                } else {
                    return None;
                }
            }
            Action::Mesh { name, sheet }
        }
        mode @ ("build" | "run") => {
            let run = mode == "run";
            let mut runtime_args = Vec::new();
            let mut ticks = false;
            let mut period = false;
            let mut report_lag = false;
            let mut max_catch_up = None;
            let mut max_transition_waves = None;
            let mut destination = None;
            let mut report = None;
            let mut state = None;
            let mut inspect = false;
            let mut screenshot = false;
            let mut input = false;
            let mut artifact = None;
            let mut target = None;
            let mut optimization = None;
            while let Some(flag) = args.next() {
                match flag.to_str()? {
                    "-o" if !run && destination.is_none() => {
                        let output = args.next()?;
                        if output.is_empty() || output.as_encoded_bytes().starts_with(b"-") {
                            return None;
                        }
                        destination = Some(output);
                    }
                    mode @ ("--profile" | "--explain")
                        if report.is_none() && (mode == "--profile") == run =>
                    {
                        let output = args.next()?;
                        if output.is_empty() || output.as_encoded_bytes().starts_with(b"-") {
                            return None;
                        }
                        report = Some(output);
                    }
                    "--emit=llvm-ir" if !run && artifact.is_none() => {
                        artifact = Some(Artifact::LlvmIr)
                    }
                    "--emit=obj" if !run && artifact.is_none() => artifact = Some(Artifact::Object),
                    "--target=web" if !run && target.is_none() => target = Some(Target::Web),
                    "-O0" if optimization.is_none() => optimization = Some(Optimization::O0),
                    "-O1" if optimization.is_none() => optimization = Some(Optimization::O1),
                    "-O3" if optimization.is_none() => optimization = Some(Optimization::O3),
                    "--max-catch-up" if max_catch_up.is_none() => {
                        max_catch_up = Some(positive_limit(args.next()?)?);
                    }
                    "--max-transition-waves" if max_transition_waves.is_none() => {
                        max_transition_waves = Some(positive_limit(args.next()?)?);
                    }
                    "--report-lag" if run && !report_lag => {
                        report_lag = true;
                        runtime_args.push(flag);
                    }
                    "--ticks" if run && !ticks => {
                        ticks = true;
                        runtime_args.push(flag);
                        runtime_args.push(args.next()?);
                    }
                    "--inspect" if run && !inspect => inspect = true,
                    "--state" if run && state.is_none() => state = Some(args.next()?),
                    "--screenshot" if run && !screenshot => {
                        screenshot = true;
                        runtime_args.push(flag);
                        runtime_args.push(args.next()?);
                    }
                    "--input" if run && !input => {
                        input = true;
                        runtime_args.push(flag);
                        runtime_args.push(args.next()?);
                    }
                    "--tick-period" if run && !period => {
                        period = true;
                        runtime_args.push(flag);
                        runtime_args.push(args.next()?);
                    }
                    _ => return None,
                }
            }
            if (screenshot || input) && !ticks {
                return None;
            }
            Action::Build {
                destination,
                artifact: artifact.unwrap_or_default(),
                target: target.unwrap_or_default(),
                optimization: optimization.unwrap_or(Optimization::O3),
                max_catch_up,
                max_transition_waves,
                run: run.then_some(runtime_args),
                report,
                state,
                inspect,
            }
        }
        _ => return None,
    };
    Some((path, action))
}

fn positive_limit(value: OsString) -> Option<NonZeroU32> {
    let value = value.to_str()?;
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn compile(path: OsString, action: Action) -> Result<u8, ()> {
    let runner = matches!(
        action,
        Action::Build { run: Some(_), .. } | Action::Mesh { sheet: Some(_), .. }
    )
        .then(|| native::Runner::start(RUNTIME))
        .transpose()
        .map_err(|error| eprintln!("{error}"))?;
    let mut program = Program::load(&path).map_err(|error| eprintln!("{error}"))?;
    if let Action::Build { inspect: true, .. } = &action {
        recs::inspect::panel(&mut program).map_err(|error| eprintln!("{error}"))?;
    }
    if let Action::Build {
        state: Some(names), ..
    } = &action
    {
        recs::inspect::print_state(&mut program, &names.to_string_lossy())
            .map_err(|error| eprintln!("{error}"))?;
    }
    if let Action::Mesh { name, sheet } = action {
        let name = name.as_ref().map(|name| name.to_string_lossy());
        let (text, stage) =
            recs::inspect::meshes(&program, Path::new(&path), name.as_deref(), sheet.is_some())
                .map_err(|error| eprintln!("{error}"))?;
        print!("{text}");
        let (Some(stage), Some(sheet), Some(runner)) = (stage, sheet, runner) else {
            return Ok(0);
        };
        let source = stage.source(FILE);
        let unit = native::compile_with_diagnostics(
            &source,
            Target::Linux,
            None,
            None,
            Artifact::Executable,
            Optimization::O1,
            Diagnostics::None,
        )
        .map_err(|error| failure(&source, error))?;
        let status = runner
            .run(unit, &["--ticks".into(), "2".into(), "--screenshot".into(), sheet], None)
            .map_err(|error| eprintln!("{error}"))?;
        return if status.success() { Ok(0) } else { Err(()) };
    }
    let source = program.source(FILE);
    match action {
        Action::Mesh { .. } => unreachable!("handled above"),
        Action::Check(emit) => check(&source, emit).map(|()| 0),
        Action::Build {
            destination,
            artifact,
            target,
            optimization,
            max_catch_up,
            max_transition_waves,
            run,
            report: report_path,
            state: _,
            inspect: _,
        } => {
            let input = Path::new(&path);
            let diagnostic = |error| failure(&source, error);
            let destination = run
                .is_none()
                .then(|| destination.map_or_else(|| artifact.destination(input, target), Into::into));
            let report = report_path
                .map(|path| {
                    native::Report::new(program.paths(), Path::new(&path), destination.as_deref())
                })
                .transpose()
                .map_err(|error| eprintln!("{error}"))?;
            if let (Some(runner), Some(arguments)) = (runner, run) {
                let unit = native::compile_with_diagnostics(
                    &source,
                    target,
                    max_catch_up,
                    max_transition_waves,
                    Artifact::Executable,
                    optimization,
                    if report.is_some() {
                        Diagnostics::Profile
                    } else {
                        Diagnostics::None
                    },
                )
                .map_err(diagnostic)?;
                self::report(&source, unit.warnings());
                let status = runner
                    .run(
                        unit,
                        &arguments,
                        report.as_ref().map(native::Report::path).as_deref(),
                    )
                    .map_err(|error| eprintln!("{error}"))?;
                if status.success()
                    && let Some(report) = report
                {
                    report.publish().map_err(|error| eprintln!("{error}"))?;
                }
                Ok(status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8)
            } else {
                let destination = destination.unwrap();
                let unit = native::compile_with_diagnostics(
                    &source,
                    target,
                    max_catch_up,
                    max_transition_waves,
                    artifact,
                    optimization,
                    if report.is_some() {
                        Diagnostics::Explain
                    } else {
                        Diagnostics::None
                    },
                )
                .map_err(diagnostic)?;
                self::report(&source, unit.warnings());
                if let Some(report) = report {
                    let explanation = native::publish_explained_unit(
                        program.paths(),
                        &destination,
                        unit,
                        &RUNTIME,
                    )
                    .map_err(|error| eprintln!("{error}"))?;
                    std::fs::write(report.path(), explanation)
                        .map_err(|error| eprintln!("cannot write explain report: {error}"))?;
                    report.publish().map_err(|error| eprintln!("{error}"))?;
                } else {
                    native::publish_unit(program.paths(), &destination, unit, &RUNTIME)
                        .map_err(|error| eprintln!("{error}"))?;
                }
                Ok(0)
            }
        }
    }
}

fn check(source: &Source<'_>, emit: Option<Emit>) -> Result<(), ()> {
    if matches!(emit, Some(Emit::Ast)) {
        let ast = parse_compact(source).map_err(|diagnostics| report(source, &diagnostics))?;
        return dump("AST", |out| ast.dump(out, source));
    }
    if matches!(emit, Some(Emit::Meshes)) {
        let text = recs::inspect::triangles(source).map_err(|error| eprint!("{error}"))?;
        return dump("meshes", |out| out.write_all(text.as_bytes()));
    }
    let hir = lower_compact(source).map_err(|diagnostics| report(source, &diagnostics))?;
    report(source, &hir.warnings);
    if matches!(emit, Some(Emit::Hir)) {
        dump("HIR", |out| hir.dump(out, source))?;
    }
    Ok(())
}

fn dump(
    name: &str,
    write: impl FnOnce(&mut BufWriter<io::StdoutLock<'_>>) -> io::Result<()>,
) -> Result<(), ()> {
    let mut out = BufWriter::new(io::stdout().lock());
    write(&mut out)
        .and_then(|()| out.flush())
        .map_err(|error| eprintln!("error[E005] — cannot write the {name}: {error}"))
}

fn failure(source: &Source<'_>, error: CompileError) {
    match error {
        CompileError::Frontend(diagnostics) | CompileError::Unsupported(diagnostics) => {
            report(source, &diagnostics)
        }
        CompileError::Defect(error) => eprintln!("error[N010] — native compiler defect: {error}"),
    }
}

fn report(source: &Source<'_>, diagnostics: &[Diagnostic]) {
    let mut output = String::new();
    let _ = render_diagnostics(&mut output, source, diagnostics);
    eprint!("{output}");
}
