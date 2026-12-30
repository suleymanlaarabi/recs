//! The `recs-lsp` command.
fn main() -> std::process::ExitCode {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("recs-lsp {}", env!("CARGO_PKG_VERSION"));
        return std::process::ExitCode::SUCCESS;
    }
    let run = if std::env::args().nth(1).as_deref() == Some("--check") {
        recs_lsp::server::check
    } else {
        recs_lsp::server::run
    };
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("recs-lsp: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
