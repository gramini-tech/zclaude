//! Short-lived tokens: from the vendor's own command (`az account get-access-token`,
//! `gcloud auth print-access-token`, `aws configure export-credentials`) and from an exchange of
//! the key at a token address (GitHub's token for Copilot, GitLab's direct access). Each is run or
//! made with a time limit, read into a bearer (or the `AWS` credential a signature reads), and kept
//! in memory until shortly before it ends.
//!
//! Blocking, and a command may wait on a sign-in (`az login`, `aws sso login`): called from a
//! thread of the cataloguer's kind, never from the request path, which is handed what is held. An
//! error says what to run.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use http::header;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::models::AGENT;
use super::sigv4::Keys;
use super::table::{Method, Style, Token};

/// How long a command or an exchange may take before it is stopped.
pub const LIMIT: Duration = Duration::from_secs(30);

/// A token is had again this long before it ends.
const MARGIN_MS: f64 = 120_000.0;

/// How long a token is held that said nothing of when it ends: a `gcloud` token lives an hour, an
/// `az` token a little longer.
const UNSAID_MS: f64 = 45.0 * 60_000.0;

/// How long an exchanged token is held when the reply gives no end (GitLab's does not).
const EXCHANGED_MS: f64 = 20.0 * 60_000.0;

/// What is cut of a command's or a reply's text in an error.
const EXCERPT: usize = 240;

/// A token as a request sends it.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    /// A bearer token, or the `AWS` credential as its command printed it ([`Keys::parse`]).
    pub secret: String,
    pub expires_at_ms: Option<f64>,
    /// With no end given, how long it is held from when it was got.
    pub assumed_ms: f64,
    pub got_at_ms: f64,
}

impl Held {
    /// When it stops being good.
    #[must_use]
    pub fn ends_at_ms(&self) -> f64 {
        self.expires_at_ms
            .unwrap_or(self.got_at_ms + self.assumed_ms)
    }

    /// Whether it is time to have it again.
    #[must_use]
    pub fn spent(&self, now_ms: f64) -> bool {
        self.ends_at_ms() - MARGIN_MS <= now_ms
    }
}

/// Where an account's short-lived token comes from, as its row says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source<'a> {
    /// The vendor's own command.
    Command(&'a [&'a str]),
    /// The key exchanged at the token address (filled for the account).
    Exchange(&'a Token, &'a str),
}

impl Source<'_> {
    /// What an error tells the person to run.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Command(argv) => argv.join(" "),
            Self::Exchange(token, _) => format!("{} {}", token.method.word(), token.url),
        }
    }

    /// The token, had now.
    fn fetch(&self, secret: &str, now_ms: f64) -> Result<Held, String> {
        match self {
            Self::Command(argv) => command(argv, LIMIT, now_ms),
            Self::Exchange(token, address) => exchange(token, address, secret, now_ms),
        }
    }
}

