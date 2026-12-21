//! The attempt loop (Node's handler.js `runAttempts` and `attemptOnce`, port
//! spec 2.5-2.7): pick a target, send the request there with the right login,
//! betas and body, decide from the answer whether to serve it, surface it,
//! pace and retry on the same target, or sit the target out and move on. At
//! most four distinct targets; nothing is committed to the client until the
//! loop has an answer to give.

use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderMap, Method};
use serde_json::{Value, json};

use crate::router::classify::Request;
use crate::router::headers::{self, Credential};
use crate::router::helpers::{Helper, alternate_decision, helper_body};
use crate::router::retry::{self, Action, Burst, Decision, Outcome, Scope};
use crate::router::select::{Ask, Resolved};

/// The most distinct targets one request tries.
pub const MAX_TARGETS: usize = 4;
const OAUTH_BETA: &str = "oauth-2025-04-20";
const CONTEXT_1M_BETA: &str = "context-1m-2025-08-07";
const THINKING_BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// Logins the router may spend (read only; it never refreshes one).
pub trait Logins: Send + Sync {
    /// A profile's access token, or why there is none.
    fn token(&self, profile: &str) -> Result<String, String>;

    /// A Z.ai profile's API key (the first Z.ai profile when none is named).
    fn zai_key(&self, profile: Option<&str>) -> Result<String, String> {
        Err(format!(
            "no Z.ai key for {}",
            profile.unwrap_or("any profile")
        ))
    }

    /// The Z.ai model a selector (`latest`, `latest:fast`) names now, from the catalogue.
    fn zai_model(&self, _selector: &str) -> Option<String> {
        None
    }

    /// Where Z.ai's Anthropic-compatible API is.
    fn zai_base(&self) -> String {
        "https://api.z.ai/api/anthropic".into()
    }

    /// Anthropic refused this token (a 401): it is never answered from memory again, so
    /// `token` reads the profile's login afresh until a newer one is there. No default: an
    /// implementation that dropped this resent the dead token (21 Dec 2026).
    fn refuse(&self, token: &str);

    /// Whether a login is being renewed right now: the server retires the old token before the
    /// new one is stored, and the credentials lock is held across both.
    fn renewing(&self) -> bool;

    /// File the quota a reply reported under the account that answered (a
    /// profile, or `None` for the default login). Never blocks the request.
    fn observe(&self, _owner: Option<&str>, _headers: &HeaderMap) {}
}

/// How long a renewal under way is waited for: its request's own timeout, and the store's write.
const RENEWAL_WAIT: Duration = Duration::from_secs(15);
/// How long a new token is waited for when nothing of zclaude's is renewing: Claude Code
/// refreshes a profile it runs on itself, and stores the token a moment after the server's answer.
const STORE_WAIT: Duration = Duration::from_secs(1);
const LOGIN_POLL: Duration = Duration::from_millis(250);
/// Newer tokens one request tries on one account.
const MAX_RENEWED: u64 = 3;
/// How long an account whose login was refused sits out. Only a newer token brings it back, and
/// looking for one costs a local read and at most one refused request, so it is looked for often.
const REFUSED_LOGIN_MS: u64 = 30_000;

/// The token that replaced a refused one, once it is stored; `None` when there is no newer one.
pub async fn renewed(logins: &dyn Logins, profile: &str, refused: &str) -> Option<String> {
    logins.refuse(refused);
    let started = Instant::now();
    loop {
        // Asked before the read: a renewal that had ended by then has stored its token.
        let renewing = logins.renewing();
        if let Ok(token) = logins.token(profile)
            && token != refused
        {
            tracing::info!(profile, "a refused token had been renewed");
            return Some(token);
        }
        let limit = if renewing { RENEWAL_WAIT } else { STORE_WAIT };
        if started.elapsed() >= limit {
            return None;
        }
        tokio::time::sleep(LOGIN_POLL).await;
    }
}

