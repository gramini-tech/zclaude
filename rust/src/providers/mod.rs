//! Providers: what cdeck needs from each upstream, as one contract.
//!
//! A [`Driver`] serves one model call for one provider (Anthropic, Z.ai, a local server,
//! Google's Gemini API, and reference drivers for `OpenAI` and `xAI`). A
//! [`harness::Harness`] runs a whole task in another agent's own loop (`agy` over ACP).
//! Everything provider-specific lives behind these two traits; the router, the ranking,
//! the usage poller, profile creation, sign-in, renewal and the surfaces read the
//! declarations and never `match` on a provider.
//!
//! The contract was worked back from the operations (docs plan
//! `tmp/plans/providers-tiers-google.md`): route a request, serve it (passthrough or
//! translated, streaming), decide after a reply, rank accounts by their windows, add a
//! profile, keep it signed in, launch Claude Code on it, show it.
//!
//! Rules every driver keeps:
//! - Unsupported input is an explicit [`Unsupported`] error, never a silent drop.
//! - No hand-off once bytes have reached the client ([`Reply::streamed`]).
//! - A quota hit on one window or tier never latches the whole account.
//! - Error bodies from an Anthropic-speaking upstream are forwarded unmodified; a
//!   translated upstream's errors are re-shaped as Anthropic errors keeping the reason.

pub mod anthropic;
pub mod body;
pub mod catalog;
mod chat;
pub mod google;
pub mod harness;
pub mod local;
mod messages;
pub mod openai;
mod origin;
pub mod poll;
pub mod translate;
pub mod wire;
pub mod xai;
pub mod zai;

#[cfg(test)]
mod golden;
#[cfg(test)]
mod golden_tests;

use std::fmt;

use bytes::Bytes;
use http::{HeaderMap, Method};
use serde_json::Value;

use crate::model::tiers::Tier;

/// The contract's version. A driver states the version it was written against, so a
/// change to the trait is a visible break, not a silent mismatch.
pub const DRIVER_API: u32 = 1;

/// Which provider. One spelling everywhere, on disk and on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub enum ProviderId {
    #[default]
    Anthropic,
    Zai,
    Local,
    Google,
    OpenAi,
    Xai,
}

impl ProviderId {
    pub const ALL: [Self; 6] = [
        Self::Anthropic,
        Self::Zai,
        Self::Local,
        Self::Google,
        Self::OpenAi,
        Self::Xai,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::Zai => "zai",
            Self::Local => "local",
            Self::Google => "google",
            Self::OpenAi => "openai",
            Self::Xai => "xai",
        }
    }

    /// A provider by its name. `vllm` is read as `local` only by the registry's one-time
    /// converter, never here.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|p| p.as_str() == text.trim().to_ascii_lowercase())
    }
}

impl fmt::Display for ProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// On disk and on the wire, by its one spelling.
impl serde::Serialize for ProviderId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for ProviderId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "\"{text}\" is not a provider ({})",
                Self::ALL
                    .iter()
                    .map(|id| id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })
    }
}

/// Header names no profile may declare as extra ([`Profile::headers`]): the credential is the
/// driver's to set, `anthropic-*` carries the protocol bits it owns (an underscore spelled
/// the same, as some proxies pass it), and the hop-by-hop names never go upstream anyway.
#[must_use]
pub fn refused_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase().replace('_', "-");
    matches!(
        lower.as_str(),
        "authorization" | "x-api-key" | "x-goog-api-key"
    ) || lower.starts_with("anthropic-")
        || ALWAYS_DROPPED.contains(&lower.as_str())
}

// ---------------------------------------------------------------------------------------
// Auth: how a login is made, held, isolated and kept fresh.

