//! The device flow (RFC 8628): ask for a code, show it to the person, and poll until the
//! company says it was approved, refused, left too long, or polled too fast.

use std::time::{Duration, Instant};

use crate::model::time::now_ms;
use serde_json::Value;

use super::http::{Body, CALL, Reply, Request, send};
use super::login::{Tokens, pairs};
use super::{Fault, Options, Row, Urls};

/// RFC 8628's grant type, spelled out on every poll.
pub const GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// A code lives this long when the company does not say (GitHub's default).
const CODE_LIVES_SECS: u64 = 900;
/// Polls this often when the company does not say (xAI's floor).
const POLL_EVERY_SECS: u64 = 5;
/// Bad answers in a row that are borne, since the person is still typing.
const PATIENCE: u8 = 3;

/// What the person is shown, and what the poll needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    pub device_code: String,
    /// The short code the person types at [`Code::verification_uri`].
    pub user_code: String,
    pub verification_uri: String,
    /// The page with the code filled in, when the company gives one.
    pub verification_uri_complete: Option<String>,
    /// When the code stops working, in epoch milliseconds.
    pub expires_at_ms: i64,
    /// How often the company allows a poll.
    pub interval: Duration,
}

/// Ask for a device code. The client id and scope go as a form, which both GitHub's and
/// xAI's device endpoints take, with the row's own parameters beside them (`referrer`).
pub fn request(row: &Row, urls: &Urls, client_id: &str, options: &Options) -> Result<Code, Fault> {
    let Some(endpoint) = urls.device_code.as_deref().filter(|u| !u.is_empty()) else {
        return Err(Fault::Needs(format!(
            "{} has no device sign-in.",
            row.label
        )));
    };
    let mut body = Body::form(&[("client_id", client_id), ("scope", row.scope)]);
    body.0.extend(
        row.extra
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
    );
    let reply = send(&Request::post_form(endpoint, body), CALL)?;
    if !reply.ok() {
        return Err(Fault::Again(format!(
            "{} refused the device sign-in: {}",
            row.label,
            Failure::of(&reply).text(reply.status)
        )));
    }
    let value = reply.json().ok_or_else(|| {
        Fault::Later(format!(
            "{} answered the device sign-in with something that is not JSON.",
            row.label
        ))
    })?;
    Code::parse(&value, options).ok_or_else(|| {
        Fault::Later(format!(
            "{} answered the device sign-in without a code.",
            row.label
        ))
    })
}

impl Code {
    /// The code in a device authorization answer.
    fn parse(value: &Value, options: &Options) -> Option<Self> {
        let text = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let seconds = |name: &str, fallback: u64| {
            value
                .get(name)
                .and_then(super::login::seconds)
                .unwrap_or(fallback)
        };
        Some(Self {
            verification_uri_complete: text("verification_uri_complete"),
            expires_at_ms: now_ms().saturating_add(
                i64::try_from(seconds("expires_in", CODE_LIVES_SECS) * 1000).unwrap_or(i64::MAX),
            ),
            interval: Duration::from_secs(seconds("interval", POLL_EVERY_SECS))
                .max(options.min_poll),
            device_code: text("device_code")?,
            user_code: text("user_code")?,
            verification_uri: text("verification_uri")?,
        })
    }
}

/// An error answer, as JSON or as a form (`error=slow_down&interval=10`).
struct Failure {
    error: String,
    description: Option<String>,
    interval: Option<u64>,
}

impl Failure {
    fn of(reply: &Reply) -> Self {
        let pairs = pairs(reply);
        let get = |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        Self {
            error: get("error").unwrap_or_default(),
            description: get("error_description"),
            interval: get("interval").and_then(|value| value.parse().ok()),
        }
    }

    /// What to tell the person: the description, else the code, else the status.
    fn text(&self, status: u16) -> String {
        self.description
            .clone()
            .or_else(|| (!self.error.is_empty()).then(|| self.error.clone()))
            .unwrap_or_else(|| format!("HTTP {status}"))
    }
}

/// What one poll's answer means.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Pending,
    Slower(Option<Duration>),
    Done(Tokens),
    Again(String),
    Later(String),
}