/// The body a target is sent (Node's `rewriteBody` for session and account
/// targets): the model as normalised, and for an account, thinking from
/// another organization dropped rather than refused. `None`: send the bytes
/// the client sent.
#[must_use]
pub fn rewrite_body(parsed: &Value, target: &Resolved, normalized: &str) -> Option<Value> {
    let object = parsed.as_object()?;
    let mut next = object.clone();
    let mut changed = false;
    let wanted = match target {
        Resolved::Anthropic {
            model: Some(model), ..
        } => model.clone(),
        _ => normalized.to_owned(),
    };
    if !wanted.is_empty() && object.get("model").and_then(Value::as_str) != Some(wanted.as_str()) {
        next.insert("model".into(), wanted.into());
        changed = true;
    }
    if matches!(target, Resolved::Anthropic { .. })
        && let Some(Value::Object(thinking)) = next.get("thinking")
        && thinking.get("type").and_then(Value::as_str) != Some("disabled")
        && thinking
            .get("block_binding")
            .is_none_or(|b| b.is_null() || b == &json!(false))
    {
        let mut bound = thinking.clone();
        bound.insert(
            "block_binding".into(),
            json!({ "prefix_mismatch_behavior": "drop_block" }),
        );
        next.insert("thinking".into(), Value::Object(bound));
        changed = true;
    }
    changed.then_some(Value::Object(next))
}

/// Node's `betasFor`: the client's, plus for an account the OAuth beta, the
/// 1M beta when asked for, and the thinking binding when the body carries one.
#[must_use]
pub fn betas_for(
    target: &Resolved,
    client: &[String],
    one_million: bool,
    thinking_bound: bool,
) -> Vec<String> {
    let mut out = client.to_vec();
    if matches!(target, Resolved::Anthropic { .. }) {
        for (wanted, beta) in [
            (true, OAUTH_BETA),
            (one_million, CONTEXT_1M_BETA),
            (thinking_bound, THINKING_BINDING_BETA),
        ] {
            if wanted && !out.iter().any(|b| b == beta) {
                out.push(beta.to_owned());
            }
        }
    }
    out
}

/// What the loop ended with.
pub enum Answer {
    /// An upstream response to relay (served or surfaced), with the target and its attempt number.
    Commit {
        upstream: Box<Upstream>,
        target: Resolved,
        attempt: usize,
    },
    /// Every target refused: Node's 503 with the reasons.
    Exhausted { refusals: Vec<String> },
}

/// An upstream response: still streaming, or read whole (a JSON reply, read to classify it).
pub enum Upstream {
    Stream(reqwest::Response),
    Whole {
        status: http::StatusCode,
        headers: HeaderMap,
        body: Bytes,
    },
}

impl Upstream {
    #[must_use]
    pub fn status(&self) -> http::StatusCode {
        match self {
            Self::Stream(r) => r.status(),
            Self::Whole { status, .. } => *status,
        }
    }

    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        match self {
            Self::Stream(r) => r.headers(),
            Self::Whole { headers, .. } => headers,
        }
    }
}

/// Everything one request's attempts share.
pub struct Attempts<'a> {
    pub client: &'a reqwest::Client,
    pub anthropic_base: &'a str,
    pub timeout: Duration,
    pub logins: &'a dyn Logins,
    pub burst: Burst,
    pub method: Method,
    pub path_and_query: &'a str,
    pub incoming: &'a HeaderMap,
    pub body: &'a Bytes,
    pub parsed: Option<&'a Value>,
    pub request: &'a Request,
}

