//! Google sign-in and the Drive app folder (src/sync/google.js).
//!
//! The sign-in is Google's installed-app flow, run entirely on this machine: the
//! browser opens Google's consent page, Google redirects to a one-time listener
//! on 127.0.0.1, and the code is exchanged for tokens with PKCE. No server of
//! ours is involved. The OAuth client (whose secret Google documents as not
//! confidential) is read from gramini.com, so rotating it is a file change.
//! Drive is used through its REST API with the `drive.appdata` scope only.
//!
//! Needs a live Google account to verify end to end: the tests run the Drive
//! client and the token calls against a local fake server and prove the request
//! shapes; the consent page itself is Google's.

use std::sync::Mutex;
use std::time::Duration;

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::store::{self, Read};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::model::time::now_ms;
use crate::sync::crypto::random_bytes;
use crate::sync::drive::{Changes, Drive, DriveFile};
use crate::sync::error::{Result, SyncError};
use crate::sync::state::sync_dir;

pub const CLIENT_CONFIG_URL: &str = "https://gramini.com/zclaude/google-oauth.json";
const SCOPES: [&str; 3] = [
    "openid",
    "https://www.googleapis.com/auth/userinfo.email",
    "https://www.googleapis.com/auth/drive.appdata",
];
const APPDATA_SCOPE: &str = "https://www.googleapis.com/auth/drive.appdata";
const DRIVE: &str = "https://www.googleapis.com/drive/v3";
const UPLOAD: &str = "https://www.googleapis.com/upload/drive/v3";
/// A cached client config older than this is refetched when gramini.com answers.
const CLIENT_CACHE_MS: i64 = 86_400_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The OAuth client: ids and endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    pub client_id: String,
    pub client_secret: String,
    pub auth_uri: String,
    pub token_uri: String,
    pub revoke_uri: Option<String>,
}

impl ClientConfig {
    fn from_value(value: &Value) -> Option<Self> {
        let text = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            client_id: text("client_id")?,
            client_secret: text("client_secret")?,
            auth_uri: text("auth_uri")?,
            token_uri: text("token_uri")?,
            revoke_uri: text("revoke_uri"),
        })
    }

    fn to_value(&self) -> Value {
        let mut value = json!({
            "client_id": self.client_id,
            "client_secret": self.client_secret,
            "auth_uri": self.auth_uri,
            "token_uri": self.token_uri,
        });
        if let (Some(uri), Some(map)) = (&self.revoke_uri, value.as_object_mut()) {
            map.insert("revoke_uri".into(), Value::String(uri.clone()));
        }
        value
    }
}

fn http() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| SyncError::Drive(format!("no HTTP client: {e}")))
}

/// The OAuth client: the environment's (a self-hosted client), else the published
/// one, cached for a day and used from the cache when gramini.com cannot be reached.
pub fn load_client(home: &Home, env: &Env) -> Result<ClientConfig> {
    if let (Some(id), Some(secret)) = (
        env.get("ZCLAUDE_GOOGLE_CLIENT_ID")
            .filter(|v| !v.is_empty()),
        env.get("ZCLAUDE_GOOGLE_CLIENT_SECRET")
            .filter(|v| !v.is_empty()),
    ) {
        return Ok(ClientConfig {
            client_id: id.to_owned(),
            client_secret: secret.to_owned(),
            auth_uri: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_uri: "https://oauth2.googleapis.com/token".into(),
            revoke_uri: Some("https://oauth2.googleapis.com/revoke".into()),
        });
    }
    let cache = sync_dir(home).join("google-oauth.json");
    let cached = match store::read_json(&cache) {
        Read::Json(value) => Some(value),
        _ => None,
    };
    let held = cached
        .as_ref()
        .and_then(|c| c.get("config"))
        .and_then(ClientConfig::from_value);
    let fetched_at = cached
        .as_ref()
        .and_then(|c| c.get("fetchedAt"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let now = now_ms();
    if let Some(config) = held.clone().filter(|_| now - fetched_at < CLIENT_CACHE_MS) {
        return Ok(config);
    }
    let url = env
        .get("ZCLAUDE_GOOGLE_CLIENT_URL")
        .filter(|v| !v.is_empty())
        .unwrap_or(CLIENT_CONFIG_URL);
    let fetched = fetch_client(url);
    match (fetched, held) {
        (Ok(config), _) => {
            let _ = store::write_json_atomic(
                &cache,
                &json!({ "fetchedAt": now, "config": config.to_value() }),
                0o600,
            );
            Ok(config)
        }
        (Err(error), Some(config)) => {
            tracing::warn!(%error, "client config not refreshed; using the cached one");
            Ok(config)
        }
        (Err(error), None) => Err(SyncError::Drive(format!(
            "Could not read zclaude's Google sign-in settings from {CLIENT_CONFIG_URL}: {error}"
        ))),
    }
}

fn fetch_client(url: &str) -> std::result::Result<ClientConfig, String> {
    let response = http()
        .map_err(|e| e.to_string())?
        .get(url)
        .send()
        .map_err(|e| e.to_string())?;
    let status = response.status();
    let body: Value = response.json().map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(format!("answered {status}"));
    }
    ClientConfig::from_value(&body).ok_or_else(|| "the settings are incomplete".to_owned())
}

fn form(pairs: &[(&str, &str)]) -> String {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        out.append_pair(k, v);
    }
    out.finish()
}

