//! One request to the Responses API with the plan of the user: its body, its
//! stream and its failures.
use crate::auth::{self, Access, Auth, AuthError, Source};
use crate::trace;
use base64::Engine as _;
use serde_json::{Value, json};
use std::io::BufRead as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

pub const MODEL: &str = "gpt-6.1-terra";
pub const SECOND: &str = "gpt-6.1-sol";
pub const USAGE_PAGE: &str = "https://chatgpt.com/settings/usage";
/// The plan refuses `max_output_tokens`, so the stream is counted here.
const ANSWER: usize = 16_000;
const SILENCE: Duration = Duration::from_secs(120);
/// Waits after a broken connection, which says nothing about the load of the service.
const BLINKS: [u64; 7] = [200, 500, 1000, 2000, 4000, 8000, 15000];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Effort {
    Low,
    Medium,
    High,
}

impl Effort {
    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn read(name: &str) -> Option<Self> {
        [Self::Low, Self::Medium, Self::High]
            .into_iter()
            .find(|effort| effort.name() == name)
    }
}

/// What the user prefers. Without a model, the first that Forge knows. Without
/// an effort, each request keeps its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub model: Option<String>,
    pub effort: Option<Effort>,
}

/// The model to use when the user did not choose.
pub fn preferred(models: &[String]) -> Option<&str> {
    let known = [MODEL, SECOND]
        .into_iter()
        .find(|name| models.iter().any(|model| model == name));
    known.or_else(|| models.first().map(String::as_str))
}

pub struct Request<'a> {
    pub instructions: &'a str,
    pub input: &'a [Value],
    /// Function tools, sent in the namespace `game`.
    pub tools: &'a [Value],
    pub effort: Effort,
    /// The answer must be this JSON.
    pub schema: Option<(&'a str, &'a Value)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    /// The part of the output that is thought.
    pub reasoning: u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.cached += other.cached;
        self.output += other.output;
        self.reasoning += other.reasoning;
    }
}

#[derive(Clone, Debug, Default)]
pub struct Answer {
    /// Every output item in order, to send back as it is.
    pub items: Vec<Value>,
    pub usage: Usage,
}

pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: Result<Value, String>,
}

impl Answer {
    pub fn text(&self) -> String {
        let parts = self
            .items
            .iter()
            .filter(|item| item["type"] == "message")
            .filter_map(|m| m["content"].as_array());
        parts
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect()
    }