/// What `run` asks of the selector between attempts.
pub trait Selector: Send {
    /// Targets the request may go to now, in order (penalised and tried ones removed).
    fn choose(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved>;
    /// Sit a target (or one class on it) out.
    fn penalise(&mut self, key: &str, for_ms: Option<u64>, why: &str, klass: Option<&str>);
}

impl Attempts<'_> {
    /// Node's `runAttempts`.
    pub async fn run(&self, selector: &mut dyn Selector, ask: &Ask<'_>) -> Answer {
        let mut excluded: Vec<String> = Vec::new();
        let mut refusals = Vec::new();
        let mut same_target_attempts = 0;
        let mut target = selector.choose(ask, &excluded).into_iter().next();
        while let Some(current) = target.take() {
            if excluded.len() >= MAX_TARGETS {
                break;
            }
            let (upstream, decision) = self.once(&current, same_target_attempts).await;
            match decision.action {
                Action::Serve | Action::Surface => {
                    if let Some(upstream) = upstream {
                        return Answer::Commit {
                            upstream: Box::new(upstream),
                            target: current,
                            attempt: excluded.len() + 1,
                        };
                    }
                }
                Action::RetrySame => {
                    same_target_attempts += 1;
                    if decision.wait_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(decision.wait_ms)).await;
                    }
                    target = Some(current);
                    continue;
                }
                Action::NextTarget => {}
            }
            let key = decision_subject(&current, &decision, ask);
            if decision.penalise {
                let klass = (decision.scope == Some(Scope::Model)).then_some(ask.klass);
                selector.penalise(&key, decision.penalty_ms, &decision.why, klass);
            }
            tracing::info!(target = %current.key(), why = %decision.why, "target refused; moving on");
            refusals.push(format!("{}: {}", current.key(), decision.why));
            excluded.push(current.key().to_owned());
            same_target_attempts = 0;
            target = selector.choose(ask, &excluded).into_iter().next();
        }
        Answer::Exhausted { refusals }
    }

    /// Node's `attemptOnce`: one send, and what to do about the answer.
    async fn once(
        &self,
        target: &Resolved,
        same_target_attempts: u64,
    ) -> (Option<Upstream>, Decision) {
        let mut credential_token = String::new();
        let credential = match target {
            Resolved::Session { .. } => Credential::Session,
            Resolved::Anthropic { profile, .. } => match self.logins.token(profile) {
                Ok(token) => {
                    credential_token = token;
                    Credential::Bearer(&credential_token)
                }
                // No penalty: a signed-out account drops out of the ranking at the next snapshot.
                Err(why) => return (None, next_unpenalised(why)),
            },
            Resolved::Zai { .. } | Resolved::Endpoint { .. } => {
                return self.once_helper(target, same_target_attempts).await;
            }
        };
        let rewritten = self
            .parsed
            .and_then(|p| rewrite_body(p, target, &self.request.normalized));
        let thinking_bound = rewritten
            .as_ref()
            .or(self.parsed)
            .and_then(|b| b.pointer("/thinking/block_binding"))
            .is_some_and(|b| !b.is_null() && b != &json!(false));
        let body: Bytes =
            rewritten.map_or_else(|| self.body.clone(), |b| Bytes::from(b.to_string()));
        let betas = betas_for(
            target,
            &self.request.betas,
            self.request.one_million,
            thinking_bound,
        );
        let outgoing = headers::upstream(self.incoming, credential, &betas, body.len());
        let url = format!("{}{}", self.anthropic_base, self.path_and_query);
        let quiet = self.method == Method::GET || self.method == Method::HEAD;
        let mut call = self
            .client
            .request(self.method.clone(), &url)
            .headers(outgoing)
            .timeout(self.timeout);
        if !quiet {
            call = call.body(body);
        }
        let sent = call.send().await;
        let now = crate::model::time::now_js();
        let upstream = match sent {
            Ok(upstream) => upstream,
            Err(error) => {
                let decision = retry::classify_failure(
                    &Outcome {
                        status: 0,
                        headers: &HeaderMap::new(),
                        body: "",
                        error: Some(&error.to_string()),
                        same_target_attempts,
                        burst: self.burst,
                        now_ms: now,
                    },
                    rand_unit,
                );
                return (None, decision);
            }
        };
        // The reply's quota headers, filed under the account it went out on.
        let owner = match target {
            Resolved::Session { .. } => self.request.session_profile.as_deref(),
            Resolved::Anthropic { profile, .. } => Some(profile.as_str()),
            _ => None,
        };
        self.logins.observe(owner, upstream.headers());
        let status = upstream.status();
        // A 401 is about the token, not the account: go again on the token that replaced it, and
        // sit the account out only when there is none.
        if status == http::StatusCode::UNAUTHORIZED
            && let Resolved::Anthropic { profile, .. } = target
        {
            let replaced = same_target_attempts < MAX_RENEWED
                && renewed(self.logins, profile, &credential_token)
                    .await
                    .is_some();
            return (None, refused_login(replaced));
        }
        let upstream = read_if_json(upstream).await;
        let text = match &upstream {
            Upstream::Whole { body, .. } => String::from_utf8_lossy(body).into_owned(),
            Upstream::Stream(_) => String::new(),
        };
        let outcome = Outcome {
            status: status.as_u16(),
            headers: upstream.headers(),
            body: &text,
            error: None,
            same_target_attempts,
            burst: self.burst,
            now_ms: now,
        };
        let decision = session_decision(target, &outcome, self.request.session_profile.as_deref())
            .unwrap_or_else(|| retry::classify_failure(&outcome, rand_unit));
        (Some(upstream), decision)
    }
}

