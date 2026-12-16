use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::num::NonZeroU32;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitCode;

use recs::native::{self, Artifact, CompileError, Optimization};

use recs::source::{Diagnostic, FileId, MAX_SOURCE_BYTES, Source, Span, render_diagnostics};
use recs::{analyze, parse};

const USAGE: &str = "Usage: recs check <file> [--emit=ast|--emit=hir]\n       recs build <file> [-o PATH] [--emit=c|obj] [-O0|-O1|-O3] [--max-catch-up N] [--max-transition-waves N]\n       recs run <file> [-O0|-O1|-O3] [--max-catch-up N] [--max-transition-waves N] [--ticks N] [--tick-period D] [--report-lag]";
const FILE: FileId = FileId(0);

fn main() -> ExitCode {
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
}

enum Action {
    Check(Option<Emit>),
    Build {
        destination: Option<OsString>,
        artifact: Artifact,
        optimization: Optimization,
        max_catch_up: Option<NonZeroU32>,
        max_transition_waves: Option<NonZeroU32>,
        run: Option<Vec<OsString>>,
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
                _ => return None,
            };
            if args.next().is_some() {
                return None;
            }
            Action::Check(emit)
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
            let mut artifact = None;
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
                    "--emit=c" if !run && artifact.is_none() => artifact = Some(Artifact::C),
                    "--emit=obj" if !run && artifact.is_none() => artifact = Some(Artifact::Object),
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
                    "--tick-period" if run && !period => {
                        period = true;
                        runtime_args.push(flag);
                        runtime_args.push(args.next()?);
                    }
                    _ => return None,
                }
            }
            Action::Build {
                destination,
                artifact: artifact.unwrap_or_default(),
                optimization: optimization.unwrap_or(if run {
                    Optimization::O1
                } else {
                    Optimization::O3
                }),
                max_catch_up,
                max_transition_waves,
                run: run.then_some(runtime_args),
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
    let runner = matches!(action, Action::Build { run: Some(_), .. })
        .then(native::Runner::start)
        .transpose()
        .map_err(|error| eprintln!("{error}"))?;
    let name = path.to_string_lossy();
    let bytes = read_source(&path).map_err(|error| {
        if error.kind() == io::ErrorKind::FileTooLarge {
            report_size(&name);
        } else {
            eprintln!("error[E003] — cannot read {name}: {error}");
        }
    })?;
    if bytes.len() > MAX_SOURCE_BYTES {
        report_size(&name);
        return Err(());
    }
    let text = String::from_utf8(bytes).map_err(|error| {
        let offset = error.utf8_error().valid_up_to();
        let prefix = std::str::from_utf8(&error.as_bytes()[..offset]).unwrap();
        let diagnostic = Diagnostic::new(
            "E004",
            Span {
                file: FILE,
                start: offset as u32,
                end: offset as u32,
            },
            "source contains invalid UTF-8",
        )
        .help("save the file as UTF-8");
        if let Ok(source) = Source::new(FILE, &name, prefix) {
            report(&source, &[diagnostic]);
        }
    })?;
    let source = Source::new(FILE, &name, &text).map_err(|_| report_size(&name))?;
    match action {
        Action::Check(emit) => check(&source, emit).map(|()| 0),
        Action::Build {
            destination,
            artifact,
            optimization,
            max_catch_up,
            max_transition_waves,
            run,
        } => {
            let input = Path::new(&path);
            let unit = native::compile_with_limits(&source, max_catch_up, max_transition_waves)
                .map_err(|error| match error {
                    CompileError::Frontend(diagnostics)
                    | CompileError::Unsupported(diagnostics) => report(&source, &diagnostics),
                    CompileError::Defect(error) => {
                        eprintln!("error[N010] — native compiler defect: {error}")
                    }
                })?;
            if let (Some(runner), Some(arguments)) = (runner, run) {
                let status = runner
                    .run(optimization, &unit, &arguments)
                    .map_err(|error| eprintln!("{error}"))?;
                Ok(status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8)
            } else {
                let destination =
                    destination.map_or_else(|| artifact.destination(input), Into::into);
                native::publish(input, &destination, artifact, optimization, &unit.source)
                    .map_err(|error| eprintln!("{error}"))?;
                Ok(0)
            }
        }
    }
}

fn check(source: &Source<'_>, emit: Option<Emit>) -> Result<(), ()> {
    if emit.is_none() {
        return recs::lower_compact(source)
            .map(drop)
            .map_err(|diagnostics| report(source, &diagnostics));
    }
    let ast = parse(source).map_err(|diagnostics| report(source, &diagnostics))?;
    if matches!(emit, Some(Emit::Ast)) {
        return dump("AST", |out| ast.dump(out, source));
    }
    let hir = analyze(source, &ast).map_err(|diagnostics| report(source, &diagnostics))?;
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

fn read_source(path: &OsString) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    if length > MAX_SOURCE_BYTES as u64 {
        // Use the same error for large regular files and sources that grow as they are read.
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            "source file exceeds 4 GiB minus one byte",
        ));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length as usize)
        .map_err(io::Error::other)?;
    Read::by_ref(&mut file)
        .take(MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn report(source: &Source<'_>, diagnostics: &[Diagnostic]) {
    let mut output = String::new();
    let _ = render_diagnostics(&mut output, source, diagnostics);
    eprint!("{output}");
}

fn report_size(name: &str) {
    eprintln!("error[E001] — {name}: source file exceeds 4 GiB minus one byte");
}