/// What kind of credential an account holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    /// An OAuth lineage whose refresh token rotates: Anthropic. Exactly one refresher.
    OAuthLineage,
    /// A key minted by an OAuth sign-in: Z.ai's coding plan.
    MintedKey,
    /// A static API key the owner pastes or sets in the environment.
    ApiKey,
    /// No credential: a local server.
    NoAuth,
    /// A subscription's own app login with rotating single-use refresh (Codex's Sign in with
    /// `ChatGPT`). Modelled for its windows; off until its terms are checked.
    SubscriptionOAuth,
}

/// How the owner signs an account in. The CLI and the console render their forms from
/// these, so adding a provider adds no per-provider UI code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    /// Claude Code's own `claude auth login`, run by cdeck, its URL shown in the console.
    ClaudeCodeBrowser,
    /// A browser OAuth flow cdeck runs itself (PKCE), as `sync login` and Z.ai's mint do.
    BrowserPkce,
    /// A key pasted into the console or the terminal.
    PasteKey,
    /// A key read from this environment variable.
    EnvKey(&'static str),
    /// Another program's own terminal sign-in, hosted by cdeck in a pty: the URL it prints
    /// goes to the console, the code the owner pastes back goes into its terminal. cdeck
    /// never reads the credential that results (`agy`).
    HostedTerminal,
    /// Nothing to sign in.
    Nothing,
}

impl SignIn {
    /// Its name on the wire and in the console.
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::ClaudeCodeBrowser => "claudeCodeBrowser",
            Self::BrowserPkce => "browserPkce",
            Self::PasteKey => "pasteKey",
            Self::EnvKey(_) => "envKey",
            Self::HostedTerminal => "hostedTerminal",
            Self::Nothing => "none",
        }
    }

    /// How it reads on a form.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::ClaudeCodeBrowser => "Sign in with your browser, through Claude Code".to_owned(),
            Self::BrowserPkce => "Sign in with your browser".to_owned(),
            Self::PasteKey => "Paste an API key".to_owned(),
            Self::EnvKey(name) => format!("Read the key from {name}"),
            Self::HostedTerminal => "Sign in through the program's own terminal".to_owned(),
            Self::Nothing => "Nothing to sign in".to_owned(),
        }
    }
}

/// How one machine holds more than one login of a kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    /// Each login lives under its own directory, named by this variable; logins run side by
    /// side (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `GROK_HOME`, `agy`'s config root).
    PerDir { env: &'static str },
    /// The secret goes into the child's environment; any number run side by side.
    PerProcessEnv,
    /// One login per machine in a global slot. cdeck never writes such a slot.
    MachineSingleton,
}

/// Who refreshes a login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresher {
    /// cdeck's renewal service, one lineage per machine, and never while a holder runs it.
    Cdeck,
    /// The client that owns the login (Claude Code for its default login, `agy` for its own).
    Client,
    /// Nothing expires.
    Nobody,
}

/// One way a provider's accounts are signed in and kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuthScheme {
    pub kind: AuthKind,
    pub sign_in: &'static [SignIn],
    pub isolation: Isolation,
    pub refresher: Refresher,
    /// Whether the secret syncs to the owner's other machines. OAuth lineages never do:
    /// each machine signs in for its own.
    pub syncs: bool,
    /// Off schemes are modelled but refused at `account add` (terms unverified, or no
    /// account to prove them on).
    pub enabled: bool,
}

/// A credential as a request is sent with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential {
    /// The session's own login, as the client sent it.
    Session,
    /// A bearer token or key, placed by the driver's header policy.
    Secret(String),
    None,
}

// ---------------------------------------------------------------------------------------
// Quota, billing and models.

/// Where a window's reading came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSource {
    /// Headers on a reply (Anthropic's unified ratelimit, Codex's primary/secondary).
    Header,
    /// A usage endpoint or command polled (Anthropic's oauth/usage, Z.ai's quota, `agy usage`).
    Poll,
    /// Counted from the ledger against limits the owner declared (Gemini API keys).
    Counted,
}

/// What the provider says of a window beyond its percentage. Read before the percentage:
/// a window can be refused at a low utilization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowStatus {
    Allowed,
    Warning,
    Rejected,
}