/// One call to Google's token endpoint. `invalid_grant` is the sign-in revoked.
fn token_request(client: &ClientConfig, params: &[(&str, &str)]) -> Result<Value> {
    let mut pairs = vec![
        ("client_id", client.client_id.as_str()),
        ("client_secret", client.client_secret.as_str()),
    ];
    pairs.extend_from_slice(params);
    let response = http()?
        .post(&client.token_uri)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form(&pairs))
        .send()
        .map_err(|e| SyncError::Drive(format!("Google's token endpoint did not answer: {e}")))?;
    let status = response.status();
    let body: Value = response.json().unwrap_or(Value::Null);
    if status.is_success() {
        return Ok(body);
    }
    let error = body.get("error").and_then(Value::as_str);
    if error == Some("invalid_grant") {
        let detail = body
            .get("error_description")
            .and_then(Value::as_str)
            .unwrap_or("invalid_grant");
        return Err(SyncError::SignedOut(detail.to_owned()));
    }
    Err(SyncError::Drive(format!(
        "Google's token endpoint answered {}: {}",
        status.as_u16(),
        error.unwrap_or("no detail")
    )))
}

/// Access tokens for a refresh token, renewed a minute before they lapse, so a
/// process that holds one auth asks Google once an hour, not once per call.
pub struct Auth {
    refresh_token: String,
    client: ClientConfig,
    held: Mutex<(Option<String>, i64)>,
}

impl Auth {
    #[must_use]
    pub const fn new(refresh_token: String, client: ClientConfig) -> Self {
        Self {
            refresh_token,
            client,
            held: Mutex::new((None, 0)),
        }
    }

    pub fn token(&self) -> Result<String> {
        {
            let held = self
                .held
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let (Some(token), expires) = (&held.0, held.1)
                && now_ms() < expires - 60_000
            {
                return Ok(token.clone());
            }
        }
        self.refresh()
    }

    /// A fresh access token whatever is held, for an API that refused the held one.
    pub fn refresh(&self) -> Result<String> {
        let body = token_request(
            &self.client,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &self.refresh_token),
            ],
        )?;
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .ok_or_else(|| SyncError::Drive("Google gave no access token".into()))?
            .to_owned();
        let lifetime = body.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
        *self
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            (Some(token.clone()), now_ms() + lifetime * 1000);
        Ok(token)
    }

    /// Revoke the sign-in at Google, so the token is useless wherever a copy was.
    pub fn revoke(&self) {
        let uri = self
            .client
            .revoke_uri
            .as_deref()
            .unwrap_or("https://oauth2.googleapis.com/revoke");
        let sent = http().and_then(|c| {
            c.post(uri)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(form(&[("token", &self.refresh_token)]))
                .send()
                .map_err(|e| SyncError::Drive(e.to_string()))
        });
        if let Err(error) = sent {
            tracing::warn!(%error, "revoke failed");
        }
    }
}

/// Drive's REST API on the app folder.
pub struct HttpDrive {
    auth: Auth,
    client: reqwest::blocking::Client,
    drive: String,
    upload: String,
}

impl HttpDrive {
    pub fn new(auth: Auth) -> Result<Self> {
        Self::at(auth, DRIVE, UPLOAD)
    }