    pub fn calls(&self) -> Vec<Call> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        (self
            .items
            .iter()
            .filter(|item| item["type"] == "function_call"))
        .map(|item| Call {
            id: text(&item["call_id"]),
            // Some models repeat the namespace in the name.
            name: text(&item["name"]).trim_start_matches("game.").to_owned(),
            arguments: serde_json::from_str(item["arguments"].as_str().unwrap_or("{}"))
                .map_err(|e| format!("the arguments are not JSON: {e}")),
        })
        .collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Failure {
    /// After every retry.
    Network(String),
    PlanLimit,
    SignIn,
    /// The session of Codex is over or gone.
    Codex,
    NotEligible,
    Cancelled,
    /// The answer went over its limit.
    TooLong,
    /// RECS itself broke on the game: no change of the game is the answer.
    Compiler(String),
    /// Two attempts in a row ended on this same error.
    Stuck(String),
    Other(String),
}

/// How the error of a run starts when the compiler broke.
pub const CRASH: &str = "the RECS compiler crashed: ";

impl Failure {
    /// The errors of a run that the model must not see: it cannot repair them,
    /// and would rewrite a good game around them.
    pub fn halt(why: &str) -> Option<Self> {
        match why.strip_prefix(CRASH) {
            Some(why) => Some(Self::Compiler(why.into())),
            None => (why == "stopped").then_some(Self::Cancelled),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Network(why) => write!(f, "OpenAI cannot be reached: {why}"),
            Self::PlanLimit => write!(f, "the limit of your ChatGPT plan is reached, see {USAGE_PAGE}"),
            Self::SignIn => f.write_str("sign in with ChatGPT again"),
            Self::Codex => f.write_str("the session of Codex is over: use Codex once, which renews it, or choose another account"),
            Self::NotEligible => f.write_str(
                "this ChatGPT account cannot share its plan with an application: it needs an eligible paid plan, and a workspace can forbid it",
            ),
            Self::Cancelled => f.write_str("stopped"),
            Self::TooLong => f.write_str("the answer of the model was too long"),
            Self::Compiler(why) => write!(f, "the RECS compiler has a bug and crashed on this game. The work is kept: repair RECS, then resume. {why}"),
            Self::Stuck(why) => write!(f, "two attempts ended on the same error, a third would only cost more. The work is kept. {why}"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

impl From<AuthError> for Failure {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Network(why) => Self::Network(why),
            AuthError::Cancelled => Self::Cancelled,
            AuthError::Codex => Self::Codex,
            AuthError::Other(why) => Self::Other(why),
            _ => Self::SignIn,
        }
    }
}

/// The part of a plan that is used, over a time that starts again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quota {
    /// From 0 to 100.
    pub used: f32,
    pub minutes: u64,
}

/// The service tells it with each answer, when it does.
fn quotas(header: impl Fn(&str) -> Option<String>) -> Vec<Quota> {
    let read = |name: &str| {
        let used = header(&format!("x-codex-{name}-used-percent"))?
            .parse()
            .ok()?;
        let minutes = header(&format!("x-codex-{name}-window-minutes"))?
            .parse()
            .ok()?;
        (minutes > 0).then_some(Quota { used, minutes })
    };
    ["primary", "secondary"]
        .into_iter()
        .filter_map(read)
        .collect()
}

/// What an answer shows before its end.
#[derive(Clone, Debug, PartialEq)]
pub enum Live {
    /// The next words of the summary of its thoughts.
    Thought(String),
    /// The next characters of its text or of the arguments of a call.
    Text(String),
    /// The service does not answer. The next try comes after this delay.
    Wait(Duration),
    /// What the answer that just ended used.
    Cost(Usage),
    /// How much of the plan is used now, the shortest time first.
    Quota(Vec<Quota>),
}

/// Who hears an answer while it arrives.
pub type Ear = std::sync::Arc<dyn Fn(Live) + Send + Sync>;

/// What answers the agent: the service, or a recorded session.
pub trait Model: Send {
    fn respond(&mut self, request: &Request, stop: &AtomicBool) -> Result<Answer, Failure>;
    fn name(&self) -> String;
    /// One square PNG on a transparent ground, with what it cost.
    fn draw(&mut self, _: &str, _: &AtomicBool) -> Result<(Vec<u8>, Usage), Failure> {
        Err(Failure::Other("this model cannot draw".into()))
    }
    /// Follow the choice of the user from the next request.
    fn choose(&mut self, _: &Choice) -> Result<(), Failure> {
        Ok(())
    }
    /// The user chose another account since the first contact.
    fn stale(&self) -> bool {
        false
    }
    /// The effort of a request that asks for this one.
    fn effort(&self, asked: Effort) -> Effort {
        asked
    }
}

enum Trouble {
    /// The service asks for patience.
    Retry(String),
    /// The connection failed.
    Broken(String),
    /// The server does not accept this token.
    Token,
    Unsupported(String),
    Stop(Failure),
}

/// When to try again, and how often.
struct Patience {
    service: std::vec::IntoIter<Duration>,
    network: std::vec::IntoIter<Duration>,
}

impl Patience {
    /// The wait before another try, or the end.
    fn next(&mut self, trouble: &Trouble) -> Option<Duration> {
        match trouble {
            Trouble::Retry(_) => self.service.next(),
            Trouble::Broken(_) => self.network.next(),
            _ => None,
        }
    }
}

/// The times of one try, in seconds since its start.
#[derive(Default)]
struct Marks {
    token: Option<f64>,
    headers: Option<f64>,
    first: Option<f64>,
    silence: f64,
}

/// One line of the trace for one try on the network.
fn tried(
    what: &str,
    start: Instant,
    marks: &Marks,
    trouble: Option<&Trouble>,
    wait: Option<Duration>,
) {
    let why = trouble.map(|trouble| match trouble {
        Trouble::Retry(why) => format!("service: {why}"),
        Trouble::Broken(why) => format!("network: {why}"),
        Trouble::Token => "the token was refused".into(),
        Trouble::Unsupported(what) => format!("unsupported: {what}"),
        Trouble::Stop(failure) => failure.to_string(),
    });
    trace::note(json!({
        "try": what, "seconds": start.elapsed().as_secs_f64(), "token": marks.token, "headers": marks.headers, "first": marks.first,
        "silence": marks.silence, "why": why, "wait": wait.map(|wait| wait.as_secs_f64()),
    }));
}

/// The list of models for Codex depends on its version.
const CODEX: &str = "0.180.0";

pub struct Client {
    auth: Auth,
    /// One account for the whole work: another could not read its thoughts.
    source: Source,
    http: ureq::Agent,
    model: String,
    /// What the account can use.
    pub models: Vec<String>,
    chosen: Option<Effort>,
    strict: bool,
    effort: bool,
    /// The service tells its thoughts.
    summary: bool,
    /// The service accepts a cache key.
    keyed: bool,
    /// The conversation, for the service: it finds its cache with this.
    session: String,
    pub delays: Vec<Duration>,
    ear: Ear,
}

impl Client {
    /// Ask which model the account can use. A short network failure is tried again, as for any request.
    pub fn connect(auth: Auth, stop: &AtomicBool, ear: Ear) -> Result<Self, Failure> {
        let source = auth.source().ok_or(Failure::SignIn)?;
        let mut out = Self {
            auth,
            source,
            http: auth::http(),
            model: String::new(),
            models: Vec::new(),
            chosen: None,
            strict: true,
            effort: true,
            summary: true,
            keyed: true,
            session: auth::uuid().unwrap_or_default(),
            delays: [1, 4, 15, 60].map(Duration::from_secs).into(),
            ear,
        };
        let mut patience = out.patience();
        out.models = loop {
            let start = Instant::now();
            let result = out.list();
            let wait = result
                .as_ref()
                .err()
                .and_then(|trouble| patience.next(trouble));
            tried(
                "models",
                start,
                &Marks::default(),
                result.as_ref().err(),
                wait,
            );
            match (result, wait) {
                (Ok(list), _) => break list,
                (Err(_), Some(wait)) => out.rest(wait, stop)?,
                (Err(trouble), None) => return Err(trouble.failure()),
            }
        };
        out.choose(&Choice::default())?;
        Ok(out)
    }