impl WindowStatus {
    /// The state word usage.json files (`allowed`, `warning`, `rejected`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Warning => "warning",
            Self::Rejected => "rejected",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Allowed, Self::Warning, Self::Rejected]
            .into_iter()
            .find(|s| s.as_str() == text)
    }
}

/// One quota window of an account.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    /// `fiveHour`, `weekly`, `daily`, `monthlyCredits`, or a model-scoped name.
    pub name: String,
    pub pct: f64,
    pub resets_at_ms: Option<f64>,
    pub critical: bool,
    pub status: Option<WindowStatus>,
    /// The tiers a scoped window binds (empty: the whole account). A scoped hit penalises
    /// only these.
    pub binds: Vec<Tier>,
    pub source: WindowSource,
}

/// What a usage source reported: the windows ranking reads, and the entry the usage store
/// files as it was normalised (credits, scoped windows, the source's own state words).
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub windows: Vec<Window>,
    pub entry: Value,
}

/// How an account is paid for, which decides how ranking spends it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Billing {
    /// A subscription whose windows reset: unspent room is waste, so it is ranked by
    /// deadlines. `weight` is the plan's size relative to a Pro plan.
    Subscription { weight: f64 },
    /// Pay per token, under a daily budget the owner must declare. Never ahead of
    /// subscription room.
    Metered { daily_budget_usd: f64 },
    /// A monthly credit (a Google AI plan's Gemini API credit) that rolls over for
    /// `rollover_months`: spent soonest-expiring first.
    Credits {
        monthly_usd: f64,
        rollover_months: u32,
    },
    /// A free tier, counted against declared limits. Takes no repository content.
    Free,
    /// A machine of the owner's own.
    Unmetered,
}

/// A Pro plan, the unit a plan's weight is measured in.
impl Default for Billing {
    fn default() -> Self {
        Self::Subscription { weight: 1.0 }
    }
}

/// A model an account offers, with its tier from the table.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelEntry {
    pub id: String,
    pub label: Option<String>,
    /// `None`: the table does not know it, so it is offered to nothing.
    pub tier: Option<Tier>,
    pub context_window: Option<u64>,
    pub max_output: Option<u64>,
    pub released_at: Option<String>,
}

/// How many tokens a model takes, and gives at most in one reply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Limits {
    pub window: Option<u64>,
    pub output: Option<u64>,
}

/// How a model treats thinking blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thinking {
    None,
    /// Thinking text with no signature to replay.
    Plain,
    /// Signed blocks that must be replayed verbatim (Anthropic's, Gemini's thoughtSignature).
    Signed,
}

/// What a model can take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent capabilities, each checked on its own
pub struct Caps {
    /// Speaks Anthropic Messages natively, so the request passes through untranslated.
    pub messages_native: bool,
    pub tools: bool,
    pub thinking: Thinking,
    pub cache_control: bool,
    pub images: bool,
    pub context_window: Option<u64>,
    pub max_output: Option<u64>,
}

// ---------------------------------------------------------------------------------------
// The request path.

/// How a driver treats the client's headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderPolicy {
    /// Pass the client's headers, applying the driver's own rewrites (Anthropic: never an
    /// allowlist, which once dropped `anthropic-beta` and broke thinking binding).
    Passthrough,
    /// Drop everything but these (lowercase) names; the driver adds its own auth and agent.
    Allow(&'static [&'static str]),
}

/// Headers no upstream ever receives from the client, on any policy, and none the router
/// relays back (hop-by-hop, plus `host`).
pub const ALWAYS_DROPPED: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
];