impl Attempts<'_> {
    /// One send to a helper: its key and model, the helper body, no betas, and
    /// Node's `alternateDecision` before the ordinary rules.
    async fn once_helper(
        &self,
        target: &Resolved,
        same_target_attempts: u64,
    ) -> (Option<Upstream>, Decision) {
        let (helper, key, model, base) = match target {
            Resolved::Zai { profile, model, .. } => {
                let key = match self.logins.zai_key(profile.as_deref()) {
                    Ok(key) => key,
                    Err(why) => return (None, next_unpenalised(why)),
                };
                let Some(resolved) = self.logins.zai_model(model) else {
                    return (
                        None,
                        next_unpenalised(format!("no Z.ai model answers {model} now")),
                    );
                };
                (Helper::Zai, Some(key), resolved, self.logins.zai_base())
            }
            Resolved::Endpoint { url, model, .. } => {
                (Helper::Endpoint, None, model.clone(), url.clone())
            }
            _ => return (None, next_unpenalised("not a helper".into())),
        };
        let body = self
            .parsed
            .and_then(|p| helper_body(p, helper, &model))
            .map_or_else(|| self.body.clone(), |b| Bytes::from(b.to_string()));
        let credential = key.as_deref().map_or(Credential::None, Credential::Bearer);
        let outgoing = headers::upstream(self.incoming, credential, &[], body.len());
        let url = format!("{}{}", base.trim_end_matches('/'), self.path_and_query);
        let sent = self
            .client
            .request(self.method.clone(), &url)
            .headers(outgoing)
            .body(body)
            .timeout(self.timeout)
            .send()
            .await;
        let now = crate::model::time::now_js();
        let upstream = match sent {
            Ok(upstream) => upstream,
            Err(error) => {
                let why = error.to_string();
                let decision = alternate_decision(helper, 0, Some(&why), "")
                    .unwrap_or_else(|| next_unpenalised(why));
                return (None, decision);
            }
        };
        let upstream = read_if_json(upstream).await;
        let text = match &upstream {
            Upstream::Whole { body, .. } => String::from_utf8_lossy(body).into_owned(),
            Upstream::Stream(_) => String::new(),
        };
        let status = upstream.status().as_u16();
        let decision = alternate_decision(helper, status, None, &text).unwrap_or_else(|| {
            let outcome = Outcome {
                status,
                headers: upstream.headers(),
                body: &text,
                error: None,
                same_target_attempts,
                burst: self.burst,
                now_ms: now,
            };
            retry::classify_failure(&outcome, rand_unit)
        });
        (Some(upstream), decision)
    }
}

/// A JSON reply read whole (to classify it and relay it as read); anything else left streaming.
async fn read_if_json(upstream: reqwest::Response) -> Upstream {
    let json = upstream
        .headers()
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("json"));
    if !json {
        return Upstream::Stream(upstream);
    }
    let (status, headers) = (upstream.status(), upstream.headers().clone());
    Upstream::Whole {
        status,
        headers,
        body: upstream.bytes().await.unwrap_or_default(),
    }
}