    /// Wait before another try, unless the user stops.
    fn rest(&self, delay: Duration, stop: &AtomicBool) -> Result<(), Failure> {
        (self.ear)(Live::Wait(delay));
        let end = Instant::now() + delay;
        while Instant::now() < end {
            if stop.load(Ordering::Relaxed) {
                return Err(Failure::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(20).min(delay));
        }
        Ok(())
    }

    fn patience(&self) -> Patience {
        Patience {
            service: self.delays.clone().into_iter(),
            network: BLINKS.map(Duration::from_millis).to_vec().into_iter(),
        }
    }

    fn list(&self) -> Result<Vec<String>, Trouble> {
        let mut refused: Option<String> = None;
        loop {
            let access = self.auth.access(&self.source, refused.as_deref())?;
            let mut request = self
                .http
                .get(format!("{}/models", access.api))
                .header("Authorization", format!("Bearer {}", access.token));
            if let Some(account) = &access.account {
                request = request
                    .header("ChatGPT-Account-ID", account)
                    .query("client_version", CODEX);
            }
            let mut answer = request.call().map_err(|e| Trouble::Broken(e.to_string()))?;
            let status = answer.status().as_u16();
            let text = answer
                .body_mut()
                .read_to_string()
                .map_err(|e| Trouble::Broken(e.to_string()))?;
            match status {
                200 => {
                    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                    let models = body["models"].as_array().cloned().unwrap_or_default();
                    return Ok(models
                        .iter()
                        .filter(|model| model["visibility"] == "list")
                        .filter_map(|model| model["slug"].as_str().map(str::to_owned))
                        .collect());
                }
                401 if refused.is_none() => refused = Some(access.token),
                _ => {
                    return Err(trouble(
                        status,
                        &serde_json::from_str(&text).unwrap_or(Value::Null),
                    ));
                }
            }
        }
    }

    fn body(&self, request: &Request) -> Value {
        // The service never caches its field `instructions`. As a first message the
        // same text is cached, and every conversation shares it.
        let first = json!({"type": "message", "role": "developer", "content": [{"type": "input_text", "text": request.instructions}]});
        let input: Vec<_> = std::iter::once(&first).chain(request.input).collect();
        let mut body = json!({
            "model": self.model,
            "store": false,
            "stream": true,
            "include": ["reasoning.encrypted_content"],
            "instructions": "Follow the first message.",
            "input": input,
        });
        if self.keyed {
            // Requests with the same key and session go to the same cache.
            body["prompt_cache_key"] = json!(self.session);
        }
        if !request.tools.is_empty() {
            let tools: Vec<_> = request
                .tools
                .iter()
                .map(|tool| {
                    let mut tool = tool.clone();
                    tool["type"] = json!("function");
                    tool["strict"] = json!(self.strict);
                    tool
                })
                .collect();
            body["tools"] = json!([{
                "type": "namespace", "name": "game", "description": "Read, change and play the game", "tools": tools,
            }]);
            body["parallel_tool_calls"] = json!(true);
        }
        if self.effort {
            body["reasoning"] = json!({"effort": self.effort(request.effort).name()});
            if self.summary {
                body["reasoning"]["summary"] = json!("auto");
            }
        }
        if let Some((name, schema)) = request.schema {
            body["text"] = json!({"format": {
                "type": "json_schema", "name": name, "schema": schema, "strict": self.strict,
            }});
        }
        body
    }

    fn once(
        &self,
        body: &str,
        access: &Access,
        stop: &AtomicBool,
        marks: &mut Marks,
    ) -> Result<Answer, Trouble> {
        let begin = Instant::now();
        let (send, receive) = channel::<Result<Value, Trouble>>();
        let mut request = self
            .http
            .post(format!("{}/responses", access.api))
            .header("Authorization", format!("Bearer {}", access.token))
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .header("session-id", &self.session);
        if let Some(account) = &access.account {
            request = request.header("ChatGPT-Account-ID", account);
        }
        let body = body.to_owned();
        // The thread ends with its stream, or at the first event nobody reads.
        std::thread::spawn(move || {
            let broken = |e: String| Err(Trouble::Broken(e));
            let mut answer = match request.send(body) {
                Ok(answer) => answer,
                Err(e) => return drop(send.send(broken(e.to_string()))),
            };
            let status = answer.status().as_u16();
            if status != 200 {
                let text = answer.body_mut().read_to_string().unwrap_or_default();
                let body = serde_json::from_str(&text).unwrap_or(Value::Null);
                return drop(send.send(Err(trouble(status, &body))));
            }
            let quotas = quotas(|name| Some(answer.headers().get(name)?.to_str().ok()?.to_owned()));
            let quotas: Vec<_> = quotas
                .iter()
                .map(|quota| json!([quota.used, quota.minutes]))
                .collect();
            let _ = send.send(Ok(json!({"type": "headers", "quotas": quotas})));
            for line in std::io::BufReader::new(answer.into_body().into_reader()).lines() {
                let event = match line {
                    Err(e) => broken(e.to_string()),
                    Ok(line) => match line
                        .strip_prefix("data:")
                        .map(|data| serde_json::from_str(data.trim()))
                    {
                        Some(Ok(event)) => Ok(event),
                        _ => continue,
                    },
                };
                let end = event.is_err();
                if send.send(event).is_err() || end {
                    return;
                }
            }
        });
        let mut out = Answer::default();
        let mut length = 0;
        let mut last = Instant::now();
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(Trouble::Stop(Failure::Cancelled));
            }
            let event = match receive.recv_timeout(Duration::from_millis(50)) {
                Ok(event) => event?,
                Err(RecvTimeoutError::Timeout) if last.elapsed() < SILENCE => continue,
                Err(_) => return Err(Trouble::Broken("the answer stopped before its end".into())),
            };
            marks.silence = marks.silence.max(last.elapsed().as_secs_f64());
            last = Instant::now();
            let kind = event["type"].as_str().unwrap_or_default();
            if kind == "headers" {
                marks.headers = Some(begin.elapsed().as_secs_f64());
                let quotas: Vec<_> = event["quotas"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|quota| {
                        Some(Quota {
                            used: quota[0].as_f64()? as f32,
                            minutes: quota[1].as_u64()?,
                        })
                    })
                    .collect();
                if !quotas.is_empty() {
                    trace::note(json!({"quota": event["quotas"]}));
                    (self.ear)(Live::Quota(quotas));
                }
            } else if kind.ends_with(".delta") {
                marks.first.get_or_insert(begin.elapsed().as_secs_f64());
            }
            match kind {
                "response.output_item.done" => out.items.push(event["item"].clone()),
                "response.completed" => {
                    let response = &event["response"];
                    if out.items.is_empty() {
                        out.items = response["output"].as_array().cloned().unwrap_or_default();
                    }
                    let usage = &response["usage"];
                    out.usage = Usage {
                        input: usage["input_tokens"].as_u64().unwrap_or(0),
                        cached: usage["input_tokens_details"]["cached_tokens"]
                            .as_u64()
                            .unwrap_or(0),
                        output: usage["output_tokens"].as_u64().unwrap_or(0),
                        reasoning: usage["output_tokens_details"]["reasoning_tokens"]
                            .as_u64()
                            .unwrap_or(0),
                    };
                    (self.ear)(Live::Cost(out.usage));
                    return Ok(out);
                }
                "response.incomplete" => return Err(Trouble::Stop(Failure::TooLong)),
                "response.failed" => return Err(trouble(0, &event["response"])),
                "error" => return Err(trouble(0, &event)),
                "response.reasoning_summary_part.added" => (self.ear)(Live::Thought("\n\n".into())),
                "response.reasoning_summary_text.delta" => (self.ear)(Live::Thought(
                    event["delta"].as_str().unwrap_or_default().into(),
                )),
                _ if kind.ends_with(".delta") => {
                    (self.ear)(Live::Text(
                        event["delta"].as_str().unwrap_or_default().into(),
                    ));
                    length += event["delta"].as_str().map_or(0, str::len);
                    if length > ANSWER * 3 {
                        return Err(Trouble::Stop(Failure::TooLong));
                    }
                }
                _ => {}
            }
        }
    }
}

/// Sort a failure by its code, then by its status. Status 0 is inside a stream.
fn trouble(status: u16, body: &Value) -> Trouble {
    // An event `error` carries its fields itself.
    let error = if body["error"].is_object() {
        &body["error"]
    } else {
        body
    };
    let code = error["code"].as_str().unwrap_or_default();
    let message = [&error["message"], &body["detail"]]
        .into_iter()
        .find_map(Value::as_str)
        .unwrap_or("without a reason");
    match code {
        "subscription_sharing_usage_limit_exceeded" => return Trouble::Stop(Failure::PlanLimit),
        "subscription_sharing_user_not_eligible" => return Trouble::Stop(Failure::NotEligible),
        "subscription_sharing_usage_unavailable"
        | "subscription_sharing_user_unavailable"
        | "server_error"
        | "rate_limit_exceeded" => return Trouble::Retry(message.into()),
        "subscription_sharing_invalid_user" => return Trouble::Token,
        "subscription_sharing_unsupported_capability" => {
            return Trouble::Unsupported(error["param"].as_str().unwrap_or_default().into());
        }
        _ => {}
    }
    // The same limit, for a session of Codex.
    if error["type"] == "usage_limit_reached" || code == "usage_limit_reached" {
        return Trouble::Stop(Failure::PlanLimit);
    }
    match status {
        // Some accounts must be verified before they read summaries.
        400 if error["param"] == "reasoning.summary" || message.contains("reasoning summar") => {
            Trouble::Unsupported("reasoning.summary".into())
        }
        400 if message.contains("prompt_cache_key") => {
            Trouble::Unsupported("prompt_cache_key".into())
        }
        401 => Trouble::Token,
        429 | 500.. => Trouble::Retry(format!("{status} {message}")),
        _ => Trouble::Stop(Failure::Other(format!(
            "OpenAI refused the request: {message} ({status} {code})"
        ))),
    }
}

impl Trouble {
    /// What the user reads when no try is left.
    fn failure(self) -> Failure {
        match self {
            Self::Retry(why) | Self::Broken(why) => Failure::Network(why),
            Self::Token => Failure::SignIn,
            Self::Unsupported(what) => Failure::Other(format!("the plan does not accept `{what}`")),
            Self::Stop(failure) => failure,
        }
    }
}

impl From<AuthError> for Trouble {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Network(why) => Self::Broken(why),
            error => Self::Stop(error.into()),
        }
    }
}

