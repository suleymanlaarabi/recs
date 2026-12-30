//! Sign in with ChatGPT. Authorization code with PKCE on a loopback address,
//! then tokens that only this module writes and nobody prints.
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const NEW_CLIENT: &str = "dynamic_agent_client";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const RESOURCE: &str = "https://api.openai.com/v1";
const ISSUER: &str = "https://auth.openai.com";
/// Refresh this long before the end of the access token.
const EARLY: u64 = 5 * 60;

/// Where the services are. Tests put a local server here.
#[derive(Clone)]
pub struct Endpoints {
    pub accounts: String,
    pub api: String,
    /// The one that accepts a session of Codex.
    pub codex: String,
}

/// Whose session answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// The session of Forge.
    ChatGpt,
    /// The one of Codex, by its folder.
    Codex(PathBuf),
}

/// A session of this computer, as the user knows it. No secret is here.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub source: Source,
    pub email: Option<String>,
    /// `plus`, `pro`…
    pub plan: Option<String>,
    /// Codex must renew it.
    pub expired: bool,
}

impl Account {
    fn new(source: Source, tokens: &Value, expired: bool) -> Self {
        let claims = claims(tokens["id_token"].as_str().unwrap_or_default()).unwrap_or(Value::Null);
        let text = |value: &Value| value.as_str().map(str::to_owned);
        Self {
            source,
            email: text(&claims["email"]),
            plan: text(&claims["https://api.openai.com/auth"]["chatgpt_plan_type"]),
            expired,
        }
    }

    pub fn name(&self) -> String {
        self.email.clone().unwrap_or_else(|| self.origin())
    }

    /// `ChatGPT`, `Codex`, or `Codex work` for the folder `.codex-work`.
    pub fn origin(&self) -> String {
        match &self.source {
            Source::ChatGpt => "ChatGPT".into(),
            Source::Codex(home) => {
                let folder = home.file_name().unwrap_or_default().to_string_lossy();
                match folder
                    .strip_prefix(".codex")
                    .map(|rest| rest.trim_start_matches(['-', '_', '.']))
                {
                    Some(rest) if !rest.is_empty() => format!("Codex {rest}"),
                    _ => "Codex".into(),
                }
            }
        }
    }
}

/// What a request needs to be accepted.
pub struct Access {
    pub token: String,
    pub api: String,
    /// The account that a session of Codex names in each request.
    pub account: Option<String>,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            accounts: format!("{ISSUER}/api/accounts"),
            api: RESOURCE.into(),
            codex: "https://chatgpt.com/backend-api/codex".into(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum AuthError {
    /// Nobody is signed in, or the session cannot be renewed.
    SignIn,
    /// The session of Codex is over or gone.
    Codex,
    Denied,
    /// The account did not grant the use of the plan.
    MissingScope,
    Cancelled,
    Network(String),
    Other(String),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::SignIn => f.write_str("sign in with ChatGPT first"),
            Self::Codex => f.write_str("the session of Codex is over"),
            Self::Denied => f.write_str("the sign-in was refused in the browser"),
            Self::MissingScope => write!(
                f,
                "ChatGPT did not grant `{PLAN_SCOPE}`: allow the app to use your plan when you sign in"
            ),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Network(why) => write!(f, "the network failed: {why}"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

pub struct Auth {
    folder: PathBuf,
    endpoints: Endpoints,
    http: ureq::Agent,
}

pub fn http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        // On a poor network another try is worth more than a long wait.
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        // Tools run between two answers: the connection waits for them.
        .max_idle_age(Duration::from_secs(60))
        .user_agent("forge")
        .build()
        .new_agent()
}

/// `$XDG_STATE_HOME/forge`.
pub fn state_folder() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        })
        .join("forge")
}

impl Auth {
    pub fn new(folder: PathBuf, endpoints: Endpoints) -> Self {
        Self {
            folder,
            endpoints,
            http: http(),
        }
    }

    fn file(&self) -> PathBuf {
        self.folder.join("auth.json")
    }

    fn read(&self) -> Value {
        std::fs::read(self.file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| json!({}))
    }

