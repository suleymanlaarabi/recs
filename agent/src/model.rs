//! One request to the Responses API with the plan of the user: its body, its
//! stream and its failures.
use crate::auth::{self, Auth, AuthError, Endpoints};
use serde_json::{Value, json};
use std::io::BufRead as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

pub const MODEL: &str = "gpt-6.1-terra";
pub const SECOND: &str = "gpt-6.1-sol";
pub const USAGE_PAGE: &str = "https://chatgpt.com/settings/usage";
/// The plan refuses `max_output_tokens`, so the stream is counted here.
const ANSWER: usize = 8_000;
const SILENCE: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effort {
    Low,
    Medium,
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
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.cached += other.cached;
        self.output += other.output;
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
        let parts = self.items.iter().filter(|item| item["type"] == "message").filter_map(|m| m["content"].as_array());
        parts.flatten().filter_map(|part| part["text"].as_str()).collect()
    }

    pub fn calls(&self) -> Vec<Call> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        (self.items.iter().filter(|item| item["type"] == "function_call"))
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
    NotEligible,
    Cancelled,
    /// The answer went over its limit.
    TooLong,
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Network(why) => write!(f, "OpenAI cannot be reached: {why}"),
            Self::PlanLimit => write!(f, "the limit of your ChatGPT plan is reached, see {USAGE_PAGE}"),
            Self::SignIn => f.write_str("sign in with ChatGPT again"),
            Self::NotEligible => f.write_str(
                "this ChatGPT account cannot share its plan with an application: it needs an eligible paid plan, and a workspace can forbid it",
            ),
            Self::Cancelled => f.write_str("stopped"),
            Self::TooLong => f.write_str("the answer of the model was too long"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

impl From<AuthError> for Failure {
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Network(why) => Self::Network(why),
            AuthError::Cancelled => Self::Cancelled,
            AuthError::Other(why) => Self::Other(why),
            _ => Self::SignIn,
        }
    }
}

/// What answers the agent: the service, or a recorded session.
pub trait Model: Send {
    fn respond(&mut self, request: &Request, stop: &AtomicBool) -> Result<Answer, Failure>;
    fn name(&self) -> String;
}

enum Trouble {
    Retry(String),
    /// The server does not accept this token.
    Token,
    Unsupported(String),
    Stop(Failure),
}

pub struct Client {
    auth: Auth,
    endpoints: Endpoints,
    http: ureq::Agent,
    model: String,
    strict: bool,
    effort: bool,
    /// The service accepts a cache key.
    keyed: bool,
    pub delays: Vec<Duration>,
}

impl Client {
    /// Ask which model the account can use. A short network failure is tried again, as for any request.
    pub fn connect(auth: Auth, endpoints: Endpoints, stop: &AtomicBool) -> Result<Self, Failure> {
        let mut out = Self {
            auth,
            endpoints,
            http: auth::http(),
            model: MODEL.into(),
            strict: true,
            effort: true,
            keyed: true,
            delays: [1, 4, 15, 60].map(Duration::from_secs).into(),
        };
        let mut delays = out.delays.clone().into_iter();
        let list = loop {
            match out.models() {
                Err(Failure::Network(why)) => rest(delays.next().ok_or(Failure::Network(why))?, stop)?,
                other => break other?,
            }
        };
        out.model = [MODEL, SECOND]
            .into_iter()
            .find(|name| list.iter().any(|model| model == name))
            .ok_or_else(|| Failure::Other(format!("this account has neither {MODEL} nor {SECOND}")))?
            .into();
        Ok(out)
    }