impl Method {
    /// As it goes in a sentence.
    const fn word(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// Runs the command with a time limit and reads its token.
///
/// # Errors
///
/// The command did not start, was stopped, failed, or printed nothing cdeck reads.
pub fn command(argv: &[&str], limit: Duration, now_ms: f64) -> Result<Held, String> {
    let stdout = run(argv, limit)?;
    read(argv, &stdout, now_ms)
}

/// The command's output, or why there is none in words that say what to run.
///
/// # Errors
///
/// The command did not start, was stopped, or ended with anything but success.
pub fn run(argv: &[&str], limit: Duration) -> Result<String, String> {
    let Some((program, rest)) = argv.split_first() else {
        return Err("the row's `command` is empty".to_owned());
    };
    let words = argv.join(" ");
    let mut process = Command::new(*program);
    process.args(rest);
    let ran = crate::model::proc::run(&mut process, None, limit).map_err(|error| {
        format!("`{words}` could not be started ({error}); is {program} installed and on the PATH?")
    })?;
    if ran.timed_out {
        return Err(format!(
            "`{words}` took longer than {} s and was stopped; run it yourself to see what it waits for",
            limit.as_secs()
        ));
    }
    if !ran.ok {
        let ended = ran
            .code
            .map_or_else(|| "a signal".to_owned(), |code| format!("exit code {code}"));
        return Err(format!(
            "`{words}` ended with {ended}: {}",
            excerpt(&ran.text())
        ));
    }
    Ok(ran.stdout)
}

/// What a vendor's command printed, as a token.
///
/// # Errors
///
/// The program is not one cdeck reads, or it printed no token.
pub fn read(argv: &[&str], stdout: &str, now_ms: f64) -> Result<Held, String> {
    let program = argv.first().copied().unwrap_or_default();
    let words = argv.join(" ");
    let (json, value) = match program {
        "az" | "aws" => {
            let trimmed = stdout.trim();
            let value: Value = serde_json::from_str(trimmed).map_err(|_| {
                let sign_in = if program == "az" {
                    "az login"
                } else {
                    "aws sso login"
                };
                format!(
                    "`{words}` printed no JSON ({}); run `{sign_in}`, then `{words}` again",
                    excerpt(stdout)
                )
            })?;
            (trimmed, value)
        }
        "gcloud" => {
            let token = stdout
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .ok_or_else(|| {
                    format!(
                        "`{words}` printed nothing; run `gcloud auth login`, then `{words}` again"
                    )
                })?;
            return Ok(Held {
                secret: token.to_owned(),
                expires_at_ms: None,
                assumed_ms: UNSAID_MS,
                got_at_ms: now_ms,
            });
        }
        other => {
            return Err(format!(
                "`{other}` is not a program cdeck reads a token from: a row's `command` starts with `az`, `gcloud` or `aws`"
            ));
        }
    };
    if program == "az" {
        let token = value
            .get("accessToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| {
                format!(
                    "`{words}` gave no access token: {}; run `az login` if it says you are not signed in",
                    excerpt(stdout)
                )
            })?;
        return Ok(Held {
            secret: token.to_owned(),
            expires_at_ms: when(value.get("expires_on"), now_ms),
            assumed_ms: UNSAID_MS,
            got_at_ms: now_ms,
        });
    }
    if Keys::parse(json).is_none() {
        return Err(format!(
            "`{words}` printed no credential (no `AccessKeyId`): {}; run `aws configure` or `aws sso login` if it names none",
            excerpt(stdout)
        ));
    }
    Ok(Held {
        secret: json.to_owned(),
        expires_at_ms: when(value.get("Expiration"), now_ms),
        assumed_ms: UNSAID_MS,
        got_at_ms: now_ms,
    })
}

/// The key had for a token at the row's address.
///
/// # Errors
///
/// The address could not be read, refused the key, or answered no token.
pub fn exchange(token: &Token, address: &str, secret: &str, now_ms: f64) -> Result<Held, String> {
    let named = Source::Exchange(token, address).name();
    let client = reqwest::blocking::Client::builder()
        .timeout(LIMIT)
        .user_agent(AGENT)
        .build()
        .map_err(|error| format!("no HTTP client for {named} ({error})"))?;
    let mut request = match token.method {
        Method::Get => client.get(address),
        Method::Post => client.post(address),
    };
    let grant = token
        .grant
        .as_deref()
        .filter(|grant| !grant.is_empty())
        .unwrap_or("client_credentials");
    let form = |pairs: &[(&str, &str)]| {
        let mut body = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in pairs {
            body.append_pair(name, value);
        }
        body.finish()
    };
    match token.style {
        Style::Bearer => {
            request = request.header(header::AUTHORIZATION, format!("Bearer {secret}"));
            if token.method == Method::Post {
                request = request
                    .header(header::CONTENT_TYPE, "application/json")
                    .body("{}");
            }
        }
        Style::Body => {
            let param = token.param.as_deref().unwrap_or("apikey");
            request = request
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(form(&[("grant_type", grant), (param, secret)]));
        }
        Style::BasicJson => {
            let pair = basic_pair(secret).ok_or_else(|| {
                format!("{named}: the key is not a service key with `clientid` and `clientsecret`")
            })?;
            request = request
                .header(
                    header::AUTHORIZATION,
                    format!(
                        "Basic {}",
                        base64::engine::general_purpose::STANDARD.encode(pair)
                    ),
                )
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(form(&[("grant_type", grant)]));
        }
    }
    let response = request.send().map_err(|error| {
        format!(
            "{named} could not be read ({}); check the network, or the address the account was given",
            error.without_url()
        )
    })?;
    let status = response.status().as_u16();
    let body = response
        .bytes()
        .map_err(|error| format!("{named} was cut short ({})", error.without_url()))?;
    let text = String::from_utf8_lossy(&body);
    let refused = format!(
        "{named} answered {status}: {}; check the key or the sign-in",
        excerpt(&text)
    );
    if !(200..300).contains(&status) {
        return Err(refused);
    }
    let value: Value = serde_json::from_slice(&body).map_err(|_| {
        format!(
            "{named} answered something that is not JSON: {}",
            excerpt(&text)
        )
    })?;
    let found = value
        .get(token.field.as_str())
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|found| !found.is_empty())
        .ok_or_else(|| format!("{named} gave no `{}`: {}", token.field, excerpt(&text)))?;
    let ends = token
        .expires
        .as_deref()
        .and_then(|field| value.get(field))
        .and_then(|value| when(Some(value), now_ms));
    Ok(Held {
        secret: found.to_owned(),
        expires_at_ms: ends,
        assumed_ms: EXCHANGED_MS,
        got_at_ms: now_ms,
    })
}

