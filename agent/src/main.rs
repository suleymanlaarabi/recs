use forge::auth::{Auth, Endpoints, open_browser, state_folder};
use forge::model::{Client, Failure, Model};
use forge::session::{Command, Connect, Event, Session};
use serde_json::json;
use std::io::{BufRead as _, Write as _};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

const USAGE: &str = "Usage: forge [GAME]                        open the app
       forge new GAME [topview|firstperson|empty] create a game
       forge chat GAME                     work on a game in the terminal
       forge do GAME \"request\" [--json]    one request, without questions
       forge login | logout                the ChatGPT account";

fn auth() -> Auth {
    Auth::new(state_folder(), Endpoints::default())
}

fn connect() -> Connect {
    Box::new(|stop| Ok(Box::new(Client::connect(auth(), Endpoints::default(), stop)?) as Box<dyn Model>))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(|arg| &**arg).collect();
    let result = match args[..] {
        ["login"] => login(),
        ["logout"] => logout(),
        ["new", game] => forge::game::create(Path::new(game), "empty", &title(game)),
        ["new", game, template] => forge::game::create(Path::new(game), template, &title(game)),
        ["chat", game] => chat(Path::new(game)),
        ["do", game, request] => once(Path::new(game), request, false),
        ["do", game, request, "--json"] | ["do", game, "--json", request] => once(Path::new(game), request, true),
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
    Path::new(game).file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn login() -> Result<(), String> {
    let show = |url: &str| {
        println!("Sign in with ChatGPT in your browser. If it does not open, use this address:\n{url}");
        open_browser(url);
    };
    let stop = AtomicBool::new(false);
    auth().login(show, &stop).map_err(|e| e.to_string())?;
    let client = Client::connect(auth(), Endpoints::default(), &stop).map_err(|e| e.to_string())?;
    println!("Signed in. Forge works with {}.", client.name());
    Ok(())
}

fn logout() -> Result<(), String> {
    match auth().logout().map_err(|e| e.to_string())? {
        true => println!("Signed out."),
        false => println!("Signed out here, but OpenAI did not confirm. You can disconnect RECS Forge in the settings of ChatGPT."),
    }
    Ok(())
}

/// One request to its end. The status is a failure when a task is not accepted.
fn once(game: &Path, request: &str, machine: bool) -> Result<(), String> {
    let session = Session::open(game, connect(), true, || {})?;
    let (mut started, mut good) = (false, true);
    let mut done = Vec::new();
    while let Ok(event) = session.events.recv() {
        if machine {
            println!("{}", event.json());
        } else {
            print_event(&event);
        }
        match event {
            Event::Idle if !started => {
                started = true;
                session.send(Command::Request(request.into(), Vec::new()));
            }
            Event::Idle => break,
            Event::Accepted { summary, .. } => done.push(summary),
            Event::Paused(_) | Event::Failed { .. } | Event::Error(_) => good = false,
            _ => {}
        }
    }
    if machine {
        println!("{}", json!({"event": "result", "ok": good, "done": done}));
    }
    if good { Ok(()) } else { Err(String::new()) }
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
                println!("{}. {}", index + 1, task.goal);
            }
        }
        Event::Task { index, attempt: 1 } => println!("· task {}", index + 1),
        Event::Task { index, attempt } => println!("· task {}, attempt {attempt}", index + 1),
        Event::Tool { name, subject } => println!("  {name} {subject}"),
        Event::Usage(usage) => println!("· {} tokens in, {} of them cached, {} out", usage.input, usage.cached, usage.output),
        Event::Accepted { summary, warnings, .. } => {
            println!("✓ {summary}");
            for warning in warnings {
                println!("  warning: {warning}");
            }
        }
        Event::Failed { works, fails, proposals } => {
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
        Event::Interrupted(request) => println!("Unfinished work: {request}\n/resume continues, /discard forgets it."),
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
            Event::Plan { plan, waiting: true } => {
                let Some(line) = read("Start? Enter, or the numbers to leave out:") else { return Ok(()) };
                let out: Vec<usize> = line.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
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
                session.send(Command::Decide(read("y/n:").is_some_and(|line| line.starts_with(['y', 'o']))));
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