/// The request as a driver sees it: the client's Anthropic Messages body and headers, the
/// account and model the router chose, and the credential to send it with.
pub struct Outbound<'a> {
    pub method: &'a Method,
    /// The client's path and query (`/v1/messages?beta=true`).
    pub path_and_query: &'a str,
    pub headers: &'a HeaderMap,
    /// The body as read; `None` when it was not JSON (sent as is).
    pub body: Option<&'a body::Body>,
    pub raw_body: &'a Bytes,
    /// The account's name (its profile), and its endpoint when the profile sets one.
    pub account: &'a str,
    pub endpoint: Option<&'a str>,
    /// The model to send: the account's pinned model, the selector the catalogue resolved,
    /// or the request's own model as normalised.
    pub model: &'a str,
    /// The request's own model ends in `[1m]` (Claude Code's one-million-context path).
    pub one_million: bool,
    pub credential: &'a Credential,
    /// Extra headers the profile declares (already checked against the deny-list).
    pub extra_headers: &'a [(String, String)],
}

/// What goes upstream.
#[derive(Debug, Clone)]
pub struct Upstream {
    pub method: Method,
    pub url: String,
    pub headers: HeaderMap,
    pub body: Bytes,
    /// Whether the reply needs the driver's translator on the way back.
    pub translated: bool,
}

/// How a burst of throttling is paced (`router.json` `burst`): a 429 that is not a spent quota
/// is waited out on the same account up to `max_attempts` times.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Burst {
    pub max_attempts: u64,
    pub max_wait_ms: f64,
    /// A `retry-after` longer than this is a spent quota, not a burst.
    pub quota_threshold_ms: f64,
}

impl Default for Burst {
    fn default() -> Self {
        Self {
            max_attempts: 2,
            max_wait_ms: 10_000.0,
            quota_threshold_ms: 60_000.0,
        }
    }
}

/// The upstream's reply, as a driver judges it.
pub struct Reply<'a> {
    /// `0` with `error` set: the call never got an answer.
    pub status: u16,
    pub headers: &'a HeaderMap,
    /// The body when it was read (errors are read; a 2xx stream is not).
    pub body: Option<&'a [u8]>,
    /// A transport failure (connect, reset, timeout), as its message.
    pub error: Option<&'a str>,
    /// Bytes have already gone to the client: nothing may be retried or handed off.
    pub streamed: bool,
    pub now_ms: f64,
    /// Tries already made on this account for this request (a retry is a second try).
    pub attempts: u64,
    pub burst: Burst,
    /// The tier the request names, so a model-scoped refusal binds only that tier.
    pub tier: Option<Tier>,
    /// A number in `[0, 1)` for the retry jitter, handed in so a verdict is a pure function.
    pub jitter: f64,
}

/// What a penalty covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PenaltyScope {
    Account,
    /// The tiers one window binds (a model-scoped weekly limit).
    Tiers(Vec<Tier>),
}

/// An account sitting out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Penalty {
    pub scope: PenaltyScope,
    /// `None`: until the refusing window's own reset, which the router knows from the
    /// account's windows.
    pub for_ms: Option<u64>,
    pub why: String,
}

/// The cap on any cooldown a provider asks for, except a window's own known reset.
pub const COOLDOWN_CAP_MS: u64 = 6 * 3_600_000;

/// What to do after a reply. The attempt loop acts on it; the driver only judges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Send it to the client.
    Serve,
    /// Send this error to the client as it is (a client error; a context-length error,
    /// so Claude Code can compact).
    Surface,
    /// Wait and try the same account again (a burst, an overload), at most once more.
    RetrySame { after_ms: u64 },
    /// The token was refused: read the login afresh (a renewal may have rotated it), then
    /// retry once on the new token.
    Reauth,
    /// Move to the next target, the account sitting out when `penalty` says so. `why` is
    /// what the 503 lists when every target refuses.
    Next {
        penalty: Option<Penalty>,
        why: String,
    },
}

/// A usage source that gave no reading: the state word usage.json files, and what the poller's
/// backoff needs.
#[derive(Debug, Clone, PartialEq)]
pub struct PollFailure {
    /// `unauthorized`, `throttled`, `offline`, `error` or `unknown`.
    pub state: &'static str,
    pub detail: Option<String>,
    /// A 429's own wait.
    pub retry_after_ms: Option<f64>,
}