/// A service key's two fields as `clientid:clientsecret`.
fn basic_pair(secret: &str) -> Option<String> {
    let value: Value = serde_json::from_str(secret.trim()).ok()?;
    let field = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|found| !found.is_empty())
    };
    Some(format!("{}:{}", field("clientid")?, field("clientsecret")?))
}

/// When a token ends, as its reply says: an epoch in seconds or milliseconds, a number of
/// seconds, or a date (`AWS` and `az` write theirs in more than one shape).
#[must_use]
#[allow(clippy::cast_precision_loss)] // whole epoch milliseconds, far below 2^53
pub fn when(value: Option<&Value>, now_ms: f64) -> Option<f64> {
    let number = |n: f64| {
        if n > 1e11 {
            Some(n)
        } else if n * 1000.0 > now_ms {
            Some(n * 1000.0)
        } else {
            Some(now_ms + n * 1000.0)
        }
    };
    let millis = |at: chrono::DateTime<chrono::FixedOffset>| Some(at.timestamp_millis() as f64);
    match value? {
        Value::Number(n) => n
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .and_then(number),
        Value::String(text) => {
            let text = text.trim();
            if let Ok(at) = chrono::DateTime::parse_from_rfc3339(text) {
                return millis(at);
            }
            let fixed = format!("{}Z", text.replace(' ', "T"));
            if let Ok(at) = chrono::DateTime::parse_from_rfc3339(&fixed) {
                return millis(at);
            }
            text.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && *n >= 0.0)
                .and_then(number)
        }
        _ => None,
    }
}

/// Tokens held in memory, one per account.
#[derive(Debug, Default)]
pub struct Tokens {
    held: Mutex<BTreeMap<String, (String, Held)>>,
}

