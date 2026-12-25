//! The attempt loop (Node's handler.js `runAttempts` and `attemptOnce`, port
//! spec 2.5-2.7): pick a target, send the request there with the right login,
//! betas and body, decide from the answer whether to serve it, surface it,
//! pace and retry on the same target, or sit the target out and move on. At
//! most four distinct targets; nothing is committed to the client until the
//! loop has an answer to give.

use std::pin::Pin;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::Stream;
use http::{HeaderMap, Method};

use crate::model::tiers::Tier;
use crate::providers::body::Body;
use crate::providers::{
    self, Access, Burst, Credential, Limits, Outbound, Penalty, PenaltyScope, ProviderId, Reply,
    Unsupported, Verdict, driver,
};
use crate::router::classify::Request;
use crate::router::select::{Ask, Resolved, Snapshot};

/// The most distinct targets one request tries.
pub const MAX_TARGETS: usize = 4;

/// Logins the router may spend (read only; it never refreshes one).
pub trait Logins: Send + Sync {
    /// A profile's access token, or why there is none.
    fn token(&self, profile: &str) -> Result<String, String>;

    /// How an account of `provider` is reached: an Anthropic profile by its access token,
    /// any other by what `accounts::access` holds for it (the first Z.ai profile when none is
    /// named); a local server needs nothing.
    fn access(&self, provider: ProviderId, profile: Option<&str>) -> Result<Access, String> {
        match provider {
            ProviderId::Anthropic => self.token(profile.unwrap_or_default()).map(Access::secret),
            ProviderId::Local => Ok(Access::new(None, Credential::None)),
            other => Err(format!(
                "no {other} key for {}",
                profile.unwrap_or("any profile")
            )),
        }
    }

    /// `provider` refused this key or token: whether the account has another one now, its own
    /// sign-in refreshed if that is what it takes. Anthropic's logins are asked for by
    /// [`renewed`] instead, since cdeck's renewal or Claude Code refreshes those.
    fn again(&self, _provider: ProviderId, _profile: Option<&str>, _refused: &str) -> bool {
        false
    }

    /// The model id a selector names now (`latest` and `latest:fast` from the provider's
    /// catalogue); a provider with no selectors answers the id as given.
    fn model(&self, _provider: ProviderId, selector: &str) -> Result<String, String> {
        Ok(selector.to_owned())
    }

    /// How much a model takes and gives at once, as far as it is known; `name` is its account's.
    fn limits(&self, _provider: ProviderId, _name: &str, _model: &str) -> Limits {
        Limits::default()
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
    fn observe(&self, _owner: Option<&str>, _provider: ProviderId, _headers: &HeaderMap) {}

    /// Whether a session that says it runs on `profile` sends that profile's login. Its name is
    /// only what it was started with; the login is what answered.
    fn holds(&self, _profile: &str, _headers: &HeaderMap) -> bool {
        true
    }

    /// Whose account `profile` is, as the machine has it now; `None` when it has none of that name.
    fn provider_of(&self, _profile: &str) -> Option<ProviderId> {
        None
    }

    /// Nobody took a request: the machine as it is now, when it holds something the last look
    /// did not know, such as an account added a moment ago or one whose models were not read yet
    /// (blocking). `None`: there is nothing new, and the refusal stands.
    fn look_again(&self) -> Option<Snapshot> {
        None
    }
}

/// How long a renewal under way is waited for: its request's own timeout, and the store's write.
const RENEWAL_WAIT: Duration = Duration::from_secs(15);
/// How long a new token is waited for when nothing of cdeck's is renewing: Claude Code
/// refreshes a profile it runs on itself, and stores the token a moment after the server's answer.
const STORE_WAIT: Duration = Duration::from_secs(1);
const LOGIN_POLL: Duration = Duration::from_millis(250);
/// Newer tokens one request tries on one account.
const MAX_RENEWED: u64 = 3;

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

/// A reply already in Anthropic's format, streamed: a translated provider's, or a harness
/// task's.
pub type EventStream = Pin<Box<dyn Stream<Item = std::io::Result<Bytes>> + Send>>;

/// An upstream response: still streaming, or read whole (a JSON reply, read to classify it).
pub enum Upstream {
    /// The provider's own bytes, relayed as they come.
    Stream(reqwest::Response),
    Whole {
        status: http::StatusCode,
        headers: HeaderMap,
        body: Bytes,
    },
    /// Anthropic SSE the router produced (a translator's output, a harness task's text).
    Events {
        status: http::StatusCode,
        headers: HeaderMap,
        body: EventStream,
    },
}

impl Upstream {
    #[must_use]
    pub fn status(&self) -> http::StatusCode {
        match self {
            Self::Stream(r) => r.status(),
            Self::Whole { status, .. } | Self::Events { status, .. } => *status,
        }
    }

    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        match self {
            Self::Stream(r) => r.headers(),
            Self::Whole { headers, .. } | Self::Events { headers, .. } => headers,
        }
    }