impl Client {
    /// The service draws with a tool of its own, for the same plan.
    fn picture(&self, sentence: &str) -> Value {
        let mut body = json!({
            "model": self.model, "store": false, "stream": true,
            "instructions": "Call the tool image_generation once with the text of the user, unchanged. Write nothing.",
            "input": [{"type": "message", "role": "user", "content": [{"type": "input_text", "text": sentence}]}],
            "tools": [{"type": "image_generation", "size": "1024x1024", "quality": "low", "background": "transparent", "output_format": "png"}],
            "tool_choice": {"type": "image_generation"},
        });
        if self.effort {
            body["reasoning"] = json!({"effort": "low"});
        }
        body
    }

    /// Send until an answer comes or no try is left.
    fn send(
        &mut self,
        what: &str,
        body: &dyn Fn(&Self) -> Value,
        stop: &AtomicBool,
    ) -> Result<Answer, Failure> {
        let mut refused: Option<String> = None;
        let mut patience = self.patience();
        loop {
            let (start, mut marks) = (Instant::now(), Marks::default());
            let access = self
                .auth
                .access(&self.source, refused.as_deref())
                .map_err(Trouble::from);
            let result = access.and_then(|access| {
                marks.token = Some(start.elapsed().as_secs_f64());
                let result = self.once(&body(self).to_string(), &access, stop, &mut marks);
                if matches!(result, Err(Trouble::Token)) {
                    // One renewal, then the user signs in.
                    if refused.is_some() {
                        return Err(Trouble::Stop(Failure::SignIn));
                    }
                    refused = Some(access.token);
                }
                result
            });
            let wait = result
                .as_ref()
                .err()
                .and_then(|trouble| patience.next(trouble));
            tried(what, start, &marks, result.as_ref().err(), wait);
            match result {
                Ok(answer) => return Ok(answer),
                Err(Trouble::Token) => {}
                Err(Trouble::Unsupported(what)) => {
                    // The agent can do without these fields only.
                    if self.keyed && what.contains("prompt_cache_key") {
                        self.keyed = false;
                    } else if self.summary && what.contains("summary") {
                        self.summary = false;
                    } else if self.effort && what.contains("reasoning") {
                        self.effort = false;
                    } else if self.strict
                        && (what.contains("strict")
                            || what.contains("tools")
                            || what.contains("text"))
                    {
                        self.strict = false;
                    } else {
                        return Err(Trouble::Unsupported(what).failure());
                    }
                }
                Err(trouble) => {
                    let Some(wait) = wait else {
                        return Err(trouble.failure());
                    };
                    self.rest(wait, stop)?;
                }
            }
        }
    }
}

