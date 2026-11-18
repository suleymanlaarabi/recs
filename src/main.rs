use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::process::ExitCode;

use recs::source::{Diagnostic, FileId, MAX_SOURCE_BYTES, Source, Span, render_diagnostics};
use recs::{analyze, parse};

const USAGE: &str = "Usage: recs check <file> [--emit=ast|--emit=hir]";
const FILE: FileId = FileId(0);

fn main() -> ExitCode {
    let Some((path, emit)) = arguments() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match check(path, emit) {
        Ok(()) => ExitCode::SUCCESS,
        Err(()) => ExitCode::FAILURE,
    }
}

enum Emit {
    Ast,
    Hir,
}

fn arguments() -> Option<(OsString, Option<Emit>)> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != "check" {
        return None;
    }
    let path = args.next()?;
    if path.as_encoded_bytes().starts_with(b"--") || path.is_empty() {
        return None;
    }
    let emit = match args.next() {
        None => None,
        Some(flag) if flag == "--emit=ast" => Some(Emit::Ast),
        Some(flag) if flag == "--emit=hir" => Some(Emit::Hir),
        _ => return None,
    };
    args.next().is_none().then_some((path, emit))
}

fn check(path: OsString, emit: Option<Emit>) -> Result<(), ()> {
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
    let ast = parse(&source).map_err(|diagnostics| report(&source, &diagnostics))?;
    if matches!(emit, Some(Emit::Ast)) {
        return dump("AST", |out| ast.dump(out, &source));
    }
    let hir = analyze(&source, &ast).map_err(|diagnostics| report(&source, &diagnostics))?;
    if matches!(emit, Some(Emit::Hir)) {
        dump("HIR", |out| hir.dump(out, &source))?;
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