    /// The body of a streamed reply as one stream of byte chunks; a whole reply is its one chunk.
    pub fn into_stream(self) -> EventStream {
        use futures_util::StreamExt as _;
        match self {
            Self::Stream(r) => Box::pin(r.bytes_stream().map(|c| c.map_err(std::io::Error::other))),
            Self::Whole { body, .. } => Box::pin(futures_util::stream::once(async move {
                Ok::<_, std::io::Error>(body)
            })),
            Self::Events { body, .. } => body,
        }
    }
}

/// What a sent request is, for judging its reply.
struct Sent<'a> {
    target: &'a Resolved,
    provider: ProviderId,
    access: &'a Access,
    translated: bool,
    /// Tries already made on this target for this request.
    attempts: u64,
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
    pub parsed: Option<&'a Body>,
    pub request: &'a Request,
    /// Runs a research subagent's task on a harness login; `None`: no harness here.
    pub harness: Option<&'a crate::router::harness::Host>,
}

/// What `run` asks of the selector between attempts.
pub trait Selector: Send {
    /// Targets the request may go to now, in order (penalised and tried ones removed).
    fn choose(&mut self, ask: &Ask<'_>, excluded: &[String]) -> Vec<Resolved>;
    /// Sit a target (or the tiers of one scoped window on it) out; no tiers, the whole target.
    fn penalise(&mut self, key: &str, for_ms: Option<u64>, why: &str, tiers: &[Tier]);
}

/// What to do after one attempt: the driver's verdict, and who a penalty falls on when that is
/// not the target itself (a session's spent quota sits its starting profile out).
struct Step {
    verdict: Verdict,
    subject: Option<String>,
}

impl Step {
    const fn of(verdict: Verdict) -> Self {
        Self {
            verdict,
            subject: None,
        }
    }