fn step(reply: &Reply) -> Step {
    if let Some(tokens) = Tokens::from_reply(reply) {
        return Step::Done(tokens);
    }
    if reply.status >= 500 {
        return Step::Later(format!("HTTP {}", reply.status));
    }
    let failure = Failure::of(reply);
    if failure.error.is_empty() {
        return Step::Later(if reply.ok() {
            "an answer with no access token".to_owned()
        } else {
            format!("HTTP {}", reply.status)
        });
    }
    let description = failure
        .description
        .clone()
        .map_or_else(String::new, |d| format!(": {d}"));
    match failure.error.as_str() {
        "authorization_pending" => Step::Pending,
        "slow_down" => Step::Slower(failure.interval.map(Duration::from_secs)),
        "expired_token" => Step::Again(EXPIRED.to_owned()),
        "access_denied" | "authorization_denied" => Step::Again(DENIED.to_owned()),
        other => Step::Again(format!("{other}{description}")),
    }
}

const EXPIRED: &str = "The code expired before it was approved. Start the sign-in again.";
const DENIED: &str = "The sign-in was denied in the browser.";

/// Poll until the code is approved. Each poll waits first, and never sooner than the
/// company asked; `slow_down` lengthens every wait after it.
pub fn poll(
    row: &Row,
    urls: &Urls,
    client_id: &str,
    code: &Code,
    options: &Options,
    cancel: &dyn Fn() -> bool,
) -> Result<Tokens, Fault> {
    let started = Instant::now();
    let mut wait = code.interval.max(options.min_poll) + options.safety;
    let mut bad = 0u8;
    loop {
        if let Some(fault) = options.over(started, cancel) {
            return Err(fault);
        }
        if now_ms() >= code.expires_at_ms {
            return Err(Fault::Again(EXPIRED.to_owned()));
        }
        std::thread::sleep(wait);
        let body = Body::form(&[
            ("client_id", client_id),
            ("device_code", code.device_code.as_str()),
            ("grant_type", GRANT),
        ]);
        let next = match send(&Request::post_form(&urls.token, body), CALL) {
            Ok(reply) => step(&reply),
            Err(fault) => Step::Later(fault.to_string()),
        };
        bad = if matches!(next, Step::Later(_)) {
            bad + 1
        } else {
            0
        };
        match next {
            Step::Slower(interval) => {
                wait = interval.map_or(wait, |given| given.max(wait)) + options.slow_down;
            }
            Step::Done(tokens) => return Ok(tokens),
            Step::Again(message) => return Err(Fault::Again(message)),
            Step::Later(detail) if bad >= PATIENCE => {
                return Err(Fault::Later(format!(
                    "{} did not answer the sign-in poll ({detail}). Try again later.",
                    row.label
                )));
            }
            Step::Pending | Step::Later(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::model::testkit::{Answer, Requests, Seen, http_server};

    /// A stand-in device server: the code request gets GitHub's answer, each poll gets the
    /// next scripted `(status, body)`, the last one repeating.
    fn stand_in(answers: Vec<(u16, &'static str)>) -> (Urls, Requests) {
        let script = Arc::new(Mutex::new(VecDeque::from(answers)));
        let (base, seen) = http_server(move |ask| {
            let (status, body) = if ask.path().ends_with("/device/code") {
                (200, CODE)
            } else {
                let mut script = script.lock().unwrap();
                let next = script
                    .pop_front()
                    .unwrap_or((200, r#"{"error":"authorization_pending"}"#));
                script.push_back(next);
                next
            };
            Answer::status(status, body)
        });
        (
            super::super::row("github-copilot")
                .unwrap()
                .urls(None)
                .at(&base),
            seen,
        )
    }

    const CODE: &str = r#"{"device_code":"dc-1","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","verification_uri_complete":"https://github.com/login/device?user_code=WDJB-MJHT","expires_in":900,"interval":0}"#;
    const GRANTED: (u16, &str) = (
        200,
        r#"{"access_token":"gho_1","token_type":"bearer","scope":"read:user"}"#,
    );

    fn fast() -> Options {
        Options {
            timeout: Duration::from_secs(5),
            min_poll: Duration::from_millis(5),
            safety: Duration::ZERO,
            slow_down: Duration::from_millis(5),
        }
    }

    fn copilot() -> &'static Row {
        super::super::row("github-copilot").unwrap()
    }

    fn count(seen: &Requests, path: &str) -> usize {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|ask| ask.path() == path)
            .count()
    }

    #[test]
    fn a_code_is_asked_for_and_the_poll_bears_pending_and_slow_down_until_it_succeeds() {
        let (urls, seen) = stand_in(vec![
            (200, r#"{"error":"authorization_pending"}"#),
            (400, r#"{"error":"slow_down","interval":0}"#),
            GRANTED,
        ]);
        let options = fast();
        let code = request(copilot(), &urls, "Iv1.ours", &options).unwrap();
        assert_eq!(code.user_code, "WDJB-MJHT");
        assert_eq!(
            code.interval,
            Duration::from_millis(5),
            "the server said 0, so the floor holds"
        );
        assert!(code.expires_at_ms > now_ms() + 800_000);
        let tokens = poll(copilot(), &urls, "Iv1.ours", &code, &options, &|| false).unwrap();
        assert_eq!(tokens.access_token.as_deref(), Some("gho_1"));
        assert!(tokens.refresh_token.is_none() && tokens.expires_in.is_none());
        let asked: Vec<Seen> = seen.lock().unwrap().clone();
        assert_eq!(asked.len(), 4, "one code request, three polls");
        let first = &asked[0];
        assert_eq!(
            (first.method.as_str(), first.path()),
            ("POST", "/login/device/code")
        );
        assert_eq!(first.form("client_id").as_deref(), Some("Iv1.ours"));
        assert_eq!(first.form("scope").as_deref(), Some("read:user"));
        assert_eq!(first.header("accept"), Some("application/json"));
        assert!(first.header("user-agent").unwrap().starts_with("cdeck/"));
        for asked in asked.iter().skip(1) {
            assert_eq!(asked.path(), "/login/oauth/access_token");
            assert_eq!(asked.form("device_code").as_deref(), Some("dc-1"));
            assert_eq!(asked.form("grant_type").as_deref(), Some(GRANT));
            assert!(
                asked.form("client_secret").is_none(),
                "a public client sends no secret"
            );
        }
    }

    #[test]
    fn an_expired_code_a_denied_consent_and_an_unknown_error_each_end_the_sign_in() {
        for (answer, expected) in [
            (r#"{"error":"expired_token"}"#, EXPIRED),
            (r#"{"error":"access_denied"}"#, DENIED),
            (r#"{"error":"authorization_denied"}"#, DENIED),
            (
                r#"{"error":"unsupported_grant_type","error_description":"wrong grant"}"#,
                "unsupported_grant_type: wrong grant",
            ),
        ] {
            let (urls, _) = stand_in(vec![(400, answer)]);
            let code = request(copilot(), &urls, "Iv1.ours", &fast()).unwrap();
            assert_eq!(
                poll(copilot(), &urls, "Iv1.ours", &code, &fast(), &|| false),
                Err(Fault::Again(expected.to_owned()))
            );
        }
        let (urls, _) = stand_in(vec![(400, "error=access_denied&error_description=nope")]);
        let code = request(copilot(), &urls, "Iv1.ours", &fast()).unwrap();
        assert_eq!(
            poll(copilot(), &urls, "Iv1.ours", &code, &fast(), &|| false),
            Err(Fault::Again(DENIED.to_owned())),
            "a form-encoded error is read the same"
        );
    }

    #[test]
    fn a_code_that_ran_out_of_time_or_a_cancel_stops_the_poll() {
        let (urls, seen) = stand_in(vec![]);
        let code = request(copilot(), &urls, "Iv1.ours", &fast()).unwrap();
        let stale = Code {
            expires_at_ms: now_ms() - 1,
            ..code.clone()
        };
        assert_eq!(
            poll(copilot(), &urls, "Iv1.ours", &stale, &fast(), &|| false),
            Err(Fault::Again(EXPIRED.to_owned()))
        );
        assert_eq!(seen.lock().unwrap().len(), 1, "no poll for a dead code");
        let stop = AtomicBool::new(false);
        assert_eq!(
            poll(copilot(), &urls, "Iv1.ours", &code, &fast(), &|| stop
                .swap(true, Ordering::Relaxed)),
            Err(Fault::Cancelled),
            "cancelled at the second look"
        );
        assert_eq!(count(&seen, "/login/oauth/access_token"), 1);
    }

    #[test]
    fn a_company_that_misanswers_twice_is_borne_and_one_that_never_answers_is_try_later() {
        let (urls, seen) = stand_in(vec![
            (503, "busy"),
            (502, ""),
            (200, r#"{"access_token":"gho_2"}"#),
        ]);
        let code = request(copilot(), &urls, "Iv1.ours", &fast()).unwrap();
        let tokens = poll(copilot(), &urls, "Iv1.ours", &code, &fast(), &|| false).unwrap();
        assert_eq!(tokens.access_token.as_deref(), Some("gho_2"));
        assert_eq!(count(&seen, "/login/oauth/access_token"), 3);
        let (urls, seen) = stand_in(vec![(502, "bad gateway")]);
        let code = request(copilot(), &urls, "Iv1.ours", &fast()).unwrap();
        assert_eq!(
            poll(copilot(), &urls, "Iv1.ours", &code, &fast(), &|| false),
            Err(Fault::Later(
                "GitHub Copilot did not answer the sign-in poll (HTTP 502). Try again later."
                    .into()
            ))
        );
        assert_eq!(
            count(&seen, "/login/oauth/access_token"),
            3,
            "three bad answers, then it gives up"
        );
    }

    #[test]
    fn xai_is_asked_under_its_public_id_with_cdecks_name_and_a_refused_flow_is_said() {
        let script = Arc::new(Mutex::new(VecDeque::from(vec![(
            200,
            r#"{"access_token":"xai_1"}"#,
        )])));
        let (base, seen) = http_server(move |ask| {
            let (status, body) = if ask.path().ends_with("/device/code") {
                (200, CODE)
            } else {
                script.lock().unwrap().pop_front().unwrap()
            };
            Answer::status(status, body)
        });
        let xai = super::super::row("xai").unwrap();
        let urls = xai.urls(None).at(&base);
        let code = request(xai, &urls, "b1a00492-073a-47ea-816f-4c329264a828", &fast()).unwrap();
        assert_eq!(
            code.verification_uri_complete.as_deref(),
            Some("https://github.com/login/device?user_code=WDJB-MJHT")
        );
        let asked = seen.lock().unwrap();
        assert_eq!(
            (asked[0].path(), asked[0].form("referrer").as_deref()),
            ("/oauth2/device/code", Some("cdeck"))
        );
        assert_eq!(
            asked[0].form("scope").as_deref(),
            Some("openid profile email offline_access grok-cli:access api:access")
        );
        drop(asked);
        assert_eq!(
            poll(
                xai,
                &urls,
                "b1a00492-073a-47ea-816f-4c329264a828",
                &code,
                &fast(),
                &|| false
            )
            .unwrap()
            .access_token
            .as_deref(),
            Some("xai_1")
        );
        let (off, _) = http_server(|_| Answer::status(404, r#"{"error":"device_flow_disabled"}"#));
        let urls = copilot().urls(None).at(&off);
        assert_eq!(
            request(copilot(), &urls, "Iv1.ours", &fast()),
            Err(Fault::Again(
                "GitHub Copilot refused the device sign-in: device_flow_disabled".into()
            ))
        );
        assert_eq!(
            request(
                copilot(),
                &Urls {
                    device_code: None,
                    ..urls
                },
                "Iv1.ours",
                &fast()
            ),
            Err(Fault::Needs("GitHub Copilot has no device sign-in.".into()))
        );
        let (blank, _) = http_server(|_| Answer::status(200, r#"{"interval":5}"#));
        let urls = copilot().urls(None).at(&blank);
        assert_eq!(
            request(copilot(), &urls, "Iv1.ours", &fast()),
            Err(Fault::Later(
                "GitHub Copilot answered the device sign-in without a code.".into()
            ))
        );
    }
}