impl Tokens {
    /// A cache of its own (tests); the daemon has one for the process ([`Tokens::shared`]).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            held: Mutex::new(BTreeMap::new()),
        }
    }

    /// The one cache of the process.
    #[must_use]
    pub fn shared() -> &'static Self {
        static SHARED: OnceLock<Tokens> = OnceLock::new();
        SHARED.get_or_init(Self::new)
    }

    /// The secret a request of `account` is sent with: what is held while it is good, else the
    /// token had again (blocking).
    ///
    /// # Errors
    ///
    /// The token could not be had; the message says what to run.
    pub fn get(
        &self,
        account: &str,
        source: &Source<'_>,
        secret: &str,
        now_ms: f64,
    ) -> Result<String, String> {
        let marks = format!(
            "{}\n{}",
            crate::model::paths::hex(&Sha256::digest(secret.as_bytes())),
            source.name()
        );
        self.get_with(account, &marks, now_ms, || source.fetch(secret, now_ms))
    }

    /// [`Self::get`] over a fetch given, so a rule is tested without a vendor's command.
    fn get_with(
        &self,
        account: &str,
        marks: &str,
        now_ms: f64,
        fetch: impl FnOnce() -> Result<Held, String>,
    ) -> Result<String, String> {
        let held = self
            .held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((for_marks, token)) = held.get(account)
            && for_marks == marks
            && !token.spent(now_ms)
        {
            return Ok(token.secret.clone());
        }
        drop(held);
        // Nothing is held across the fetch: two threads of one account may both fetch, and each
        // keeps what it got, which is still a good token.
        let token = fetch()?;
        let secret = token.secret.clone();
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(account.to_owned(), (marks.to_owned(), token));
        Ok(secret)
    }

    /// Forget `account`'s token (it was refused, or the account changed).
    pub fn forget(&self, account: &str) {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(account);
    }

    /// Forget everything held.
    pub fn clear(&self) {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

/// The first words of a text, on one line.
fn excerpt(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (at, c) in flat.chars().enumerate() {
        if at >= EXCERPT {
            let _ = write!(out, "...");
            break;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testkit::{Answer, http_server};
    use crate::model::usage::iso_ms;

    fn token(style: Style, method: Method, field: &str, expires: Option<&str>) -> Token {
        Token {
            url: String::new(),
            style,
            method,
            grant: Some("client_credentials".to_owned()),
            param: Some("apikey".to_owned()),
            field: field.to_owned(),
            expires: expires.map(str::to_owned),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_fails_hangs_or_is_missing_says_what_to_run() {
        let failed = run(
            &["sh", "-c", "echo 'Please run az login' >&2; exit 1"],
            LIMIT,
        )
        .unwrap_err();
        assert!(
            failed.contains("exit code 1") && failed.contains("az login"),
            "{failed}"
        );
        let hung = run(&["sleep", "5"], Duration::from_millis(200)).unwrap_err();
        assert!(
            hung.contains("took longer than") && hung.contains("`sleep 5`"),
            "{hung}"
        );
        let missing = run(&["/nonexistent/program-xyz"], LIMIT).unwrap_err();
        assert!(missing.contains("installed"), "{missing}");
        assert!(run(&[], LIMIT).unwrap_err().contains("empty"));
        let ok = run(&["sh", "-c", "printf 'out'; printf 'err' >&2"], LIMIT).unwrap();
        assert_eq!(ok, "out");
    }

    #[test]
    fn each_program_is_read_as_it_prints_its_token() {
        let az = read(
            &["az", "account", "get-access-token", "--resource", "x"],
            r#"{"accessToken": "tok-az", "expires_on": 1798000000, "subscription": "s"}"#,
            1_000.0,
        )
        .unwrap();
        assert_eq!(az.secret, "tok-az");
        assert_eq!(az.expires_at_ms, Some(1_798_000_000_000.0));
        assert!(!az.spent(1_798_000_000_000.0 - MARGIN_MS - 1.0));
        assert!(az.spent(1_798_000_000_000.0 - MARGIN_MS + 1.0));
        assert_eq!(
            read(
                &["az", "account", "get-access-token"],
                r#"{"accessToken":"t","expires_on":"2026-12-24 15:03:21.000000"}"#,
                0.0
            )
            .unwrap()
            .expires_at_ms,
            iso_ms("2026-12-24T15:03:21.000Z")
        );
        let silent = read(&["az", "account", "get-access-token"], "", 0.0).unwrap_err();
        assert!(
            silent.contains("`az account get-access-token`") && silent.contains("az login"),
            "{silent}"
        );
        let no_token = read(
            &["az", "account", "get-access-token"],
            r#"{"subscription":"s"}"#,
            0.0,
        )
        .unwrap_err();
        assert!(no_token.contains("gave no access token"), "{no_token}");
        let gcloud = read(
            &["gcloud", "auth", "print-access-token"],
            "\n  ya29.a0-ar\n\n",
            10.0,
        )
        .unwrap();
        assert_eq!(gcloud.secret, "ya29.a0-ar");
        assert_eq!(
            gcloud.ends_at_ms(),
            10.0 + UNSAID_MS,
            "nothing says when it ends"
        );
        assert!(
            read(&["gcloud", "auth", "print-access-token"], " \n", 0.0)
                .unwrap_err()
                .contains("gcloud auth login")
        );
        let aws = read(
            &["aws", "configure", "export-credentials"],
            "{\n  \"AccessKeyId\": \"AKIA1\",\n  \"SecretAccessKey\": \"s\",\n  \"SessionToken\": \"st\",\n  \"Expiration\": \"2026-12-25T00:00:00Z\"\n}",
            0.0,
        )
        .unwrap();
        assert!(Keys::parse(&aws.secret).is_some_and(|k| k.session.as_deref() == Some("st")));
        assert_eq!(aws.expires_at_ms, iso_ms("2026-12-25T00:00:00.000Z"));
        let no_cred = read(&["aws", "configure", "export-credentials"], "{}", 0.0).unwrap_err();
        assert!(no_cred.contains("aws sso login"), "{no_cred}");
        assert!(
            read(&["flurb", "token"], "x", 0.0)
                .unwrap_err()
                .contains("not a program")
        );
    }

    #[test]
    fn an_exchange_asks_in_each_style_and_reads_the_reply() {
        let (base, log) = http_server(|seen| match seen.path() {
            "/copilot_internal/v2/token" => Answer::ok(
                &serde_json::json!({"token": "copilot-jwt", "expires_at": "2026-12-25T00:00:00Z"}),
            ),
            "/direct_access" => {
                Answer::ok(&serde_json::json!({"token": "gl-token", "headers": {}}))
            }
            "/iam/identity/token" => {
                Answer::ok(&serde_json::json!({"access_token": "iam-token", "expires_in": 3600}))
            }
            "/oauth/token" => {
                Answer::ok(&serde_json::json!({"access_token": "sap-token", "expires_in": 1799}))
            }
            _ => Answer::status(404, "{}"),
        });
        let at = |path: &str| format!("{base}{path}");

        let got = exchange(
            &token(Style::Bearer, Method::Get, "token", Some("expires_at")),
            &at("/copilot_internal/v2/token"),
            "gh-oauth",
            0.0,
        )
        .unwrap();
        assert_eq!(got.secret, "copilot-jwt");
        assert_eq!(got.expires_at_ms, iso_ms("2026-12-25T00:00:00.000Z"));
        let seen = log.lock().unwrap().remove(0);
        assert_eq!(
            (seen.method.as_str(), seen.header("authorization")),
            ("GET", Some("Bearer gh-oauth"))
        );
        assert_eq!(
            seen.header("user-agent"),
            Some(AGENT),
            "nothing but a generic agent"
        );

        let got = exchange(
            &token(Style::Bearer, Method::Post, "token", None),
            &at("/direct_access"),
            "gl-oauth",
            0.0,
        )
        .unwrap();
        assert_eq!(
            (got.secret.as_str(), got.ends_at_ms()),
            ("gl-token", EXCHANGED_MS)
        );
        let seen = log.lock().unwrap().remove(0);
        assert_eq!((seen.method.as_str(), seen.body.as_str()), ("POST", "{}"));

        let mut body = token(
            Style::Body,
            Method::Post,
            "access_token",
            Some("expires_in"),
        );
        body.grant = Some("urn:ibm:params:oauth:grant-type:apikey".to_owned());
        body.param = Some("apikey".to_owned());
        let now = 1_797_000_000_000.0;
        let got = exchange(&body, &at("/iam/identity/token"), "ibm-key", now).unwrap();
        assert_eq!(
            (got.secret.as_str(), got.expires_at_ms),
            ("iam-token", Some(now + 3_600_000.0)),
            "a small number is how long it lasts"
        );
        let seen = log.lock().unwrap().remove(0);
        assert_eq!(
            seen.form("grant_type").as_deref(),
            Some("urn:ibm:params:oauth:grant-type:apikey")
        );
        assert_eq!(seen.form("apikey").as_deref(), Some("ibm-key"));

        let got = exchange(
            &token(
                Style::BasicJson,
                Method::Post,
                "access_token",
                Some("expires_in"),
            ),
            &at("/oauth/token"),
            r#"{"clientid":"id-1","clientsecret":"pw &2"}"#,
            now,
        )
        .unwrap();
        assert_eq!(
            (got.secret.as_str(), got.expires_at_ms),
            ("sap-token", Some(now + 1_799_000.0))
        );
        let seen = log.lock().unwrap().remove(0);
        let pair = base64::engine::general_purpose::STANDARD.encode("id-1:pw &2");
        assert_eq!(
            seen.header("authorization"),
            Some(format!("Basic {pair}").as_str())
        );
        assert_eq!(
            seen.form("grant_type").as_deref(),
            Some("client_credentials")
        );
    }

    #[test]
    fn an_exchange_says_what_was_refused() {
        let (base, _) = http_server(|seen| match seen.path() {
            "/refused" => Answer::status(401, r#"{"message":"Bad credentials"}"#),
            _ => Answer::ok(&serde_json::json!({"other": 1})),
        });
        let at = |path: &str| format!("{base}{path}");
        let refused = exchange(
            &token(Style::Bearer, Method::Get, "token", None),
            &at("/refused"),
            "k",
            0.0,
        )
        .unwrap_err();
        assert!(
            refused.contains("401")
                && refused.contains("Bad credentials")
                && refused.contains("check the key"),
            "{refused}"
        );
        let none = exchange(
            &token(Style::Bearer, Method::Get, "token", None),
            &at("/empty"),
            "k",
            0.0,
        )
        .unwrap_err();
        assert!(none.contains("no `token`"), "{none}");
        let not_key = exchange(
            &token(Style::BasicJson, Method::Post, "access_token", None),
            &at("/oauth/token"),
            "plain-key",
            0.0,
        )
        .unwrap_err();
        assert!(not_key.contains("clientid"), "{not_key}");
        let away = exchange(
            &token(Style::Bearer, Method::Get, "token", None),
            "http://127.0.0.1:9/token",
            "k",
            0.0,
        )
        .unwrap_err();
        assert!(away.contains("could not be read"), "{away}");
    }

    #[test]
    fn a_token_is_kept_until_shortly_before_it_ends() {
        let tokens = Tokens::new();
        let fetches = std::cell::Cell::new(0u32);
        let fetch = || {
            fetches.set(fetches.get() + 1);
            Ok(Held {
                secret: "tok".to_owned(),
                expires_at_ms: Some(3_700_000.0),
                assumed_ms: UNSAID_MS,
                got_at_ms: 100_000.0,
            })
        };
        assert_eq!(
            tokens.get_with("roomy", "marks", 100_000.0, fetch).unwrap(),
            "tok"
        );
        assert_eq!(
            tokens
                .get_with("roomy", "marks", 3_700_000.0 - MARGIN_MS - 1.0, fetch)
                .unwrap(),
            "tok"
        );
        assert_eq!(fetches.get(), 1, "held while it is good");
        tokens
            .get_with("roomy", "marks", 3_700_000.0 - MARGIN_MS + 1.0, fetch)
            .unwrap();
        assert_eq!(fetches.get(), 2, "had again shortly before it ends");
        tokens
            .get_with("roomy", "other marks", 100_000.0, fetch)
            .unwrap();
        assert_eq!(fetches.get(), 3, "another key, another token");
        tokens
            .get_with("other account", "marks", 100_000.0, fetch)
            .unwrap();
        assert_eq!(fetches.get(), 4, "one per account");
        tokens.forget("roomy");
        tokens
            .get_with("roomy", "marks", 100_000.0, || {
                Err("the command failed".to_owned())
            })
            .unwrap_err();
        assert_eq!(fetches.get(), 4, "a failure holds nothing");
        tokens.clear();
        let unsaid = Tokens::new();
        let unsaid_fetch = || {
            Ok(Held {
                secret: "g".to_owned(),
                expires_at_ms: None,
                assumed_ms: UNSAID_MS,
                got_at_ms: 0.0,
            })
        };
        unsaid.get_with("a", "m", 0.0, unsaid_fetch).unwrap();
        unsaid
            .get_with("a", "m", UNSAID_MS - MARGIN_MS, unsaid_fetch)
            .unwrap();
        assert_eq!(
            when(Some(&serde_json::json!(1_798_000_000_000_u64)), 0.0),
            Some(1_798_000_000_000.0),
            "milliseconds"
        );
        assert_eq!(
            when(Some(&serde_json::json!(3600)), 1_797_000_000_000.0),
            Some(1_797_003_600_000.0),
            "seconds, while the clock is real"
        );
        assert_eq!(when(Some(&serde_json::json!(-5)), 0.0), None);
        assert_eq!(when(Some(&serde_json::Value::Null), 0.0), None);
        assert_eq!(when(None, 0.0), None);
        assert_eq!(excerpt("a\n b  c "), "a b c");
    }
}
