//! The `forge` command: opens the app or runs one of its tools from a terminal.
use forge::auth::{Auth, Endpoints, open_browser, state_folder};
use forge::model::{Client, Failure, Live, Model};
use forge::session::{Command, Connect, Event, Session};
use forge::trace;
use serde_json::json;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

const USAGE: &str = "Usage: forge [GAME]                        open the app
       forge new GAME                      create a game
       forge chat GAME                     work on a game in the terminal
       forge do GAME \"request\" [--json]    one request, without questions
       forge trace GAME [N | --json]       where the time of a request went: the last, or the Nth from the end
       forge replay GAME [N]               the same request again with its recorded answers, without the model
       forge bench [CASE...] [--runs N] [--against results.json]
                                           measure the cases of agent/bench with the real model
       forge draw \"a sheet\" FILE.png     one picture with the plan of ChatGPT
       forge account [NAME]                the accounts of this computer, or use another one
       forge login | logout                the ChatGPT account of Forge. Codex keeps its own";

fn auth() -> Auth {
    Auth::new(state_folder(), Endpoints::default())
}

fn connect() -> Connect {
    Box::new(|stop, ear| Ok(Box::new(Client::connect(auth(), stop, ear)?) as Box<dyn Model>))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(|arg| &**arg).collect();
    let result = match args[..] {
        ["login"] => login(),
        ["account"] => accounts(),
        ["account", name] => account(name),
        ["logout"] => logout(),
        ["new", game] => forge::game::create(Path::new(game), &title(game)),
        ["chat", game] => chat(Path::new(game)),
        ["do", game, request] => once(Path::new(game), request, false),
        ["do", game, request, "--json"] | ["do", game, "--json", request] => {
            once(Path::new(game), request, true)
        }
        ["trace", game] => show_trace(Path::new(game), "1"),
        ["trace", game, "--json"] => costs(Path::new(game)),
        ["trace", game, number] => show_trace(Path::new(game), number),
        ["replay", game] => replay(Path::new(game), "1"),
        ["replay", game, number] => replay(Path::new(game), number),
        ["draw", sentence, file] => draw(sentence, Path::new(file)),
        ["bench", ref rest @ ..] => bench(rest),
        [] => forge::app::run(None),
        [game] if !game.starts_with('-') => forge::app::run(Some(Path::new(game))),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            if !why.is_empty() {
                eprintln!("{why}");
            }
            ExitCode::FAILURE
        }
    }
}