    #[must_use]
    pub const fn auth(&self) -> &Auth {
        &self.auth
    }

    /// Against other base addresses (tests).
    pub fn at(auth: Auth, drive: &str, upload: &str) -> Result<Self> {
        Ok(Self {
            auth,
            client: http()?,
            drive: drive.to_owned(),
            upload: upload.to_owned(),
        })
    }

    fn send(
        &self,
        method: reqwest::Method,
        url: &str,
        content_type: Option<&str>,
        body: Option<String>,
    ) -> Result<reqwest::blocking::Response> {
        let mut request = self
            .client
            .request(method, url)
            .bearer_auth(self.auth.token()?);
        if let Some(kind) = content_type {
            request = request.header("content-type", kind);
        }
        if let Some(text) = body {
            request = request.body(text);
        }
        request
            .send()
            .map_err(|e| SyncError::Drive(format!("Drive did not answer: {e}")))
    }

    /// A 401 is retried once on a fresh access token; a second one is the error.
    fn call(
        &self,
        method: reqwest::Method,
        url: &str,
        content_type: Option<&str>,
        body: Option<&str>,
    ) -> Result<reqwest::blocking::Response> {
        let owned = || body.map(str::to_owned);
        let mut response = self.send(method.clone(), url, content_type, owned())?;
        if response.status().as_u16() == 401 {
            self.auth.refresh()?;
            response = self.send(method, url, content_type, owned())?;
        }
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status().as_u16();
        let detail: String = response
            .text()
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        Err(SyncError::Drive(format!(
            "Drive answered {status}: {detail}"
        )))
    }

    fn json(&self, url: &str) -> Result<Value> {
        self.call(reqwest::Method::GET, url, None, None)?
            .json()
            .map_err(|e| SyncError::Drive(format!("Drive's answer was not JSON: {e}")))
    }
}

impl Drive for HttpDrive {
    fn list(&self) -> Result<Vec<DriveFile>> {
        let mut files = Vec::new();
        let mut page = String::new();
        loop {
            let mut query = vec![
                ("spaces", "appDataFolder"),
                (
                    "fields",
                    "nextPageToken,files(id,name,modifiedTime,createdTime)",
                ),
                ("pageSize", "100"),
            ];
            if !page.is_empty() {
                query.push(("pageToken", &page));
            }
            let body = self.json(&format!("{}/files?{}", self.drive, form(&query)))?;
            for file in body
                .get("files")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let text = |n: &str| {
                    file.get(n)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                files.push(DriveFile {
                    id: text("id"),
                    name: text("name"),
                    created_time: text("createdTime"),
                });
            }
            body.get("nextPageToken")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .clone_into(&mut page);
            if page.is_empty() {
                return Ok(files);
            }
        }
    }

    fn read(&self, id: &str) -> Result<String> {
        self.call(
            reqwest::Method::GET,
            &format!(
                "{}/files/{}?alt=media",
                self.drive,
                crate::model::js::encode_uri_component(id)
            ),
            None,
            None,
        )?
        .text()
        .map_err(|e| SyncError::Drive(format!("Drive's answer could not be read: {e}")))
    }