    fn models(&self) -> Result<Vec<String>, Failure> {
        let mut refused: Option<String> = None;
        loop {
            let token = self.auth.token(refused.as_deref())?;
            let mut answer = self
                .http
                .get(format!("{}/models", self.endpoints.api))
                .header("Authorization", format!("Bearer {token}"))
                .call()
                .map_err(|e| Failure::Network(e.to_string()))?;
            let status = answer.status().as_u16();
            let text = answer.body_mut().read_to_string().map_err(|e| Failure::Network(e.to_string()))?;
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
                401 if refused.is_none() => refused = Some(token),
                _ => {
                    return Err(match trouble(status, &serde_json::from_str(&text).unwrap_or(Value::Null)) {
                        Trouble::Retry(why) => Failure::Network(why),
                        Trouble::Token => Failure::SignIn,
                        Trouble::Unsupported(what) => Failure::Other(format!("the plan does not accept {what}")),
                        Trouble::Stop(failure) => failure,
                    });
                }
            }
        }
    }

    fn body(&self, request: &Request) -> Value {
        let mut body = json!({
            "model": self.model,
            "store": false,
            "stream": true,
            "include": ["reasoning.encrypted_content"],
            "instructions": request.instructions,
            "input": request.input,
        });
        if self.keyed {
            // Requests with the same start go to the same cache.
            let kind = request.schema.map_or("worker", |(name, _)| name);
            body["prompt_cache_key"] = json!(format!("forge-{kind}"));
        }
        if !request.tools.is_empty() {
            let tools: Vec<_> = request.tools.iter().map(|tool| {
                let mut tool = tool.clone();
                tool["type"] = json!("function");
                tool["strict"] = json!(self.strict);
                tool
            }).collect();
            body["tools"] = json!([{
                "type": "namespace", "name": "game", "description": "Read, change and play the game", "tools": tools,
            }]);
            body["parallel_tool_calls"] = json!(true);
        }
        if self.effort {
            body["reasoning"] = json!({"effort": match request.effort {
                Effort::Low => "low",
                Effort::Medium => "medium",
            }});
        }
        if let Some((name, schema)) = request.schema {
            body["text"] = json!({"format": {
                "type": "json_schema", "name": name, "schema": schema, "strict": self.strict,
            }});
        }
        body
    }

    fn once(&self, body: &str, token: &str, stop: &AtomicBool) -> Result<Answer, Trouble> {
        let (send, receive) = channel::<Result<Value, Trouble>>();
        let request = self
            .http
            .post(format!("{}/responses", self.endpoints.api))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream");
        let body = body.to_owned();
        // The thread ends with its stream, or at the first event nobody reads.
        std::thread::spawn(move || {
            let broken = |e: String| Err(Trouble::Retry(e));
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
            for line in std::io::BufReader::new(answer.into_body().into_reader()).lines() {
                let event = match line {
                    Err(e) => broken(e.to_string()),
                    Ok(line) => match line.strip_prefix("data:").map(|data| serde_json::from_str(data.trim())) {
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
                Err(_) => return Err(Trouble::Retry("the answer stopped before its end".into())),
            };
            last = Instant::now();
            let kind = event["type"].as_str().unwrap_or_default();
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
                        cached: usage["input_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0),
                        output: usage["output_tokens"].as_u64().unwrap_or(0),
                    };
                    return Ok(out);
                }
                "response.incomplete" => return Err(Trouble::Stop(Failure::TooLong)),
                "response.failed" => return Err(trouble(0, &event["response"])),
                "error" => return Err(trouble(0, &event)),
                _ if kind.ends_with(".delta") => {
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

/// Wait before another try, unless the user stops.
fn rest(delay: Duration, stop: &AtomicBool) -> Result<(), Failure> {
    let end = Instant::now() + delay;
    while Instant::now() < end {
        if stop.load(Ordering::Relaxed) {
            return Err(Failure::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(20).min(delay));
    }
    Ok(())
}

/// Sort a failure by its code, then by its status. Status 0 is inside a stream.
fn trouble(status: u16, body: &Value) -> Trouble {
    // An event `error` carries its fields itself.
    let error = if body["error"].is_object() { &body["error"] } else { body };
    let code = error["code"].as_str().unwrap_or_default();
    let message = [&error["message"], &body["detail"]].into_iter().find_map(Value::as_str).unwrap_or("without a reason");
    match code {
        "subscription_sharing_usage_limit_exceeded" => return Trouble::Stop(Failure::PlanLimit),
        "subscription_sharing_user_not_eligible" => return Trouble::Stop(Failure::NotEligible),
        "subscription_sharing_usage_unavailable" | "subscription_sharing_user_unavailable" | "server_error"
        | "rate_limit_exceeded" => return Trouble::Retry(message.into()),
        "subscription_sharing_invalid_user" => return Trouble::Token,
        "subscription_sharing_unsupported_capability" => {
            return Trouble::Unsupported(error["param"].as_str().unwrap_or_default().into());
        }
        _ => {}
    }
    match status {
        400 if message.contains("prompt_cache_key") => Trouble::Unsupported("prompt_cache_key".into()),
        401 => Trouble::Token,
        429 | 500.. => Trouble::Retry(format!("{status} {message}")),
        _ => Trouble::Stop(Failure::Other(format!("OpenAI refused the request: {message} ({status} {code})"))),
    }
}

impl Model for Client {
    fn respond(&mut self, request: &Request, stop: &AtomicBool) -> Result<Answer, Failure> {
        let mut refused = None;
        let mut delays = self.delays.clone().into_iter();
        loop {
            let token = match self.auth.token(refused.as_deref()) {
                Ok(token) => Ok(token),
                Err(AuthError::Network(why)) => Err(Trouble::Retry(why)),
                Err(error) => return Err(error.into()),
            };
            let result = token.and_then(|token| {
                let result = self.once(&self.body(request).to_string(), &token, stop);
                if matches!(result, Err(Trouble::Token)) {
                    // One renewal, then the user signs in.
                    if refused.is_some() {
                        return Err(Trouble::Stop(Failure::SignIn));
                    }
                    refused = Some(token);
                }
                result
            });
            match result {
                Ok(answer) => return Ok(answer),
                Err(Trouble::Stop(failure)) => return Err(failure),
                Err(Trouble::Token) => {}
                Err(Trouble::Unsupported(what)) => {
                    // These two fields are the only ones the agent can do without.
                    if self.keyed && what.contains("prompt_cache_key") {
                        self.keyed = false;
                    } else if self.effort && what.contains("reasoning") {
                        self.effort = false;
                    } else if self.strict && (what.contains("strict") || what.contains("tools") || what.contains("text")) {
                        self.strict = false;
                    } else {
                        return Err(Failure::Other(format!("the plan does not accept `{what}`")));
                    }
                }
                Err(Trouble::Retry(why)) => {
                    let Some(delay) = delays.next() else { return Err(Failure::Network(why)) };
                    rest(delay, stop)?;
                }
            }
        }
    }

    fn name(&self) -> String {
        self.model.clone()
    }
}