    fn next(why: String) -> Self {
        Self::of(Verdict::Next { penalty: None, why })
    }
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
            let (upstream, step) = self.once(&current, same_target_attempts).await;
            let (penalty, why) = match step.verdict {
                Verdict::Serve | Verdict::Surface => {
                    if let Some(upstream) = upstream {
                        return Answer::Commit {
                            upstream: Box::new(upstream),
                            target: current,
                            attempt: excluded.len() + 1,
                        };
                    }
                    (None, "no answer to give".to_owned())
                }
                Verdict::RetrySame { after_ms } => {
                    same_target_attempts += 1;
                    if after_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(after_ms)).await;
                    }
                    target = Some(current);
                    continue;
                }
                Verdict::Reauth => (None, "its login was refused".to_owned()),
                Verdict::Next { penalty, why } => (penalty, why),
            };
            let key = step.subject.as_deref().unwrap_or_else(|| current.key());
            if let Some(penalty) = &penalty {
                let tiers: &[Tier] = match &penalty.scope {
                    PenaltyScope::Tiers(tiers) => tiers,
                    PenaltyScope::Account => &[],
                };
                selector.penalise(key, penalty.for_ms, &penalty.why, tiers);
            }
            tracing::info!(target = %current.key(), %why, "target refused; moving on");
            refusals.push(format!("{}: {why}", current.key()));
            excluded.push(current.key().to_owned());
            same_target_attempts = 0;
            target = selector.choose(ask, &excluded).into_iter().next();
        }
        Answer::Exhausted { refusals }
    }

    /// What a target is sent with: its provider, how it is reached and its model; or why it is
    /// skipped. No penalty for a missing login or model: a signed-out account drops out of the
    /// ranking at the next snapshot.
    fn resolve(&self, target: &Resolved) -> Result<(ProviderId, Access, String), Step> {
        match target {
            Resolved::Session { .. } => {
                // What such a session sends is another company's key: it never goes to Anthropic.
                let profile = self.request.session_profile.as_deref();
                let provider = profile.and_then(|p| self.logins.provider_of(p));
                if let Some(other) = provider.filter(|p| *p != ProviderId::Anthropic) {
                    let why = format!("it is an account of {}", driver(other).label());
                    return Err(Step::next(why));
                }
                Ok((
                    ProviderId::Anthropic,
                    Access::new(Some(self.anthropic_base), Credential::Session),
                    self.request.normalized.clone(),
                ))
            }
            Resolved::Harness { .. } => Err(Step::next(
                "a harness login runs a task, it is sent no model call".to_owned(),
            )),
            Resolved::Account {
                provider,
                profile,
                model,
                endpoint,
                ..
            } => {
                let mut access = self
                    .logins
                    .access(*provider, profile.as_deref())
                    .map_err(Step::next)?;
                if *provider == ProviderId::Anthropic {
                    // A field, so a test can point it at a server of its own.
                    access.endpoint = Some(self.anthropic_base.to_owned());
                } else if endpoint.is_some() {
                    access.endpoint.clone_from(endpoint);
                }
                let wanted = model.as_deref().unwrap_or(&self.request.normalized);
                let model = self.logins.model(*provider, wanted).map_err(Step::next)?;
                Ok((*provider, access, model))
            }
        }
    }

    /// Node's `attemptOnce`: one send, and what to do about the answer.
    async fn once(&self, target: &Resolved, same_target_attempts: u64) -> (Option<Upstream>, Step) {
        if let Resolved::Harness { login, .. } = target {
            return self.task_once(login).await;
        }
        let (provider, access, model) = match self.resolve(target) {
            Ok(resolved) => resolved,
            Err(step) => return (None, step),
        };
        let driver = driver(provider);
        let outbound = Outbound {
            method: &self.method,
            path_and_query: self.path_and_query,
            headers: self.incoming,
            body: self.parsed,
            raw_body: self.body,
            account: target.key(),
            access: &access,
            model: &model,
            one_million: self.request.one_million,
        };
        let prepared = match driver.prepare(&outbound) {
            Ok(prepared) => prepared,
            Err(Unsupported(why)) => return (None, Step::next(why)),
        };
        let translated = prepared.translated;
        let quiet = self.method == Method::GET || self.method == Method::HEAD;
        let mut call = self
            .client
            .request(prepared.method, &prepared.url)
            .headers(prepared.headers)
            .timeout(self.timeout);
        if !(quiet && prepared.body.is_empty()) {
            call = call.body(prepared.body);
        }
        let sent = call.send().await;
        let now = crate::model::time::now_js();
        let tier = Some(self.request.tier);
        let upstream = match sent {
            Ok(upstream) => upstream,
            Err(error) => {
                let why = error.to_string();
                let verdict = driver.classify(&Reply {
                    status: 0,
                    headers: &HeaderMap::new(),
                    body: None,
                    error: Some(&why),
                    streamed: false,
                    now_ms: now,
                    attempts: same_target_attempts,
                    burst: self.burst,
                    tier,
                    jitter: rand_unit(),
                });
                return (None, Step::of(verdict));
            }
        };
        self.judge(
            Sent {
                target,
                provider,
                access: &access,
                translated,
                attempts: same_target_attempts,
            },
            upstream,
        )
        .await
    }

    /// What a reply that came is, and what to do about it: its quota headers filed, the driver's
    /// verdict (a 401 given a newer token to try), and a translated reply made Anthropic's.
    async fn judge(&self, sent: Sent<'_>, upstream: reqwest::Response) -> (Option<Upstream>, Step) {
        let Sent {
            target,
            provider,
            access,
            translated,
            attempts,
        } = sent;
        let driver = driver(provider);
        let now = crate::model::time::now_js();
        let tier = Some(self.request.tier);
        // The reply's quota headers, filed under the account it went out on.
        let owner = match target {
            Resolved::Session { .. } => self.request.session_profile.as_deref(),
            Resolved::Account { profile, .. } => profile.as_deref(),
            Resolved::Harness { .. } => None,
        };
        let misnamed = matches!(target, Resolved::Session { .. })
            && owner.is_some_and(|profile| !self.logins.holds(profile, self.incoming));
        if !misnamed {
            self.logins.observe(owner, provider, upstream.headers());
        }
        let status = upstream.status();
        let upstream = if translated {
            read_translated(upstream, self.streams()).await
        } else {
            read_if_json(upstream).await
        };
        let body = match &upstream {
            Upstream::Whole { body, .. } => Some(body.as_ref()),
            Upstream::Stream(_) | Upstream::Events { .. } => None,
        };
        let reply = Reply {
            status: status.as_u16(),
            headers: upstream.headers(),
            body,
            error: None,
            streamed: false,
            now_ms: now,
            attempts,
            burst: self.burst,
            tier,
            jitter: rand_unit(),
        };
        let own = self.request.session_profile.as_deref();
        let mut step = match target {
            Resolved::Session { .. } => session_step(driver, &reply, own),
            Resolved::Account { .. } | Resolved::Harness { .. } => {
                Step::of(driver.classify(&reply))
            }
        };
        // A 401 is about the token, not the account: go again on the token that replaced it, and
        // sit the account out only when there is none.
        if step.verdict == Verdict::Reauth
            && let (Resolved::Account { profile, .. }, Some(refused)) =
                (target, access.credential.token())
        {
            let anthropic = provider == ProviderId::Anthropic;
            let replaced = attempts < MAX_RENEWED
                && if anthropic {
                    renewed(self.logins, profile.as_deref().unwrap_or_default(), refused)
                        .await
                        .is_some()
                } else {
                    self.logins.again(provider, profile.as_deref(), refused)
                };
            let sits_out = if anthropic {
                REFUSED_LOGIN_MS
            } else {
                REFUSED_KEY_MS
            };
            step = Step::of(after_refused_login(replaced, sits_out));
        }
        if translated && matches!(step.verdict, Verdict::Serve | Verdict::Surface) {
            let session = providers::session_key(self.incoming, target.key());
            return match crate::router::translated::into_anthropic(driver, upstream, session) {
                Ok(upstream) => (Some(upstream), step),
                Err(why) => (None, Step::next(why)),
            };
        }
        (Some(upstream), step)
    }

    /// Whether the client asked for its reply as a stream.
    fn streams(&self) -> bool {
        self.parsed
            .and_then(Body::tree)
            .and_then(|body| body.get("stream"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }

    /// A research subagent's whole task on a harness login. A refusal before any output is a
    /// move to the next target (the login sitting out when it needs the owner or is down).
    async fn task_once(&self, login: &str) -> (Option<Upstream>, Step) {
        let Some(host) = self.harness else {
            return (
                None,
                Step::next("no harness is set up on this router".to_owned()),
            );
        };
        match host
            .serve(login, self.parsed.and_then(Body::tree), self.incoming)
            .await
        {
            Ok(upstream) => (Some(upstream), Step::of(Verdict::Serve)),
            Err(refused) => {
                let penalty = refused.sit_out_ms.map(|ms| Penalty {
                    scope: PenaltyScope::Account,
                    for_ms: Some(ms),
                    why: refused.why.clone(),
                });
                (
                    None,
                    Step::of(Verdict::Next {
                        penalty,
                        why: refused.why,
                    }),
                )
            }
        }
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

/// A translated provider's reply: a successful event stream stays streaming where the client
/// asked for one (`streams`; some providers answer in no other way); everything else is read
/// whole (an error body is read to be classified and re-shaped, whatever its type).
async fn read_translated(upstream: reqwest::Response, streams: bool) -> Upstream {
    let streaming = streams
        && upstream.status().is_success()
        && crate::router::translated::is_event_stream(upstream.headers());
    if streaming {
        return Upstream::Stream(upstream);
    }
    let (status, headers) = (upstream.status(), upstream.headers().clone());
    Upstream::Whole {
        status,
        headers,
        body: upstream.bytes().await.unwrap_or_default(),
    }
}

/// Node's `sessionDecision`: a session's own login is never retried on 401/403; a 429 is
/// paced on it, or sits the session's starting profile out when it is a spent quota; anything
/// else on 401/403/429 goes to the client.
fn session_step(driver: &dyn providers::Driver, reply: &Reply<'_>, own: Option<&str>) -> Step {
    if ![401, 403, 429].contains(&reply.status) {
        return Step::of(driver.classify(reply));
    }
    let surface = || Step::of(Verdict::Surface);
    let Some(own) = own.filter(|_| reply.status == 429) else {
        return surface();
    };
    match driver.classify(reply) {
        retry @ Verdict::RetrySame { .. } => Step::of(retry),
        Verdict::Next { penalty, why } => Step {
            verdict: Verdict::Next {
                penalty: penalty.map(|p| Penalty {
                    why: format!("{own}: {}", p.why),
                    ..p
                }),
                why: format!("{own}: {why}"),
            },
            subject: Some(own.to_owned()),
        },
        _ => surface(),
    }
}

/// How long an account whose login was refused sits out. Only a newer token brings it back, and
/// looking for one costs a local read and at most one refused request, so it is looked for often.
pub(crate) const REFUSED_LOGIN_MS: u64 = 30_000;

/// The same for a key or a sign-in of another provider: only a person changes it, and signing in
/// again lifts it.
const REFUSED_KEY_MS: u64 = 10 * 60_000;

/// What a 401 on an account's login comes to.
pub(crate) fn after_refused_login(replaced: bool, sits_out_ms: u64) -> Verdict {
    if replaced {
        return Verdict::RetrySame { after_ms: 0 };
    }
    let why = "its login was refused and there is no newer one".to_owned();
    Verdict::Next {
        penalty: Some(Penalty {
            scope: PenaltyScope::Account,
            for_ms: Some(sits_out_ms),
            why: why.clone(),
        }),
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