    fn write(&self, state: &Value) -> Result<(), AuthError> {
        let bad = |e: std::io::Error| AuthError::Other(format!("cannot save the session: {e}"));
        std::fs::create_dir_all(&self.folder).map_err(bad)?;
        let next = self.folder.join("auth.json.next");
        let _ = std::fs::remove_file(&next);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&next)
            .map_err(bad)?;
        file.write_all(state.to_string().as_bytes()).map_err(bad)?;
        file.sync_all().map_err(bad)?;
        std::fs::rename(&next, self.file()).map_err(bad)
    }

    /// One process at a time renews or replaces the tokens.
    fn lock(&self) -> Result<std::fs::File, AuthError> {
        let bad = |e: std::io::Error| AuthError::Other(format!("cannot lock the session: {e}"));
        std::fs::create_dir_all(&self.folder).map_err(bad)?;
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.folder.join("auth.lock"))
            .map_err(bad)?;
        // SAFETY: the descriptor belongs to `file`, which the caller keeps.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(bad(std::io::Error::last_os_error()));
        }
        Ok(file)
    }

    /// Every session of this computer: Codex first, then the one of Forge.
    pub fn accounts(&self) -> Vec<Account> {
        let mut seen = Vec::new();
        let mut out: Vec<_> = codex_homes()
            .into_iter()
            .filter_map(|home| {
                let tokens = borrowed(&home)?;
                // Two folders of Codex can hold the same account.
                let id = (
                    tokens["account_id"].clone(),
                    claims(tokens["id_token"].as_str().unwrap_or_default())
                        .map(|claims| claims["sub"].clone()),
                );
                if !id.0.is_null() && seen.contains(&id) {
                    return None;
                }
                seen.push(id);
                let expired = ends(tokens["access_token"].as_str().unwrap_or_default()) <= now();
                Some(Account::new(Source::Codex(home), &tokens, expired))
            })
            .collect();
        let own = self.read();
        if own["refresh_token"].is_string() {
            let mut account = Account::new(Source::ChatGpt, &own, false);
            account.email = own["email"].as_str().map(str::to_owned).or(account.email);
            out.push(account);
        }
        out
    }

    /// The session that answers: the choice of the user, else the one of Codex,
    /// else the one of Forge. A choice that is gone is never replaced by an
    /// account that the user did not choose.
    pub fn source(&self) -> Option<Source> {
        let own = || {
            self.read()["refresh_token"]
                .is_string()
                .then_some(Source::ChatGpt)
        };
        match std::fs::read_to_string(self.folder.join("account")) {
            Ok(choice) if choice == "chatgpt" => own(),
            Ok(home) => Some(Source::Codex(home.into())),
            Err(_) => {
                let home = codex_home();
                borrowed(&home).map(|_| Source::Codex(home)).or_else(own)
            }
        }
    }

    /// The next requests use this session. The others stay signed in.
    pub fn choose(&self, source: &Source) -> Result<(), AuthError> {
        let bad = |e: std::io::Error| {
            AuthError::Other(format!("cannot save the choice of the account: {e}"))
        };
        std::fs::create_dir_all(&self.folder).map_err(bad)?;
        let choice = match source {
            Source::ChatGpt => "chatgpt".into(),
            Source::Codex(home) => home.to_string_lossy(),
        };
        std::fs::write(self.folder.join("account"), choice.as_bytes()).map_err(bad)
    }

    /// What a request of this session needs. `refused` is a token that the server
    /// did not accept. A session of Codex is only read: Codex alone renews it,
    /// because a renewal here would sign Codex out.
    pub fn access(&self, source: &Source, refused: Option<&str>) -> Result<Access, AuthError> {
        let Source::Codex(home) = source else {
            return Ok(Access {
                token: self.token(refused)?,
                api: self.endpoints.api.clone(),
                account: None,
            });
        };
        let tokens = borrowed(home).ok_or(AuthError::Codex)?;
        let token = tokens["access_token"].as_str().unwrap_or_default();
        if ends(token) <= now() || refused == Some(token) {
            return Err(AuthError::Codex);
        }
        Ok(Access {
            token: token.into(),
            api: self.endpoints.codex.clone(),
            account: tokens["account_id"].as_str().map(str::to_owned),
        })
    }

    /// A valid access token of Forge. `refused` is one that the server did not accept.
    pub fn token(&self, refused: Option<&str>) -> Result<String, AuthError> {
        let usable = |state: &Value| {
            let token = state["access_token"].as_str()?;
            let fresh = state["expires_at"].as_u64()? > now() + EARLY;
            (fresh && refused != Some(token)).then(|| token.to_owned())
        };
        if let Some(token) = usable(&self.read()) {
            return Ok(token);
        }
        let _lock = self.lock()?;
        let mut state = self.read();
        // Another process may have renewed it.
        if let Some(token) = usable(&state) {
            return Ok(token);
        }
        let (Some(refresh), Some(client)) =
            (state["refresh_token"].as_str(), state["client_id"].as_str())
        else {
            return Err(AuthError::SignIn);
        };
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", client),
            ("refresh_token", refresh),
            ("resource", RESOURCE),
        ];
        let (status, answer) = self.form("oauth/token", &form)?;
        if status != 200 {
            if (400..500).contains(&status) && status != 429 {
                self.write(&kept(&state))?;
                return Err(AuthError::SignIn);
            }
            return Err(AuthError::Network(format!(
                "the sign-in service answered {status}"
            )));
        }
        store(&mut state, &answer)?;
        self.write(&state)?;
        Ok(state["access_token"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    fn form(&self, path: &str, fields: &[(&str, &str)]) -> Result<(u16, Value), AuthError> {
        let url = format!("{}/{path}", self.endpoints.accounts);
        let mut answer = self
            .http
            .post(&url)
            .send_form(fields.iter().copied())
            .map_err(|e| AuthError::Network(e.to_string()))?;
        let text = answer
            .body_mut()
            .read_to_string()
            .map_err(|e| AuthError::Network(e.to_string()))?;
        Ok((
            answer.status().as_u16(),
            serde_json::from_str(&text).unwrap_or(Value::Null),
        ))
    }

    /// Sign in. `open` shows the address to the user, in a browser.
    pub fn login(&self, open: impl FnOnce(&str), stop: &AtomicBool) -> Result<(), AuthError> {
        let other =
            |e: std::io::Error| AuthError::Other(format!("cannot listen for the browser: {e}"));
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(other)?;
        listener.set_nonblocking(true).map_err(other)?;
        let callback = format!(
            "http://127.0.0.1:{}/auth/callback",
            listener.local_addr().map_err(other)?.port()
        );
        let saved = self.read();
        let host = match saved["host_id"].as_str() {
            Some(host) => host.to_owned(),
            None => format!("urn:uuid:{}", uuid()?),
        };
        let client = saved["client_id"].as_str();
        let (state, nonce, verifier) = (secret()?, secret()?, secret()?);
        let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
        let mut fields = vec![
            ("client_id", client.unwrap_or(NEW_CLIENT)),
            ("ext_agent_host_id", &host),
            ("response_type", "code"),
            ("redirect_uri", &callback),
            ("scope", SCOPES),
            ("resource", RESOURCE),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ];
        if client.is_none() {
            fields.push(("agent_name_hint", "RECS Forge"));
        }
        let query: Vec<_> = fields
            .iter()
            .map(|(key, value)| format!("{key}={}", encode(value)))
            .collect();
        open(&format!(
            "{}/authorize?{}",
            self.endpoints.accounts,
            query.join("&")
        ));

        let answer = wait(&listener, &state, stop)?;
        let field = |name: &str| {
            answer
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| &**value)
        };
        if let Some(error) = field("error") {
            return Err(match error {
                "access_denied" => AuthError::Denied,
                _ => AuthError::Other(format!("ChatGPT refused the sign-in: {error}")),
            });
        }
        let issued = match (field("client_id"), client) {
            (Some(new), Some(old)) if new != old => {
                return Err(AuthError::Other(
                    "the sign-in came back for another application".into(),
                ));
            }
            (Some(id), _) | (None, Some(id)) => id.to_owned(),
            (None, None) => {
                return Err(AuthError::Other(
                    "ChatGPT did not register the application".into(),
                ));
            }
        };
        let code = field("code")
            .ok_or_else(|| AuthError::Other("the sign-in came back without a code".into()))?;
        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", &*issued),
            ("code", code),
            ("code_verifier", &verifier),
            ("redirect_uri", &callback),
            ("resource", RESOURCE),
        ];
        let _lock = self.lock()?;
        let (status, tokens) = self.form("oauth/token", &form)?;
        // The registration outlives a failed exchange, and so does the session before it.
        let before = self.read();
        let failed = |next: &Value| {
            if before["refresh_token"].is_string() {
                Ok(())
            } else {
                self.write(next)
            }
        };
        let mut next = json!({"client_id": issued, "host_id": host});
        if status != 200 {
            failed(&next)?;
            return Err(AuthError::Other(format!(
                "ChatGPT did not give a session ({status} {})",
                tokens["error"].as_str().unwrap_or("without a reason")
            )));
        }
        let claims = claims(tokens["id_token"].as_str().unwrap_or_default())
            .ok_or_else(|| AuthError::Other("the identity of the account is unreadable".into()))?;
        // The token comes straight from the issuer over TLS, which vouches for
        // it in place of its signature (OpenID Connect Core, 3.1.3.7).
        let audience = &claims["aud"];
        let ours = audience == &*issued
            || audience
                .as_array()
                .is_some_and(|list| list.iter().any(|a| a == &*issued));
        if claims["iss"] != ISSUER
            || !ours
            || claims["nonce"] != *nonce
            || claims["exp"].as_u64() <= Some(now())
        {
            failed(&next)?;
            return Err(AuthError::Other(
                "the identity of the account does not match this sign-in".into(),
            ));
        }
        let granted = tokens["scope"]
            .as_str()
            .unwrap_or_default()
            .split(' ')
            .any(|scope| scope == PLAN_SCOPE);
        if !granted {
            failed(&next)?;
            return Err(AuthError::MissingScope);
        }
        next["email"] = claims["email"].clone();
        next["subject"] = claims["sub"].clone();
        store(&mut next, &tokens)?;
        self.write(&next)?;
        self.choose(&Source::ChatGpt)
    }

    /// Forget the session here and at OpenAI. `false`: OpenAI did not confirm.
    /// The sessions of Codex stay as they are.
    pub fn logout(&self) -> Result<bool, AuthError> {
        let _lock = self.lock()?;
        let state = self.read();
        let confirmed = self.revoke(&state);
        self.write(&kept(&state))?;
        // Back to the session of Codex, if there is one.
        if std::fs::read_to_string(self.folder.join("account"))
            .is_ok_and(|choice| choice == "chatgpt")
        {
            let _ = std::fs::remove_file(self.folder.join("account"));
        }
        Ok(confirmed)
    }

    /// End a session of Forge at OpenAI.
    fn revoke(&self, state: &Value) -> bool {
        let (Some(token), Some(client)) =
            (state["refresh_token"].as_str(), state["client_id"].as_str())
        else {
            return true;
        };
        let form = [
            ("token", token),
            ("token_type_hint", "refresh_token"),
            ("client_id", client),
        ];
        [0, 1, 3].into_iter().any(|wait| {
            std::thread::sleep(Duration::from_secs(wait));
            self.form("oauth/revoke", &form)
                .is_ok_and(|(status, _)| status == 200)
        })
    }
}