/// Node's `sessionDecision`: a session's own login is never retried on
/// 401/403; a 429 is paced on it, or sits the session's starting profile out
/// when it is a spent quota; anything else on 401/403/429 goes to the client.
fn session_decision(
    target: &Resolved,
    outcome: &Outcome<'_>,
    own: Option<&str>,
) -> Option<Decision> {
    if !matches!(target, Resolved::Session { .. }) || ![401, 403, 429].contains(&outcome.status) {
        return None;
    }
    let surface = Decision {
        action: Action::Surface,
        wait_ms: 0,
        penalise: false,
        penalty_ms: None,
        scope: None,
        why: format!("the session's own login answered {}", outcome.status),
    };
    let Some(own) = own.filter(|_| outcome.status == 429) else {
        return Some(surface);
    };
    let decided = retry::classify_failure(outcome, rand_unit);
    match decided.action {
        Action::RetrySame => Some(decided),
        Action::NextTarget => Some(Decision {
            why: format!("{own}: {}", decided.why),
            ..decided
        }),
        _ => Some(surface),
    }
}

/// Who a penalty falls on: for a session's spent quota, its starting profile, not the shared session target.
fn decision_subject(target: &Resolved, decision: &Decision, ask: &Ask<'_>) -> String {
    match (target, ask.session_profile) {
        (Resolved::Session { .. }, Some(own)) if decision.why.starts_with(&format!("{own}: ")) => {
            own.to_owned()
        }
        _ => target.key().to_owned(),
    }
}

/// What a 401 on an account's login comes to.
fn refused_login(replaced: bool) -> Decision {
    if replaced {
        Decision {
            action: Action::RetrySame,
            wait_ms: 0,
            penalise: false,
            penalty_ms: None,
            scope: None,
            why: "its login had just been renewed".into(),
        }
    } else {
        Decision {
            action: Action::NextTarget,
            wait_ms: 0,
            penalise: true,
            penalty_ms: Some(REFUSED_LOGIN_MS),
            scope: Some(Scope::Account),
            why: "its login was refused and there is no newer one".into(),
        }
    }
}

fn next_unpenalised(why: String) -> Decision {
    Decision {
        action: Action::NextTarget,
        wait_ms: 0,
        penalise: false,
        penalty_ms: None,
        scope: None,
        why,
    }
}

/// `Math.random()` for the transient-retry jitter: the clock's nanoseconds are plenty.
fn rand_unit() -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    f64::from(nanos % 1000) / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> Resolved {
        Resolved::Anthropic {
            name: "any".into(),
            profile: "roomy".into(),
            model: None,
        }
    }

    #[test]
    fn rewrites_the_model_and_binds_thinking_as_node_does() {
        let body = json!({"model":"Claude-Opus-5[1m]","thinking":{"type":"adaptive"},"safeguards":{"m":1}});
        let session = Resolved::Session {
            name: "session".into(),
        };
        let for_session = rewrite_body(&body, &session, "claude-opus-5").unwrap();
        assert_eq!(for_session["model"], "claude-opus-5");
        assert!(
            for_session["thinking"].get("block_binding").is_none(),
            "a session's own login is left alone"
        );
        let for_account = rewrite_body(&body, &account(), "claude-opus-5").unwrap();
        assert_eq!(
            for_account["thinking"]["block_binding"]["prefix_mismatch_behavior"],
            "drop_block"
        );
        assert_eq!(for_account["safeguards"], json!({"m":1}), "never touched");
        let plain = json!({"model":"claude-opus-5"});
        assert!(
            rewrite_body(&plain, &session, "claude-opus-5").is_none(),
            "already normalised: the client's bytes go"
        );
        let off = json!({"model":"claude-opus-5","thinking":{"type":"disabled"}});
        assert!(rewrite_body(&off, &account(), "claude-opus-5").is_none());
    }

    #[test]
    fn adds_the_account_betas_and_leaves_a_sessions_alone() {
        let client = vec!["x".to_owned(), OAUTH_BETA.to_owned()];
        assert_eq!(
            betas_for(&account(), &client, true, true),
            ["x", OAUTH_BETA, CONTEXT_1M_BETA, THINKING_BINDING_BETA]
        );
        assert_eq!(
            betas_for(&Resolved::Session { name: "s".into() }, &client, true, true),
            client
        );
    }
}