impl PollFailure {
    #[must_use]
    pub const fn new(state: &'static str) -> Self {
        Self {
            state,
            detail: None,
            retry_after_ms: None,
        }
    }
}

/// A request the driver cannot express for its provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported(pub String);

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unsupported {}

/// Translates an Anthropic Messages exchange to and from a foreign provider's format.
pub trait Translator: Send + Sync {
    /// The provider's request body for an Anthropic Messages body.
    ///
    /// # Errors
    ///
    /// The request uses something the provider cannot express.
    fn request(&self, body: &Value, model: &str, session: &str) -> Result<Value, Unsupported>;

    /// A non-streamed reply as an Anthropic Messages response.
    ///
    /// # Errors
    ///
    /// The reply is malformed, or ended on a failure (blocked, malformed call, empty).
    fn response(&self, body: &Value, session: &str) -> Result<Value, Unsupported>;

    /// A fresh state machine for one streamed reply.
    fn stream(&self, session: &str) -> Box<dyn StreamTranslator>;

    /// The provider's error as an Anthropic error body, the reason kept in the message.
    fn error(&self, status: u16, body: &[u8]) -> Value;
}

/// One streamed reply's translation: bytes in, Anthropic SSE events out. It tracks open
/// blocks, never closes a `tool_use` on a usage-only chunk, validates tool arguments before
/// reporting them, and always ends with `message_delta` and `message_stop`.
pub trait StreamTranslator: Send {
    /// Anthropic SSE events for the next bytes of the provider's stream.
    fn feed(&mut self, chunk: &[u8]) -> Vec<Bytes>;

    /// The closing events.
    ///
    /// # Errors
    ///
    /// The stream ended without the provider's own end (an EOF with no finish reason).
    fn finish(&mut self) -> Result<Vec<Bytes>, Unsupported>;
}

/// One provider. Pure where it can be: network calls (`catalog`, `poll`) are the only ones
/// that leave the process, and they are blocking, made from the poller's and the
/// cataloguer's own threads, never from the request path.
pub trait Driver: Send + Sync {
    fn id(&self) -> ProviderId;

    /// The contract version the driver was written against.
    fn api(&self) -> u32 {
        DRIVER_API
    }

    /// How the provider reads in a sentence: the one label table, every surface reads it here.
    fn label(&self) -> &'static str;

    /// What an account of it is, as a form offers it: (`what`, `how`), one line each.
    fn describe(&self) -> (&'static str, &'static str);

    /// The ways its accounts are signed in; the first enabled one is the default.
    fn auth(&self) -> &'static [AuthScheme];

    fn header_policy(&self) -> HeaderPolicy;