impl Model for Client {
    fn respond(&mut self, request: &Request, stop: &AtomicBool) -> Result<Answer, Failure> {
        self.send("answer", &|client| client.body(request), stop)
    }

    fn draw(&mut self, sentence: &str, stop: &AtomicBool) -> Result<(Vec<u8>, Usage), Failure> {
        let answer = self.send("picture", &|client| client.picture(sentence), stop)?;
        let data = answer
            .items
            .iter()
            .find(|item| item["type"] == "image_generation_call")
            .and_then(|item| item["result"].as_str());
        let png = data.and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok());
        Ok((
            png.ok_or_else(|| Failure::Other("the service gave no picture".into()))?,
            answer.usage,
        ))
    }

    fn name(&self) -> String {
        self.model.clone()
    }

    fn stale(&self) -> bool {
        self.auth.source().as_ref() != Some(&self.source)
    }

    fn choose(&mut self, choice: &Choice) -> Result<(), Failure> {
        let model = match &choice.model {
            Some(name) if !self.models.contains(name) => {
                return Err(Failure::Other(format!(
                    "this account does not have {name}: choose another model"
                )));
            }
            Some(name) => name.clone(),
            None => preferred(&self.models)
                .ok_or_else(|| Failure::Other("this account has no model".into()))?
                .into(),
        };
        if model != self.model {
            // What one model refuses, another can accept.
            (self.strict, self.effort, self.summary, self.keyed) = (true, true, true, true);
            self.model = model;
        }
        self.chosen = choice.effort;
        Ok(())
    }

    /// The choice of the user is about writing code. The design and the judgement
    /// of a game are short and decide of everything: they keep at least what they ask.
    fn effort(&self, asked: Effort) -> Effort {
        self.chosen.map_or(asked, |chosen| {
            if asked == Effort::Low {
                chosen
            } else {
                chosen.max(asked)
            }
        })
    }
}