/// Where Codex keeps its session.
fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".codex")
        })
}

/// Who has several accounts gives each one a folder `.codex-name` beside the first.
fn codex_homes() -> Vec<PathBuf> {
    let first = codex_home();
    let beside = first
        .parent()
        .and_then(|parent| std::fs::read_dir(parent).ok())
        .into_iter()
        .flatten()
        .flatten();
    let mut others: Vec<_> = beside
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(".codex"))
        .map(|entry| entry.path())
        .filter(|path| *path != first && path.join("auth.json").is_file())
        .collect();
    others.sort();
    std::iter::once(first).chain(others).collect()
}

/// The tokens of Codex signed in with ChatGPT, opened for reading only.
fn borrowed(home: &Path) -> Option<Value> {
    let read = || {
        std::fs::read(home.join("auth.json"))
            .ok()
            .map(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    };
    // Codex may be writing it.
    let state = read()?.or_else(|| {
        std::thread::sleep(Duration::from_millis(100));
        read()?
    })?;
    state["tokens"]["access_token"]
        .is_string()
        .then(|| state["tokens"].clone())
}

fn ends(token: &str) -> u64 {
    claims(token)
        .and_then(|claims| claims["exp"].as_u64())
        .unwrap_or(u64::MAX)
}

/// What stays without a session: the registration of this application.
fn kept(state: &Value) -> Value {
    json!({"client_id": state["client_id"], "host_id": state["host_id"]})
}

fn store(state: &mut Value, tokens: &Value) -> Result<(), AuthError> {
    if !tokens["access_token"].is_string() {
        return Err(AuthError::Other("ChatGPT gave no access token".into()));
    }
    for name in ["access_token", "refresh_token", "id_token", "scope"] {
        if tokens[name].is_string() {
            state[name] = tokens[name].clone();
        }
    }
    state["expires_at"] = json!(now() + tokens["expires_in"].as_u64().unwrap_or(3600));
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn random<const N: usize>() -> Result<[u8; N], AuthError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| AuthError::Other(format!("no random numbers: {e}")))?;
    Ok(bytes)
}