    fn create(&self, name: &str, text: &str) -> Result<String> {
        let boundary = format!("zclaude{}", crate::model::paths::hex(&random_bytes::<8>()?));
        let meta = json!({ "name": name, "parents": ["appDataFolder"] }).to_string();
        let part = "content-type: application/json; charset=utf-8";
        let body = format!(
            "--{boundary}\r\n{part}\r\n\r\n{meta}\r\n--{boundary}\r\n{part}\r\n\r\n{text}\r\n--{boundary}--\r\n"
        );
        let response = self.call(
            reqwest::Method::POST,
            &format!("{}/files?uploadType=multipart&fields=id", self.upload),
            Some(&format!("multipart/related; boundary={boundary}")),
            Some(&body),
        )?;
        let reply: Value = response
            .json()
            .map_err(|e| SyncError::Drive(format!("Drive's answer was not JSON: {e}")))?;
        reply
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| SyncError::Drive("Drive gave the new file no id".into()))
    }

    fn update(&self, id: &str, text: &str) -> Result<()> {
        self.call(
            reqwest::Method::PATCH,
            &format!(
                "{}/files/{}?uploadType=media",
                self.upload,
                crate::model::js::encode_uri_component(id)
            ),
            Some("application/json; charset=utf-8"),
            Some(text),
        )
        .map(|_| ())
    }

    fn remove(&self, id: &str) -> Result<()> {
        self.call(
            reqwest::Method::DELETE,
            &format!(
                "{}/files/{}",
                self.drive,
                crate::model::js::encode_uri_component(id)
            ),
            None,
            None,
        )
        .map(|_| ())
    }

    fn start_page_token(&self) -> Result<String> {
        let body = self.json(&format!("{}/changes/startPageToken", self.drive))?;
        body.get("startPageToken")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| SyncError::Drive("Drive gave no change token".into()))
    }

    fn changes(&self, page_token: &str) -> Result<Changes> {
        let mut names: Vec<String> = Vec::new();
        let mut next = page_token.to_owned();
        loop {
            let query = form(&[
                ("pageToken", &next),
                ("spaces", "appDataFolder"),
                (
                    "fields",
                    "nextPageToken,newStartPageToken,changes(fileId,removed,file(name))",
                ),
            ]);
            let body = self.json(&format!("{}/changes?{query}", self.drive))?;
            for change in body
                .get("changes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let name = change
                    .pointer("/file/name")
                    .or_else(|| change.get("fileId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            if let Some(token) = body.get("newStartPageToken").and_then(Value::as_str) {
                return Ok(Changes {
                    names,
                    page_token: token.to_owned(),
                });
            }
            body.get("nextPageToken")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    SyncError::Drive("Drive ended the change list without a token".into())
                })?
                .clone_into(&mut next);
        }
    }
}

/// What a finished sign-in holds.
#[derive(Debug, Clone)]
pub struct SignedIn {
    pub refresh_token: String,
    pub email: Option<String>,
}

