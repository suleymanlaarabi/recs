//! The account and the model against a local server that plays each failure.
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use forge::auth::{Auth, AuthError, Endpoints, Source, session_file};
use forge::model::{Choice, Client, Effort, Failure, Live, Model, Request, SECOND};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Log = Arc<Mutex<Vec<(String, String)>>>;
static GO: AtomicBool = AtomicBool::new(false);

/// Answers in order; the last one repeats.
fn serve(answers: Vec<(u16, String)>) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let log = Log::default();
    let seen = log.clone();
    let mut answers: VecDeque<_> = answers.into();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let (mut head, mut length) = (String::new(), 0);
            reader.read_line(&mut head).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                if line.len() <= 2 {
                    break;
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            seen.lock()
                .unwrap()
                .push((head, String::from_utf8(body).unwrap()));
            let (status, text) = if answers.len() > 1 {
                answers.pop_front().unwrap()
            } else {
                answers[0].clone()
            };
            write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
        }
    });
    (url, log)
}

fn auth_folder(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("forge-{}-{name}", std::process::id()))
}

fn folder(name: &str) -> std::path::PathBuf {
    let path = auth_folder(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn ends(accounts: &str, api: &str) -> Endpoints {
    Endpoints {
        accounts: accounts.into(),
        api: api.into(),
        codex: api.into(),
    }
}

fn signed(name: &str, accounts: &str, api: &str, expires: u64) -> Auth {
    let folder = folder(name);
    let state = json!({"client_id": "oaiapp_1", "host_id": "h", "access_token": "old", "refresh_token": "r1",
        "expires_at": expires});
    std::fs::write(session_file(&folder), state.to_string()).unwrap();
    let auth = Auth::new(folder, ends(accounts, api));
    auth.choose(&Source::ChatGpt).unwrap();
    auth
}

const LATER: u64 = 99_999_999_999;

fn models() -> (u16, String) {
    (
        200,
        json!({"models": [{"slug": "gpt-6.1-terra", "visibility": "list"}]}).to_string(),
    )
}

fn stream(events: &[Value]) -> (u16, String) {
    (
        200,
        events
            .iter()
            .map(|e| format!("event: x\ndata: {e}\n\n"))
            .collect(),
    )
}

fn done() -> (u16, String) {
    stream(&[
        json!({"type": "response.output_item.done", "item": {"type": "reasoning", "encrypted_content": "e"}}),
        json!({"type": "response.output_item.done", "item": {"type": "function_call", "namespace": "game",
            "call_id": "c", "name": "view", "arguments": "{\"names\":[\"a\"]}"}}),
        json!({"type": "response.completed", "response": {"usage": {"input_tokens": 100,
            "input_tokens_details": {"cached_tokens": 60}, "output_tokens": 7}}}),
    ])
}

fn mute() -> forge::model::Ear {
    std::sync::Arc::new(|_| {})
}

fn ask(client: &mut Client) -> Result<forge::model::Answer, Failure> {
    let tools = [json!({"name": "view", "description": "", "parameters": {}})];
    let input = [json!({"type": "message", "role": "user", "content": "x"})];
    client.respond(
        &Request {
            instructions: "i",
            input: &input,
            tools: &tools,
            effort: Effort::Low,
            schema: None,
        },
        &GO,
    )
}

fn client(name: &str, answers: Vec<(u16, String)>) -> (Client, Log) {
    let mut all = vec![models()];
    all.extend(answers);
    let (api, log) = serve(all);
    let (accounts, _) = serve(vec![(
        200,
        json!({"access_token": "new", "refresh_token": "r2", "expires_in": 3600}).to_string(),
    )]);
    let mut client = Client::connect(signed(name, &accounts, &api, LATER), &GO, mute()).unwrap();
    client.delays = vec![Duration::from_millis(1); 4];
    (client, log)
}

fn error(status: u16, code: &str) -> (u16, String) {
    (
        status,
        json!({"error": {"code": code, "message": "m", "param": "reasoning.effort"}}).to_string(),
    )
}

#[test]
fn an_answer_gives_its_calls_and_its_usage() {
    let (mut client, log) = client("answer", vec![done()]);
    let answer = ask(&mut client).unwrap();
    assert_eq!(answer.items.len(), 2);
    assert_eq!(answer.calls()[0].name, "view");
    assert_eq!(
        (answer.usage.input, answer.usage.cached, answer.usage.output),
        (100, 60, 7)
    );
    let body: Value = serde_json::from_str(&log.lock().unwrap()[1].1).unwrap();
    assert_eq!(body["store"], false);
    assert_eq!(body["tools"][0]["name"], "game");
    assert!(body.get("max_output_tokens").is_none());
}

#[test]
fn each_failure_has_its_behavior() {
    let (mut c, log) = client(
        "retry",
        vec![
            error(503, "subscription_sharing_usage_unavailable"),
            (200, "data: {}\n".into()),
            done(),
        ],
    );
    assert!(ask(&mut c).is_ok());
    assert_eq!(log.lock().unwrap().len(), 4);

    let (mut c, log) = client("down", vec![(503, String::new())]);
    assert!(matches!(ask(&mut c), Err(Failure::Network(_))));
    assert_eq!(log.lock().unwrap().len(), 6);

    let limit = "subscription_sharing_usage_limit_exceeded";
    let (mut c, _) = client("limit", vec![error(429, limit)]);
    assert_eq!(ask(&mut c).unwrap_err(), Failure::PlanLimit);
    let failed = json!({"type": "response.failed", "response": {"error": {"code": limit}}});
    let (mut c, _) = client("limit-inside", vec![stream(&[failed])]);
    assert_eq!(ask(&mut c).unwrap_err(), Failure::PlanLimit);

    let (mut c, _) = client(
        "eligible",
        vec![error(403, "subscription_sharing_user_not_eligible")],
    );
    assert_eq!(ask(&mut c).unwrap_err(), Failure::NotEligible);

    let (mut c, _) = client(
        "renewed",
        vec![error(401, "subscription_sharing_invalid_user"), done()],
    );
    assert!(ask(&mut c).is_ok());
    let (mut c, _) = client(
        "refused",
        vec![error(401, "subscription_sharing_invalid_user")],
    );
    assert_eq!(ask(&mut c).unwrap_err(), Failure::SignIn);

    let (mut c, log) = client(
        "effort",
        vec![
            error(400, "subscription_sharing_unsupported_capability"),
            done(),
        ],
    );
    assert!(ask(&mut c).is_ok());
    let body: Value = serde_json::from_str(&log.lock().unwrap()[2].1).unwrap();
    assert!(body.get("reasoning").is_none());

    let long = json!({"type": "response.output_text.delta", "delta": "x".repeat(50_000)});
    let (mut c, _) = client("long", vec![stream(&[long])]);
    assert_eq!(ask(&mut c).unwrap_err(), Failure::TooLong);
}

#[test]
fn an_answer_is_heard_before_its_end() {
    let part =
        |kind: &str, text: &str| json!({"type": format!("response.{kind}.delta"), "delta": text});
    let mut events = stream(&[
        part("reasoning_summary_text", "why"),
        part("function_call_arguments", "{"),
    ]);
    events.1 += &done().1;
    let refused = (
        400,
        json!({"error": {"param": "reasoning.summary", "message": "m"}}).to_string(),
    );
    let (api, log) = serve(vec![
        models(),
        (503, String::new()),
        events,
        refused,
        done(),
    ]);
    let heard: Arc<Mutex<Vec<Live>>> = Arc::default();
    let ear = heard.clone();
    let ear: forge::model::Ear = Arc::new(move |live| ear.lock().unwrap().push(live));
    let mut client = Client::connect(signed("heard", "", &api, LATER), &GO, ear).unwrap();
    let delay = Duration::from_millis(1);
    client.delays = vec![delay];
    ask(&mut client).unwrap();
    assert_eq!(
        *heard.lock().unwrap(),
        [
            Live::Wait(delay),
            Live::Thought("why".into()),
            Live::Text("{".into()),
            Live::Cost(forge::model::Usage {
                input: 100,
                cached: 60,
                output: 7,
                reasoning: 0
            })
        ]
    );
    // An account without summaries works too.
    ask(&mut client).unwrap();
    let bodies: Vec<Value> = log
        .lock()
        .unwrap()
        .iter()
        .skip(3)
        .map(|(_, body)| serde_json::from_str(body).unwrap())
        .collect();
    assert_eq!(
        (&bodies[0]["reasoning"]["summary"], &bodies[1]["reasoning"]),
        (&json!("auto"), &json!({"effort": "low"}))
    );
}

#[test]
fn another_model_replaces_a_missing_one() {
    let (api, _) = serve(vec![(
        200,
        json!({"models": [{"slug": "gpt-6.1-terra", "visibility": "hide"},
        {"slug": "gpt-6.1-sol", "visibility": "list"}]})
        .to_string(),
    )]);
    let client = Client::connect(
        signed("second", "http://127.0.0.1:1", &api, LATER),
        &GO,
        mute(),
    )
    .unwrap();
    assert_eq!(client.name(), SECOND);
}

#[test]
fn the_user_chooses_the_model_and_the_effort() {
    let list = json!({"models": [{"slug": "gpt-6.1-terra", "visibility": "list"}, {"slug": "gpt-7", "visibility": "list"}]});
    let (api, log) = serve(vec![(200, list.to_string()), done(), done()]);
    let mut client = Client::connect(signed("chosen", "", &api, LATER), &GO, mute()).unwrap();
    client
        .choose(&Choice {
            model: Some("gpt-7".into()),
            effort: Some(Effort::High),
        })
        .unwrap();
    ask(&mut client).unwrap();
    assert!(
        client
            .choose(&Choice {
                model: Some("gone".into()),
                effort: None
            })
            .is_err()
    );
    client.choose(&Choice::default()).unwrap();
    ask(&mut client).unwrap();
    let bodies: Vec<Value> = log
        .lock()
        .unwrap()
        .iter()
        .skip(1)
        .map(|(_, body)| serde_json::from_str(body).unwrap())
        .collect();
    let sent = |body: &Value| (body["model"].clone(), body["reasoning"]["effort"].clone());
    assert_eq!(sent(&bodies[0]), (json!("gpt-7"), json!("high")));
    assert_eq!(sent(&bodies[1]), (json!("gpt-6.1-terra"), json!("low")));
}

#[test]
fn the_first_contact_survives_a_short_failure_and_can_stop() {
    let (api, log) = serve(vec![(503, String::new()), models()]);
    assert!(Client::connect(signed("first", "", &api, LATER), &GO, mute()).is_ok());
    assert_eq!(log.lock().unwrap().len(), 2);

    let (api, _) = serve(vec![(503, String::new())]);
    let stopped = Client::connect(
        signed("stopped", "", &api, LATER),
        &AtomicBool::new(true),
        mute(),
    );
    assert_eq!(stopped.err(), Some(Failure::Cancelled));
}

#[test]
fn tokens_are_renewed_once_and_a_dead_session_asks_to_sign_in() {
    let (accounts, log) = serve(vec![(
        200,
        json!({"access_token": "new", "refresh_token": "r2", "expires_in": 3600}).to_string(),
    )]);
    let auth = signed("renew", &accounts, "", 0);
    std::thread::scope(|s| {
        (0..4).for_each(|_| drop(s.spawn(|| assert_eq!(auth.token(None).unwrap(), "new"))))
    });
    assert_eq!(log.lock().unwrap().len(), 1);
    assert!(log.lock().unwrap()[0].1.contains("refresh_token=r1"));

    let (accounts, _) = serve(vec![(400, json!({"error": "invalid_grant"}).to_string())]);
    let auth = signed("dead", &accounts, "", 0);
    assert_eq!(auth.token(None), Err(AuthError::SignIn));
    assert_eq!(auth.source(), None);
}

#[test]
fn a_session_of_codex_comes_first_and_is_only_read() {
    let home = folder("codex").join(".codex");
    let other = home.with_file_name(".codex-work");
    let token = |claims: Value| format!("h.{}.s", B64.encode(claims.to_string()));
    let write = |home: &std::path::Path, id: &str, exp: u64| {
        std::fs::create_dir_all(home).unwrap();
        let tokens = json!({"access_token": token(json!({"exp": exp})), "id_token": token(json!({"email": id, "sub": id})), "refresh_token": "c", "account_id": id});
        std::fs::write(
            home.join("auth.json"),
            json!({"tokens": tokens}).to_string(),
        )
        .unwrap();
    };
    write(&home, "a", LATER);
    write(&other, "b", 1);
    // SAFETY: the other tests of this file choose their account and never read it.
    unsafe { std::env::set_var("CODEX_HOME", &home) };
    let (accounts, log) = serve(vec![(200, String::new())]);
    let auth = signed("codex-forge", &accounts, "", LATER);
    std::fs::remove_file(session_file(&auth_folder("codex-forge")).with_file_name("account"))
        .unwrap();
    let before = std::fs::read(home.join("auth.json")).unwrap();
    let first = Source::Codex(home.clone());
    assert_eq!(auth.source(), Some(first.clone()));
    let names: Vec<_> = auth
        .accounts()
        .iter()
        .map(|account| (account.origin(), account.expired))
        .collect();
    assert_eq!(
        names,
        [
            ("Codex".into(), false),
            ("Codex work".into(), true),
            ("ChatGPT".into(), false)
        ]
    );
    let access = auth.access(&first, None).unwrap();
    assert_eq!(access.account.as_deref(), Some("a"));
    // A refused or old token is never renewed here: that would sign Codex out.
    assert_eq!(
        auth.access(&first, Some(&access.token)).err(),
        Some(AuthError::Codex)
    );
    assert_eq!(
        auth.access(&Source::Codex(other), None).err(),
        Some(AuthError::Codex)
    );
    assert!(log.lock().unwrap().is_empty());
    auth.choose(&Source::ChatGpt).unwrap();
    assert_eq!(auth.source(), Some(Source::ChatGpt));
    // Without its own session, Forge goes back to Codex, which nothing touched.
    assert!(auth.logout().unwrap());
    assert_eq!(auth.source(), Some(first));
    assert_eq!(std::fs::read(home.join("auth.json")).unwrap(), before);
}

/// Plays the browser: answers the callback like ChatGPT does.
fn browser(url: &str, answer: impl FnOnce(&str) -> String) -> String {
    let field = |name: &str| {
        let start = url.find(&format!("{name}=")).unwrap() + name.len() + 1;
        url[start..].split('&').next().unwrap().to_owned()
    };
    let port = field("redirect_uri")
        .split("%3A")
        .nth(2)
        .unwrap()
        .split("%2F")
        .next()
        .unwrap()
        .to_owned();
    let query = answer(&field("state"));
    std::thread::spawn(move || {
        // A stranger first: it must change nothing.
        for query in ["state=wrong&code=evil".to_owned(), query] {
            let mut stream = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
            write!(
                stream,
                "GET /auth/callback?{query} HTTP/1.1\r\nHost: x\r\n\r\n"
            )
            .unwrap();
            let _ = stream.read_to_string(&mut String::new());
        }
    });
    field("nonce")
}

#[test]
fn sign_in_registers_the_application_then_keeps_it() {
    // The nonce is known only once the browser opens: the server answers late.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let accounts = format!("http://{}", listener.local_addr().unwrap());
    let nonce = Arc::new(Mutex::new(String::new()));
    let seen = Log::default();
    let (known, log) = (nonce.clone(), seen.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut data = vec![0; 8192];
            let mut n = 0;
            while !String::from_utf8_lossy(&data[..n]).contains("client_id") {
                n += stream.read(&mut data[n..]).unwrap();
            }
            log.lock().unwrap().push((
                String::new(),
                String::from_utf8_lossy(&data[..n]).into_owned(),
            ));
            let claims = json!({"iss": "https://auth.openai.com", "aud": "oaiapp_9", "exp": LATER,
                "nonce": *known.lock().unwrap(), "email": "a@b.c", "sub": "s"});
            let id = format!("h.{}.s", B64.encode(claims.to_string()));
            let text = json!({"access_token": "a", "refresh_token": "r", "id_token": id, "expires_in": 3600,
                "scope": "openid chatgpt.tokens.use.direct"}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
        }
    });
    let folder = folder("login");
    let auth = Auth::new(folder.clone(), ends(&accounts, ""));
    let refused = auth.login(
        |url| drop(browser(url, |s| format!("state={s}&error=access_denied"))),
        &GO,
    );
    assert_eq!(refused, Err(AuthError::Denied));
    auth.login(
        |url| {
            assert!(
                url.contains("client_id=dynamic_agent_client")
                    && url.contains("agent_name_hint=RECS%20Forge")
            );
            *nonce.lock().unwrap() =
                browser(url, |s| format!("code=c&state={s}&client_id=oaiapp_9"));
        },
        &GO,
    )
    .unwrap();
    assert!(seen.lock().unwrap()[0].1.contains("client_id=oaiapp_9"));
    let own = |auth: &Auth| {
        auth.accounts()
            .into_iter()
            .find(|account| account.source == Source::ChatGpt)
    };
    assert_eq!(own(&auth).unwrap().email.as_deref(), Some("a@b.c"));
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(
        std::fs::metadata(session_file(&folder))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(auth.logout().unwrap() && own(&auth).is_none());
    auth.login(
        |url| {
            assert!(url.contains("client_id=oaiapp_9") && !url.contains("agent_name_hint"));
            *nonce.lock().unwrap() = browser(url, |s| format!("code=c&state={s}"));
        },
        &GO,
    )
    .unwrap();
}