fn secret() -> Result<String, AuthError> {
    Ok(B64.encode(random::<32>()?))
}

pub fn uuid() -> Result<String, AuthError> {
    let mut bytes = random::<16>()?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

fn claims(token: &str) -> Option<Value> {
    let body = token.split('.').nth(1)?;
    serde_json::from_slice(&B64.decode(body.trim_end_matches('=')).ok()?).ok()
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let hex = (bytes[at] == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten();
        match hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) => {
                out.push(byte);
                at += 3;
            }
            None => {
                out.push(if bytes[at] == b'+' { b' ' } else { bytes[at] });
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Wait for the browser. Anything that does not carry our state is ignored.
fn wait(
    listener: &TcpListener,
    state: &str,
    stop: &AtomicBool,
) -> Result<Vec<(String, String)>, AuthError> {
    let end = Instant::now() + Duration::from_secs(10 * 60);
    while Instant::now() < end {
        if stop.load(Ordering::Relaxed) {
            return Err(AuthError::Cancelled);
        }
        let Ok((stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        if let Some(fields) = callback(stream, state) {
            return Ok(fields);
        }
    }
    Err(AuthError::Other(
        "nobody finished the sign-in within ten minutes".into(),
    ))
}

fn callback(mut stream: TcpStream, state: &str) -> Option<Vec<(String, String)>> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut line = String::new();
    let mut reader = BufReader::new(stream.try_clone().ok()?.take(16 << 10));
    reader.read_line(&mut line).ok()?;
    // Read the headers, or closing the socket would reset the answer.
    let mut header = String::new();
    while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
        header.clear();
    }
    let target = line
        .strip_prefix("GET ")
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or("");
    let fields: Option<Vec<_>> = target.strip_prefix("/auth/callback?").map(|query| {
        let pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        pairs
            .map(|(key, value)| (decode(key), decode(value)))
            .collect()
    });
    let fields = fields.filter(|list| {
        list.iter()
            .any(|(key, value)| key == "state" && value == state)
    });
    let (status, text) = match fields {
        Some(_) => (
            "200 OK",
            "Forge received the answer. You can close this page.",
        ),
        None => (
            "404 Not Found",
            "This page belongs to the sign-in of Forge.",
        ),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    fields
}

/// Show an address in the browser of the user.
pub fn open_browser(url: &str) {
    let _ = std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// For tests and reports: the session file never leaves this folder.
pub fn session_file(folder: &Path) -> PathBuf {
    folder.join("auth.json")
}