    /// The upstream request for one call.
    ///
    /// # Errors
    ///
    /// The request asks for something the provider cannot do.
    fn prepare(&self, out: &Outbound<'_>) -> Result<Upstream, Unsupported>;

    /// The translator for a foreign format; `None` means byte-for-byte passthrough.
    fn translator(&self) -> Option<&dyn Translator> {
        None
    }

    /// Windows a reply's headers report (passive; every reply).
    fn observe(&self, _headers: &HeaderMap, _now_ms: f64) -> Vec<Window> {
        Vec::new()
    }

    /// What to do after a reply.
    fn classify(&self, reply: &Reply<'_>) -> Verdict;

    /// How an account of this provider is paid for, given what its profile declares.
    fn billing(&self, declared: &Value) -> Billing;

    /// What a model of this provider can take.
    fn caps(&self, model: &ModelEntry) -> Caps;

    /// The models an account offers now, tiers from the table (blocking; the cataloguer's
    /// thread).
    ///
    /// # Errors
    ///
    /// The provider could not be asked.
    fn catalog(
        &self,
        _endpoint: Option<&str>,
        _credential: &Credential,
    ) -> Result<Vec<ModelEntry>, String> {
        Err(format!("{} has no model listing", self.id()))
    }

    /// The account's windows from its usage source (blocking; the poller's thread, under
    /// the poller's own backoff).
    ///
    /// # Errors
    ///
    /// The source could not be read.
    fn poll(
        &self,
        _endpoint: Option<&str>,
        _credential: &Credential,
    ) -> Result<Reading, PollFailure> {
        Err(PollFailure {
            detail: Some(format!("{} has no usage source", self.id())),
            ..PollFailure::new("unknown")
        })
    }

    /// The plan an account's billing stands for, as the pages name it.
    fn plan(&self, _billing: &Billing) -> Option<&'static str> {
        None
    }

    /// The environment Claude Code runs with when launched directly on such an account,
    /// every variable in the order it is set. `declared` carries what the launch knows: the
    /// inherited environment (`base`), the profile's extra lines (`extra`) and the provider's
    /// own facts. `None` for a provider Claude Code cannot talk to itself.
    fn launch_env(&self, _declared: &Value) -> Option<Vec<(String, String)>> {
        None
    }
}

/// The driver of a provider. A provider without one yet answers with a driver that refuses
/// every call.
#[must_use]
pub fn driver(id: ProviderId) -> &'static dyn Driver {
    static ANTHROPIC: anthropic::Anthropic = anthropic::Anthropic;
    static ZAI: zai::Zai = zai::Zai;
    static LOCAL: local::Local = local::Local;
    static GOOGLE: google::Google = google::Google::new();
    static OPENAI: openai::OpenAi = openai::OpenAi;
    static XAI: xai::Xai = xai::Xai;
    match id {
        ProviderId::Anthropic => &ANTHROPIC,
        ProviderId::Zai => &ZAI,
        ProviderId::Local => &LOCAL,
        ProviderId::Google => &GOOGLE,
        ProviderId::OpenAi => &OPENAI,
        ProviderId::Xai => &XAI,
    }
}

/// A provider as `account add` and the console's add page list it: everything a form needs
/// to offer it, read from the driver's declarations.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub id: ProviderId,
    pub label: &'static str,
    /// What an account of it is and how, as a form offers it (the driver's `describe`).
    pub what: &'static str,
    pub description: &'static str,
    /// Whether `account add` takes it: at least one auth scheme is enabled.
    pub enabled: bool,
    /// Whether Claude Code runs on such an account directly (the driver's `launch_env`).
    pub launches_claude_code: bool,
    /// Whether its secret syncs to the owner's other machines (the enabled scheme's `syncs`).
    pub syncs: bool,
    /// The enabled scheme's sign-in methods; the first is the default.
    pub sign_in: Vec<SignInListing>,
}

/// A sign-in method as a form lists it.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInListing {
    pub kind: &'static str,
    pub label: String,
    /// The environment variable an `EnvKey` method reads.
    pub environment: Option<&'static str>,
}