/// The email in an ID token Google just handed over TLS; its signature needs no check on that path.
fn email_of(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims
        .get("email")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// The query of a pasted redirect address, or of a bare `code=...&state=...`.
#[must_use]
pub fn pasted_query(text: &str) -> Vec<(String, String)> {
    let trimmed = text.trim();
    let query = url::Url::parse(trimmed).map_or_else(
        |_| trimmed.trim_start_matches(['?', '#']).to_owned(),
        |u| u.query().unwrap_or_default().to_owned(),
    );
    url::form_urlencoded::parse(query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// How a sign-in reaches the person: the page to open, where to return to, and a paste route.
pub struct SignInUx<'a> {
    pub on_url: &'a dyn Fn(&str),
    /// A way to take a pasted redirect address (over SSH); `None` for the browser's return only.
    /// It blocks on the terminal, so it runs on a thread nothing waits for.
    pub paste: Option<Box<dyn FnOnce() -> Option<String> + Send>>,
    /// "VS Code" or "the terminal", named on the page the browser lands on.
    pub return_to: &'a str,
    /// The callback's port, fixed for an SSH tunnel (0: any free port).
    pub port: u16,
    pub timeout: Duration,
}

/// Sign in with Google: the consent page's address goes to `on_url`, the answer
/// comes back to a one-time listener on 127.0.0.1 (or is pasted).
pub fn sign_in(home: &Home, env: &Env, mut ux: SignInUx<'_>) -> Result<SignedIn> {
    let client = load_client(home, env)?;
    let verifier = URL_SAFE_NO_PAD.encode(random_bytes::<32>()?);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = URL_SAFE_NO_PAD.encode(random_bytes::<16>()?);
    let listener = std::net::TcpListener::bind(("127.0.0.1", ux.port))
        .map_err(|e| SyncError::local(format!("could not listen for Google's answer: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| SyncError::local(e.to_string()))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}");
    let mut url = url::Url::parse(&client.auth_uri)
        .map_err(|e| SyncError::local(format!("Google's sign-in address is not one: {e}")))?;
    url.query_pairs_mut()
        .append_pair("client_id", &client.client_id)
        .append_pair("redirect_uri", &redirect)
        .append_pair("response_type", "code")
        .append_pair("scope", &SCOPES.join(" "))
        .append_pair("access_type", "offline")
        .append_pair("prompt", "consent")
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    (ux.on_url)(url.as_str());
    let query = wait_for_answer(&listener, &mut ux)?;
    let get = |name: &str| {
        query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    if let Some(error) = get("error") {
        return Err(SyncError::local(format!(
            "Google sign-in was not completed: {error}."
        )));
    }
    if get("state") != Some(state.as_str()) {
        return Err(SyncError::local(
            "The sign-in answer did not match this sign-in; nothing was stored.",
        ));
    }
    let tokens = token_request(
        &client,
        &[
            ("grant_type", "authorization_code"),
            ("code", get("code").unwrap_or_default()),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
        ],
    )?;
    let scopes = tokens
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !scopes.split(' ').any(|s| s == APPDATA_SCOPE) {
        return Err(SyncError::local(
            "zclaude needs access to its own Drive folder to sync; sign in again and leave that box ticked.",
        ));
    }
    let refresh_token = tokens
        .get("refresh_token")
        .and_then(Value::as_str)
        .ok_or_else(|| SyncError::local("Google returned no refresh token; sign in again."))?
        .to_owned();
    Ok(SignedIn {
        refresh_token,
        email: tokens
            .get("id_token")
            .and_then(Value::as_str)
            .and_then(email_of),
    })
}

type Query = Vec<(String, String)>;

/// The first of: the browser's return to the listener, a pasted address, the timeout.
fn wait_for_answer(listener: &std::net::TcpListener, ux: &mut SignInUx<'_>) -> Result<Query> {
    let (tx, rx) = std::sync::mpsc::channel::<Query>();
    let stop = std::sync::atomic::AtomicBool::new(false);
    if let Some(paste) = ux.paste.take() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            if let Some(text) = paste() {
                let _ = tx.send(pasted_query(&text));
            }
        });
    }
    std::thread::scope(|scope| {
        scope.spawn(|| listen_once(listener, ux.return_to, &tx, &stop));
        let answer = rx.recv_timeout(ux.timeout);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        answer.map_err(|_| SyncError::local("the browser did not come back in time"))
    })
}

/// Answer requests until one carries `code` or `error`; others get a 404.
fn listen_once(
    listener: &std::net::TcpListener,
    return_to: &str,
    tx: &std::sync::mpsc::Sender<Query>,
    stop: &std::sync::atomic::AtomicBool,
) {
    use std::io::{BufRead as _, BufReader, Write as _};
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut line = String::new();
        let _ = BufReader::new(&stream).read_line(&mut line);
        let target = line.split(' ').nth(1).unwrap_or("/");
        let query: Query = url::Url::parse(&format!("http://127.0.0.1{target}"))
            .map(|u| {
                u.query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect()
            })
            .unwrap_or_default();
        let ok = query.iter().any(|(k, _)| k == "code");
        if !ok && !query.iter().any(|(k, _)| k == "error") {
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
            );
            continue;
        }
        let page = landing_page(ok, return_to);
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
            page.len()
        );
        let _ = tx.send(query);
        return;
    }
}

/// The page the browser lands on. Signing in is not the end of `sync on`: the
/// first machine still chooses its recovery passphrase and any other is still
/// approved, both back where the command runs, so the page says one step is left.
#[must_use]
pub fn landing_page(ok: bool, return_to: &str) -> String {
    let place: String = return_to
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | '&' | '"'))
        .collect();
    let body = if ok {
        format!(
            "<h1>Almost done</h1><p>zclaude is signed in to Google. Go back to <b>{place}</b> to finish setting up sync:</p>\
<ul><li>on your first machine, choose a recovery passphrase there;</li><li>on any other, approve it from a machine that already syncs.</li></ul>\
<p class=\"quiet\">You can close this tab.</p>"
        )
    } else {
        format!(
            "<h1>Sign-in was not completed</h1><p>Go back to <b>{place}</b> for what to do next.</p>"
        )
    };
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width\"><link rel=\"icon\" href=\"data:,\"><title>zclaude · sign-in</title>\
<style>:root{{color-scheme:light dark}}body{{margin:0;min-height:100vh;display:grid;place-items:center;font:16px/1.5 system-ui,-apple-system,sans-serif;background:Canvas;color:CanvasText}}\
main{{max-width:34em;padding:2em 2.25em;border:1px solid color-mix(in srgb,CanvasText 15%,transparent);border-radius:12px}}h1{{font-size:1.5em;margin:0 0 .5em}}ul{{padding-left:1.2em}}.quiet{{opacity:.6;font-size:.9em;margin-bottom:0}}</style><main>{body}</main>"
    )
}

#[cfg(test)]
mod google_tests;