fn title(game: &str) -> String {
    Path::new(game)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn login() -> Result<(), String> {
    let show = |url: &str| {
        println!(
            "Sign in with ChatGPT in your browser. If it does not open, use this address:\n{url}"
        );
        open_browser(url);
    };
    let stop = AtomicBool::new(false);
    auth().login(show, &stop).map_err(|e| e.to_string())?;
    welcome()
}

fn accounts() -> Result<(), String> {
    let now = auth().source();
    let all = auth().accounts();
    if all.is_empty() {
        return Err("no account yet: sign in with `forge login`, or sign in to Codex".into());
    }
    for account in all {
        let mark = if now.as_ref() == Some(&account.source) {
            "*"
        } else {
            " "
        };
        let state = if account.expired {
            ", expired: use Codex once"
        } else {
            ""
        };
        println!(
            "{mark} {}  {} {}{state}",
            account.origin(),
            account.name(),
            account.plan.unwrap_or_default()
        );
    }
    Ok(())
}

/// By its origin or its address.
fn account(name: &str) -> Result<(), String> {
    let all = auth().accounts();
    let found = all.iter().find(|account| {
        account.origin().eq_ignore_ascii_case(name) || account.email.as_deref() == Some(name)
    });
    let found =
        found.ok_or_else(|| format!("no account is named {name}. `forge account` lists them"))?;
    auth().choose(&found.source).map_err(|e| e.to_string())?;
    accounts()
}

fn welcome() -> Result<(), String> {
    let client = Client::connect(auth(), &AtomicBool::new(false), std::sync::Arc::new(|_| {}))
        .map_err(|e| e.to_string())?;
    println!("Signed in. Forge works with {}.", client.name());
    Ok(())
}

fn draw(sentence: &str, file: &Path) -> Result<(), String> {
    let stop = AtomicBool::new(false);
    let hear = std::sync::Arc::new(|live| {
        if let Live::Quota(quotas) = live {
            println!("{quotas:?}")
        }
    });
    let mut client = Client::connect(auth(), &stop, hear).map_err(|e| e.to_string())?;
    let (png, usage) = client.draw(sentence, &stop).map_err(|e| e.to_string())?;
    println!("{usage:?}");
    std::fs::write(file, png).map_err(|e| e.to_string())
}

fn logout() -> Result<(), String> {
    match auth().logout().map_err(|e| e.to_string())? {
        true => println!("Signed out."),
        false => println!(
            "Signed out here, but OpenAI did not confirm. You can disconnect RECS Forge in the settings of ChatGPT."
        ),
    }
    Ok(())
}

/// One request to its end. The status is a failure when a task is not accepted.
fn once(game: &Path, request: &str, machine: bool) -> Result<(), String> {
    let session = Session::open(game, connect(), true, || {})?;
    let (good, done) = forge::bench::drive(&session, request, |event| match machine {
        // Pieces of an answer are for a screen.
        true if matches!(event, Event::Live(Live::Text(_) | Live::Thought(_))) => {}
        true => println!("{}", event.json()),
        false => print_event(event),
    });
    if machine {
        println!("{}", json!({"event": "result", "ok": good, "done": done}));
    }
    if good { Ok(()) } else { Err(String::new()) }
}

/// The Nth recorded request from the end.
fn recorded(game: &Path, number: &str) -> Result<PathBuf, String> {
    let runs = trace::runs(game);
    let back = number
        .parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or(USAGE)?;
    runs.len()
        .checked_sub(back)
        .map(|at| runs[at].clone())
        .ok_or_else(|| format!("{} has {} recorded requests", game.display(), runs.len()))
}

fn show_trace(game: &Path, number: &str) -> Result<(), String> {
    let run = recorded(game, number)?;
    println!("{}\n{}", run.display(), trace::report(&run));
    Ok(())
}

/// One line for each recorded request.
fn costs(game: &Path) -> Result<(), String> {
    for run in trace::runs(game) {
        let lines = trace::lines(&run);
        let mut line = trace::cost(&lines).json();
        line["request"] = lines
            .first()
            .map_or(json!(null), |line| line["run"].clone());
        line["trace"] = json!(run);
        println!("{line}");
    }
    Ok(())
}

fn replay(game: &Path, number: &str) -> Result<(), String> {
    let work = forge::sandbox::Folder::new()?;
    let run = forge::bench::replay(game, &recorded(game, number)?, &work)?;
    println!("{}", trace::report(&run));
    Ok(())
}

fn bench(args: &[&str]) -> Result<(), String> {
    let (mut runs, mut before, mut names) = (1, Vec::new(), Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match *arg {
            "--runs" => {
                runs = args
                    .next()
                    .and_then(|n| n.parse::<usize>().ok())
                    .filter(|n| *n > 0)
                    .ok_or(USAGE)?
            }
            "--against" => {
                let text = std::fs::read(args.next().ok_or(USAGE)?).map_err(|e| e.to_string())?;
                before = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
            }
            name if !name.starts_with('-') => names.push(name),
            _ => return Err(USAGE.into()),
        }
    }
    let mut cases = forge::bench::cases(Path::new("agent/bench"))?;
    if let Some(name) = names
        .iter()
        .find(|name| !cases.iter().any(|case| case.name == **name))
    {
        return Err(format!(
            "there is no case `{name}`: {}",
            cases
                .iter()
                .map(|case| &*case.name)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    cases.retain(|case| names.is_empty() || names.contains(&&*case.name));
    let at = std::time::UNIX_EPOCH
        .elapsed()
        .map_or(0, |now| now.as_secs());
    let folder =
        std::path::absolute(format!("target/forge-bench/{at}")).map_err(|e| e.to_string())?;
    let file = folder.join("results.json");
    let mut results = Vec::new();
    for case in &cases {
        for run in 1..=runs {
            eprintln!("{} {run}/{runs}", case.name);
            results.push(forge::bench::measure(
                case,
                &folder.join(format!("{}-{run}", case.name)),
                connect(),
            )?);
            // A stopped bench keeps what it measured.
            forge::draft::write(&file, format!("{:#}\n", json!(results)).as_bytes())
                .map_err(|e| e.to_string())?;
        }
    }
    println!(
        "{}{}",
        forge::bench::table(&results, &before),
        file.display()
    );
    if results.iter().all(|row| row["ok"] == true) {
        Ok(())
    } else {
        Err(String::new())
    }
}

fn print_event(event: &Event) {
    match event {
        Event::Status(text) => println!("· {text}"),
        Event::Reply(text) => println!("{text}"),
        Event::Questions(list) => {
            for (question, default) in list {
                println!("? {question} [{default}]");
            }
        }
        Event::Plan { plan, .. } => {
            if !plan.reply.is_empty() {
                println!("{}", plan.reply);
            }
            for (index, task) in plan.tasks.iter().enumerate() {
                println!("{}. {}", index + 1, task.title);
            }
        }
        Event::Task { index, attempt: 1 } => println!("· task {}", index + 1),
        Event::Task { index, attempt } => println!("· task {}, attempt {attempt}", index + 1),
        Event::Tool { name, subject } => println!("  {name} {subject}"),
        Event::Live(Live::Quota(_)) => {}
        Event::Live(Live::Wait(delay)) => println!(
            "· OpenAI does not answer, next try in {} s",
            delay.as_secs()
        ),
        Event::Live(_) | Event::Sight(_) | Event::Context(_) => {}
        Event::Usage(usage) => println!(
            "· {} tokens in, {} of them cached, {} out",
            usage.input, usage.cached, usage.output
        ),
        Event::Accepted {
            summary, warnings, ..
        } => {
            println!("✓ {summary}");
            for warning in warnings {
                println!("  warning: {warning}");
            }
        }
        Event::Failed {
            works,
            fails,
            proposals,
        } => {
            println!("✗ This does not work yet: {}", fails.join("; "));
            if !works.is_empty() {
                println!("  This works: {}", works.join("; "));
            }
            for proposal in proposals {
                println!("  You can ask: {proposal}");
            }
        }
        Event::Paused(Failure::Cancelled) => println!("Stopped. /resume continues."),
        Event::Paused(failure) => println!("Paused: {failure}. /resume continues."),
        Event::Interrupted(request) => {
            println!("Unfinished work: {request}\n/resume continues, /discard forgets it.")
        }
        Event::Look { sentence, .. } => println!("Is this true in the picture? {sentence} (y/n)"),
        Event::Moved(what) => println!("The game is now at: {what}"),
        Event::Error(why) => println!("{why}"),
        Event::Idle => {}
    }
}

fn chat(game: &Path) -> Result<(), String> {
    let session = Session::open(game, connect(), false, || {})?;
    println!("Describe what you want. /undo /redo /resume /discard /quit");
    let input = std::io::stdin();
    let mut lines = input.lock().lines();
    let mut read = |mark: &str| -> Option<String> {
        print!("{mark} ");
        let _ = std::io::stdout().flush();
        lines.next()?.ok()
    };
    while let Ok(event) = session.events.recv() {
        print_event(&event);
        match event {
            Event::Questions(list) => {
                let answers = list.iter().map(|_| read("?").unwrap_or_default()).collect();
                session.send(Command::Answers(answers));
            }
            Event::Plan {
                plan,
                waiting: true,
            } => {
                let Some(line) = read("Start? Enter, or the numbers to leave out:") else {
                    return Ok(());
                };
                let out: Vec<usize> = line
                    .split(|c: char| !c.is_ascii_digit())
                    .filter_map(|n| n.parse().ok())
                    .collect();
                let mut plan = plan;
                let mut number = 0;
                plan.tasks.retain(|_| {
                    number += 1;
                    !out.contains(&number)
                });
                session.send(Command::Approve(Box::new(plan)));
            }
            Event::Look { image, .. } => {
                let file = std::env::temp_dir().join("forge-look.png");
                let _ = std::fs::write(&file, image);
                println!("{}", file.display());
                session.send(Command::Decide(
                    read("y/n:").is_some_and(|line| line.starts_with(['y', 'o'])),
                ));
            }
            Event::Idle => loop {
                let Some(line) = read(">") else { return Ok(()) };
                session.send(match line.trim() {
                    "" => continue,
                    "/quit" => return Ok(()),
                    "/undo" => Command::Undo,
                    "/redo" => Command::Redo,
                    "/resume" => Command::Resume,
                    "/discard" => Command::Discard,
                    text => Command::Request(text.into(), Vec::new()),
                });
                break;
            },
            _ => {}
        }
    }
    Ok(())
}