/// Every provider, in [`ProviderId::ALL`] order.
#[must_use]
pub fn listing() -> Vec<Listing> {
    ProviderId::ALL
        .into_iter()
        .map(|id| {
            let driver = driver(id);
            let enabled: Vec<AuthScheme> = driver
                .auth()
                .iter()
                .copied()
                .filter(|scheme| scheme.enabled)
                .collect();
            let (what, description) = driver.describe();
            Listing {
                id,
                label: driver.label(),
                what,
                description,
                enabled: !enabled.is_empty(),
                launches_claude_code: driver.launch_env(&Value::Null).is_some(),
                syncs: enabled.first().is_some_and(|scheme| scheme.syncs),
                sign_in: enabled
                    .first()
                    .map(|scheme| {
                        scheme
                            .sign_in
                            .iter()
                            .copied()
                            .filter(|method| !matches!(method, SignIn::Nothing))
                            .map(|method| SignInListing {
                                kind: method.kind(),
                                label: method.label(),
                                environment: match method {
                                    SignIn::EnvKey(name) => Some(name),
                                    _ => None,
                                },
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            }
        })
        .collect()
}

/// Claude Code's session id header, which a driver reads (for a translator's per-session
/// state) before dropping it.
pub const SESSION_HEADER: &str = "x-claude-code-session-id";

/// The key a translated exchange keeps its per-session state under: Claude Code's session id
/// when the request carries one, else the account. The one place it is decided, so a request
/// and its reply are translated under the same key.
#[must_use]
pub fn session_key<'a>(headers: &'a HeaderMap, account: &'a str) -> &'a str {
    headers
        .get(SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(account)
}

/// Every header a policy lets through, the always-dropped ones removed.
#[must_use]
pub fn filtered(policy: HeaderPolicy, client: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in client {
        let lower = name.as_str();
        if ALWAYS_DROPPED.contains(&lower) || lower.starts_with("x-cdeck-") {
            continue;
        }
        let keep = match policy {
            HeaderPolicy::Passthrough => true,
            HeaderPolicy::Allow(names) => names.contains(&lower),
        };
        if keep {
            out.append(name.clone(), value.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_provider_has_one_spelling() {
        for id in ProviderId::ALL {
            assert_eq!(ProviderId::parse(id.as_str()), Some(id));
        }
        assert_eq!(
            ProviderId::parse("vllm"),
            None,
            "only the converter reads the old spelling"
        );
    }

    #[test]
    fn the_listing_says_what_account_add_takes_and_how_it_signs_in() {
        let listing = listing();
        let ids: Vec<&str> = listing.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(
            ids,
            ["anthropic", "zai", "local", "google", "openai", "xai"],
            "every provider, in ProviderId order"
        );
        let kinds = |id: &str| {
            listing
                .iter()
                .find(|entry| entry.id.as_str() == id)
                .map(|entry| {
                    entry
                        .sign_in
                        .iter()
                        .map(|method| method.kind)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        let flag = |id: &str, what: fn(&Listing) -> bool| {
            listing
                .iter()
                .find(|entry| entry.id.as_str() == id)
                .is_some_and(what)
        };
        assert_eq!(kinds("anthropic"), ["claudeCodeBrowser"]);
        assert_eq!(kinds("zai"), ["browserPkce", "pasteKey"]);
        assert!(kinds("local").is_empty(), "nothing to sign in");
        assert!(flag("anthropic", |e| e.enabled && e.launches_claude_code));
        assert!(
            !flag("anthropic", |e| e.syncs),
            "an OAuth lineage never syncs"
        );
        assert!(flag("zai", |e| e.syncs));
        assert!(!flag("local", |e| e.launches_claude_code));
        assert!(flag("google", |e| e.enabled
            && e.syncs
            && !e.launches_claude_code));
        for off in ["openai", "xai"] {
            assert!(!flag(off, |e| e.enabled), "{off}: not offered yet");
        }
        let wire = serde_json::to_value(&listing).unwrap();
        assert_eq!(
            wire[0]["label"], "Anthropic",
            "one label per provider, read by every surface"
        );
    }

    #[test]
    fn an_allowlist_drops_the_client_s_identity_and_hop_headers_always_go() {
        let mut client = HeaderMap::new();
        client.insert("x-stainless-os", "MacOS".parse().unwrap());
        client.insert("anthropic-beta", "oauth-2025-04-20".parse().unwrap());
        client.insert("content-type", "application/json".parse().unwrap());
        client.insert("connection", "keep-alive".parse().unwrap());
        client.insert("x-cdeck-profile", "work".parse().unwrap());
        let allowed = filtered(HeaderPolicy::Allow(&["content-type", "accept"]), &client);
        assert_eq!(allowed.len(), 1);
        assert!(allowed.contains_key("content-type"));
        let passed = filtered(HeaderPolicy::Passthrough, &client);
        assert!(passed.contains_key("x-stainless-os") && passed.contains_key("anthropic-beta"));
        assert!(!passed.contains_key("connection") && !passed.contains_key("x-cdeck-profile"));
    }
}
