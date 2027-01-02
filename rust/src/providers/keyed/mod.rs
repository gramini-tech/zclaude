//! One driver for every row of the provider table ([`table`]): an `OpenAI` Chat Completions, an
//! `OpenAI` Responses, an Anthropic Messages or a Google Interactions upstream, reached with a key, a token or a
//! signature, with the row's quirks as data (a header of its own, a path of its own, a field it
//! refuses). The xAI driver folded into it: a 429 is judged by the words of the body for every
//! row, as it was there.
//!
//! What is not here: the sign-in flows (`accounts::oauth`, named by a row), the having of
//! short-lived tokens ([`command`], off the request path), the models.dev file ([`models`]).
//!
//! How an account hands the driver its row: the endpoint it was given at sign-in
//! ([`Row::endpoint`]) is the base with its placeholders filled, what it was asked for beside
//! that comes with it ([`super::Access::asked`]), and a token is the credential the router was
//! handed ([`Tokens::get`]).

mod command;
pub mod models;
mod plan_limits;
mod quota;
mod sigv4;
pub mod table;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use serde_json::{Map, Value};

use super::body::Body;
use super::limits::{Limits, Plan};
use super::translate::google_interactions::Interactions;
use super::translate::openai_chat::OpenAiChat;
use super::translate::openai_responses::{Backend, OpenAiResponses, cache_key};
use super::{
    Access, AuthScheme, Billing, COOLDOWN_CAP_MS, Caps, Credential, Driver, HeaderPolicy,
    ModelEntry, Outbound, ProviderId, Question, Reply, StreamTranslator, Thinking, Translator,
    Unsupported, Upstream, Verdict, Window, catalog, chat, filtered, session_key, wire,
};

pub use command::{Held, Source, Tokens};
pub use models::Facts;
pub use table::{Dialect, Found, How, Row, rows};

/// The client headers a translated request keeps.
const TRANSLATED_HEADERS: &[&str] = &["accept", "content-type"];

/// The client headers a Messages request keeps: Claude Code's other headers are its identity.
const MESSAGES_HEADERS: &[&str] = &["anthropic-version", "content-type", "accept"];

/// A 429 that says the provider has no room sits the account out this long.
const NO_ROOM_MS: u64 = 60_000;

/// Error codes that mean the account cannot pay, whatever the pace.
const SPENT: [&str; 4] = [
    "insufficient_quota",
    "usage_limit_reached",
    "billing_hard_limit_reached",
    "billing_not_active",
];

/// Words of a 429 that mean the budget is spent, and that mean the provider has no room. They came
/// with xAI's driver, read off other providers' wording and unverified on an account.
const NO_MONEY: [&str; 4] = ["credit", "spending limit", "billing", "insufficient"];
const NO_ROOM: [&str; 3] = ["capacity", "overloaded", "high demand"];

/// Ids a model listing holds that no Messages call can use.
const NOT_CHAT: [&str; 10] = [
    "embedding",
    "whisper",
    "tts",
    "dall-e",
    "moderation",
    "transcribe",
    "image",
    "audio",
    "realtime",
    "davinci",
];

/// The words of a beta that name the login or the program that asks; every other beta names a
/// field of the body.
const IDENTITY_BETAS: [&str; 2] = ["oauth-", "claude-code-"];

/// How much of a provider's own message a reason keeps.
const REASON: usize = 160;

/// The driver of one row.
pub struct Keyed {
    row: &'static Row,
    /// The Responses translator of the row.
    responses: OpenAiResponses,
    /// A listed row's translator: each model speaks its own dialect.
    listed: Option<Listed>,
    /// Where the cdeck home is; `None` never reads the models.dev file.
    home: Option<PathBuf>,
}

/// Every row's driver, made once.
fn drivers() -> &'static [Keyed] {
    static DRIVERS: OnceLock<&'static [Keyed]> = OnceLock::new();
    DRIVERS.get_or_init(|| {
        let built: Vec<Keyed> = table::rows().iter().map(Keyed::of).collect();
        Box::leak(built.into_boxed_slice())
    })
}

/// The driver of a row; `None` when the table has no such row.
#[must_use]
pub fn driver(name: &str) -> Option<&'static dyn Driver> {
    drivers()
        .iter()
        .find(|keyed| keyed.row.id == name)
        .map(|keyed| keyed as &dyn Driver)
}

/// The driver of a name: its row's, or one that refuses every call in words that say why.
#[must_use]
pub fn driver_of(name: &str) -> &'static dyn Driver {
    static UNHEARD: OnceLock<Mutex<Vec<&'static Unheard>>> = OnceLock::new();
    if let Some(found) = driver(name) {
        return found;
    }
    let mut kept = UNHEARD
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(found) = kept.iter().find(|driver| driver.0 == name) {
        return *found;
    }
    let made: &'static Unheard = Box::leak(Box::new(Unheard(Box::leak(
        name.to_owned().into_boxed_str(),
    ))));
    kept.push(made);
    made
}

/// Rows by a name, a pasted key or a pasted base address, for `account add`.
#[must_use]
pub fn search(text: &str) -> Found<'static> {
    table::search(text)
}

/// The row of a provider by its id.
#[must_use]
pub fn row(id: &str) -> Option<&'static Row> {
    table::row(id)
}

impl Keyed {
    /// The driver of a row.
    fn of(row: &'static Row) -> Self {
        Self {
            row,
            responses: responses_of(row),
            listed: (row.dialect == Dialect::Listed).then(|| Listed::of(row)),
            home: None,
        }
    }

    /// The driver of a row, reading the models.dev file under this cdeck home.
    #[must_use]
    pub fn under(id: &str, home: Option<PathBuf>) -> Option<Self> {
        row(id).map(|row| {
            let mut driver = Keyed::of(row);
            driver.home = home;
            driver
        })
    }

    /// The models.dev facts of a model, from the file of this home.
    fn facts(&self, model: &str) -> Facts {
        self.home
            .as_deref()
            .map(|root| models::facts_in(&models::under(root), self.row.catalogue_id(), model))
            .unwrap_or_default()
    }

    /// How the account is let in. A credential that is what `aws configure export-credentials`
    /// prints is signed with, where the row has that way in; else a key is a bearer, or goes in
    /// the row's (or the rule's) own header unless it is a token ([`table::Quirks::bearer_when`]).
    fn auth(&self, out: &Outbound<'_>, rule: Option<&table::Rule>) -> Result<Auth, Unsupported> {
        let Some(secret) = out.access.credential.token() else {
            return Err(Unsupported(format!(
                "{} holds no key or token for {}",
                out.account, self.row.name
            )));
        };
        if self.row.how.contains(&How::SigV4)
            && let Some(keys) = sigv4::Keys::parse(secret)
        {
            return Ok(Auth::Signed(keys));
        }
        let own = rule.and_then(|rule| rule.key_header.as_deref()).or(self
            .row
            .quirks
            .key_header
            .as_deref());
        let is_token = self
            .row
            .quirks
            .bearer_when
            .as_deref()
            .is_some_and(|prefix| secret.starts_with(prefix));
        match own.filter(|_| !is_token) {
            Some(header) => Ok(Auth::InHeader(header.to_owned(), secret.to_owned())),
            None => Ok(Auth::Bearer(secret.to_owned())),
        }
    }

    /// Where one call goes: the base (the account's endpoint, or a rule's own filled with the
    /// endpoint's values), the path (the row's, or the dialect's) and the model it sends.
    fn place(
        &self,
        out: &Outbound<'_>,
        rule: Option<&table::Rule>,
        dialect: Dialect,
        stream: bool,
    ) -> Result<Place, Unsupported> {
        let needs = |name: String| {
            Unsupported(format!(
                "{} has no endpoint: {} needs {{{name}}}; give it at `account add`",
                out.account, self.row.name
            ))
        };
        let endpoint = match out.access.endpoint.as_deref() {
            Some(given) => given.trim_end_matches('/').to_owned(),
            None => table::fill(&self.row.base, &self.row.defaults).map_err(needs)?,
        };
        let mut values = self.row.values_in(&endpoint);
        values.extend(out.access.asked.clone());
        let session = session_key(out.headers, out.account);
        values.insert(table::SESSION.to_owned(), cache_key(session));
        values.insert(table::INITIATOR.to_owned(), initiator(out).to_owned());
        let base = match rule.and_then(|rule| rule.base.as_deref()) {
            Some(template) => table::fill(template, &values).map_err(needs)?,
            None => endpoint,
        };
        let model = rule.map_or_else(|| out.model.to_owned(), |rule| rule.model_id(out.model));
        let with_model = BTreeMap::from([(table::MODEL.to_owned(), model.clone())]);
        let (path, of_row) = match dialect {
            Dialect::Messages => match self.row.quirks.path_template(stream) {
                Some(template) => (table::fill(template, &with_model).map_err(needs)?, true),
                // The client's own path and query (`/v1/messages?beta=true`).
                // Some bases are given with the version the client's path starts with.
                None => (
                    out.path_and_query
                        .strip_prefix("/v1")
                        .filter(|rest| base.ends_with("/v1") && rest.starts_with('/'))
                        .unwrap_or(out.path_and_query)
                        .to_owned(),
                    false,
                ),
            },
            Dialect::Chat | Dialect::Interactions => (
                table::fill(
                    rule.and_then(|rule| rule.path.as_deref())
                        .or(self.row.quirks.path.as_deref())
                        .unwrap_or(dialect.path()),
                    &with_model,
                )
                .map_err(needs)?,
                true,
            ),
            // A listed row without a rule speaks Chat; `dialect_for` never says `Listed`.
            Dialect::Responses | Dialect::Listed => (
                table::fill(
                    rule.and_then(|rule| rule.path.as_deref())
                        .unwrap_or(Dialect::Responses.path()),
                    &with_model,
                )
                .map_err(needs)?,
                true,
            ),
        };
        let query = self.row.quirks.query.as_deref().map(str::trim);
        let path = match (query, of_row) {
            (Some(query), true) if !query.is_empty() => format!("{path}?{query}"),
            _ => path,
        };
        Ok(Place {
            values,
            base,
            path,
            model,
        })
    }

    /// The headers a translated call goes with, and how the account is let in.
    fn headers(
        &self,
        out: &Outbound<'_>,
        rule: Option<&table::Rule>,
        place: &Place,
        stream: bool,
        bytes: usize,
    ) -> Result<(HeaderMap, Auth), Unsupported> {
        let mut headers = filtered(HeaderPolicy::Allow(TRANSLATED_HEADERS), out.headers);
        let accept = if stream {
            "text/event-stream"
        } else {
            "application/json"
        };
        if stream || !headers.contains_key(http::header::ACCEPT) {
            headers.insert(http::header::ACCEPT, HeaderValue::from_static(accept));
        }
        let auth = self.declare(out, rule, place, &mut headers, bytes)?;
        Ok((headers, auth))
    }

    /// The row's headers, the profile's, and the credential, set on `headers`.
    fn declare(
        &self,
        out: &Outbound<'_>,
        rule: Option<&table::Rule>,
        place: &Place,
        headers: &mut HeaderMap,
        bytes: usize,
    ) -> Result<Auth, Unsupported> {
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            http::header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        headers.insert(
            http::header::USER_AGENT,
            HeaderValue::from_static(wire::USER_AGENT),
        );
        headers.insert(http::header::CONTENT_LENGTH, HeaderValue::from(bytes));
        for (name, value) in self.row.quirks.headers_for(&place.values) {
            put(headers, name, &value);
        }
        for (name, value) in &out.access.headers {
            put(headers, name, value);
        }
        let auth = self.auth(out, rule)?;
        authorize(headers, &auth);
        Ok(auth)
    }

    /// A Chat Completions, a Responses or an Interactions call.
    fn translated(
        &self,
        out: &Outbound<'_>,
        rule: Option<&table::Rule>,
        place: &Place,
        translator: &dyn Translator,
        dialect: Dialect,
    ) -> Result<Upstream, Unsupported> {
        let path = out.path_and_query.split('?').next().unwrap_or_default();
        if path != "/v1/messages" {
            return Err(Unsupported(format!(
                "{path} has no {} equivalent; only /v1/messages is translated",
                self.row.name
            )));
        }
        let Some(parsed) = out.body.and_then(Body::tree) else {
            return Err(Unsupported("the request body is not JSON".to_owned()));
        };
        let session = session_key(out.headers, out.account);
        let translated = translator.request(parsed, &place.model, session)?;
        let Some(fields) = translated.as_object() else {
            return Err(Unsupported(format!(
                "{}: the translator gave no object",
                self.row.name
            )));
        };
        let limit = self
            .row
            .quirks
            .limit_field
            .as_deref()
            .unwrap_or("max_completion_tokens");
        let mut body = if dialect == Dialect::Chat {
            chat_body(fields, parsed, &place.model, limit)
        } else {
            fields.clone()
        };
        self.row.quirks.shape(&mut body, &place.values);
        // What is sent decides: a route that only streams is asked to, whatever the client asked.
        let stream = body.get("stream").and_then(Value::as_bool) == Some(true);
        let bytes = Bytes::from(Value::Object(body).to_string());
        let (mut headers, auth) = self.headers(out, rule, place, stream, bytes.len())?;
        if dialect == Dialect::Responses {
            put(&mut headers, "session-id", &cache_key(session));
        }
        if let Auth::Signed(keys) = &auth {
            self.sign(
                &mut headers,
                &place.base,
                &place.path,
                &bytes,
                keys,
                out.account,
            )?;
        }
        Ok(Upstream {
            method: Method::POST,
            url: format!("{}{}", place.base, place.path),
            headers,
            body: bytes,
            translated: true,
        })
    }

    /// The Responses translator of a call: `OpenAI` serves a `ChatGPT` sign-in on its own terms.
    fn responses_for(&self, out: &Outbound<'_>) -> OpenAiResponses {
        let plan = matches!(out.access.credential, Credential::Login(_)) && on_openai(self.row);
        if plan {
            OpenAiResponses::new(Backend::CHATGPT)
        } else {
            self.responses
        }
    }

    /// An Anthropic Messages call: the body without the attribution block, with the row's fields,
    /// the client's path or the row's, the key as the row says.
    fn messages(
        &self,
        out: &Outbound<'_>,
        rule: Option<&table::Rule>,
        place: &Place,
    ) -> Result<Upstream, Unsupported> {
        let mut up = super::messages::prepare_with(
            HeaderPolicy::Allow(MESSAGES_HEADERS),
            if self.row.quirks.claude {
                super::messages::Dialect::Claude
            } else {
                super::messages::Dialect::Anthropic
            },
            &place.base,
            out,
            Some(wire::USER_AGENT),
            |body| {
                super::messages::strip_billing_block(body);
                if let Some(fields) = body.as_object_mut() {
                    fields.insert("model".to_owned(), Value::String(place.model.clone()));
                    self.row.quirks.shape(fields, &place.values);
                }
            },
        );
        up.url = format!("{}{}", place.base, place.path);
        for (name, value) in self.row.quirks.headers_for(&place.values) {
            put(&mut up.headers, name, &value);
        }
        if self.row.quirks.claude {
            let mut betas = wire::client_betas(&up.headers);
            betas.extend(
                wire::client_betas(out.headers)
                    .into_iter()
                    .filter(|beta| !IDENTITY_BETAS.iter().any(|word| beta.starts_with(word))),
            );
            if !betas.is_empty() {
                put(&mut up.headers, "anthropic-beta", &betas.join(","));
            }
        }
        for (name, value) in &out.access.headers {
            put(&mut up.headers, name, value);
        }
        let auth = self.auth(out, rule)?;
        authorize(&mut up.headers, &auth);
        if let Auth::Signed(keys) = &auth {
            let (base, path) = split_url(&up.url);
            self.sign(&mut up.headers, &base, &path, &up.body, keys, out.account)?;
        }
        Ok(up)
    }

    /// SigV4: the host of the address gives the region, the row the service.
    fn sign(
        &self,
        headers: &mut HeaderMap,
        base: &str,
        path: &str,
        body: &[u8],
        keys: &sigv4::Keys,
        account: &str,
    ) -> Result<(), Unsupported> {
        let address = format!("{base}{path}");
        let parsed = url::Url::parse(&address)
            .map_err(|_| Unsupported(format!("{account}: {address} is not an address")))?;
        let host = match parsed.port() {
            Some(port) => format!("{}:{port}", parsed.host_str().unwrap_or_default()),
            None => parsed.host_str().unwrap_or_default().to_owned(),
        };
        let region = sigv4::region_of(&host).ok_or_else(|| {
            Unsupported(format!(
                "{account}: {host} names no AWS region, so {} cannot sign for it; give an endpoint with one",
                self.row.name
            ))
        })?;
        let signed = sigv4::sign(
            keys,
            self.row.aws_service(),
            region,
            &host,
            path,
            body,
            crate::model::time::now_ms(),
        )
        .ok_or_else(|| Unsupported(format!("{account}: the request to {host} was not signed")))?;
        for (name, value) in &signed.headers {
            if *name != "host" {
                put(headers, name, value);
            }
        }
        put(headers, "authorization", &signed.authorization);
        Ok(())
    }

    /// A 429: its code and the words of its body say spent, no room, or too fast.
    fn throttled(&self, reply: &Reply<'_>) -> Verdict {
        let (code, message) = chat::error_words(reply.body);
        let words = format!("{code} {message}");
        let has = |needles: &[&str]| needles.iter().any(|needle| words.contains(needle));
        let reason = reason(&code, &message);
        if SPENT.contains(&code.as_str()) || has(&NO_MONEY) {
            return chat::sits_out(
                back_in_ms(reply)
                    .unwrap_or(COOLDOWN_CAP_MS)
                    .min(COOLDOWN_CAP_MS),
                format!("the account is out of quota ({reason})"),
            );
        }
        if has(&NO_ROOM) {
            return chat::sits_out(
                NO_ROOM_MS,
                format!(
                    "{}: no room for the model just now ({reason})",
                    self.row.name
                ),
            );
        }
        chat::paced(
            reply,
            if code.is_empty() {
                "rate limited"
            } else {
                &code
            },
        )
    }
}

impl Driver for Keyed {
    fn id(&self) -> ProviderId {
        ProviderId::Keyed(self.row.id.as_str())
    }

    fn label(&self) -> &'static str {
        self.row.name.as_str()
    }

    fn describe(&self) -> (&'static str, &'static str) {
        self.row.describe()
    }

    fn auth(&self) -> &'static [AuthScheme] {
        self.row.auth.as_slice()
    }

    fn asks(&self) -> Vec<Question> {
        self.row.asks()
    }

    fn header_policy(&self) -> HeaderPolicy {
        HeaderPolicy::Allow(if self.row.dialect == Dialect::Messages {
            MESSAGES_HEADERS
        } else {
            TRANSLATED_HEADERS
        })
    }

    fn prepare(&self, out: &Outbound<'_>) -> Result<Upstream, Unsupported> {
        let (dialect, rule) = self.row.dialect_for(out.model);
        let stream = out
            .body
            .and_then(Body::tree)
            .is_some_and(|body| body.get("stream").and_then(Value::as_bool) == Some(true));
        let place = self.place(out, rule, dialect, stream)?;
        match dialect {
            Dialect::Chat => self.translated(out, rule, &place, &OpenAiChat, dialect),
            Dialect::Responses => {
                self.translated(out, rule, &place, &self.responses_for(out), dialect)
            }
            Dialect::Interactions => self.translated(out, rule, &place, &Interactions, dialect),
            Dialect::Messages => self.messages(out, rule, &place),
            Dialect::Listed => Err(Unsupported(format!(
                "{} has no rule for the dialect of {}",
                self.row.name, out.model
            ))),
        }
    }

    fn translator(&self) -> Option<&dyn Translator> {
        if let Some(listed) = &self.listed {
            return Some(listed);
        }
        match self.row.dialect {
            Dialect::Responses => Some(&self.responses),
            Dialect::Interactions => Some(&Interactions),
            _ => None,
        }
    }

    /// What is left of a plan's windows and of the minute, where the reply says.
    fn observe(&self, headers: &HeaderMap, now_ms: f64) -> Vec<Window> {
        let mut windows = quota::plan_windows(headers, now_ms);
        windows.extend(quota::rate_limit_windows(headers, now_ms));
        windows
    }

    fn classify(&self, reply: &Reply<'_>) -> Verdict {
        if reply.error.is_none() && reply.status == 529 {
            return overloaded(reply);
        }
        if reply.status == 401 && reply.error.is_none() && self.row.renews() {
            // The token grew old between two requests: have it again before the account sits out.
            return Verdict::Reauth;
        }
        if self.row.dialect == Dialect::Interactions
            && let Some(verdict) = plan_limits::classify(reply)
        {
            return verdict;
        }
        chat::common(reply).unwrap_or_else(|| self.throttled(reply))
    }

    /// As the profile declares; a key that says nothing has a budget of nothing, so it is never
    /// spent.
    fn billing(&self, declared: &Value) -> Billing {
        Limits::from_declared(declared, UNSTATED).billing()
    }

    /// A sign-in that begins with a notice is to a plan whose company learns from what it is sent.
    /// Who agreed to that did so for the sessions they start on it, and for no other.
    fn takes_code(&self, _billing: &Billing, is_own: bool) -> bool {
        let row = self.row.flow().and_then(crate::accounts::oauth::row);
        is_own || row.is_none_or(|row| row.notice.is_none())
    }

    fn caps(&self, model: &ModelEntry) -> Caps {
        let facts = self.facts(&model.id);
        Caps {
            messages_native: self.row.dialect_for(&model.id).0 == Dialect::Messages,
            tools: facts.tools.unwrap_or(true),
            thinking: if self.row.quirks.claude {
                Thinking::Signed
            } else {
                Thinking::None
            },
            cache_control: self.row.quirks.claude,
            images: facts.images.unwrap_or(true),
            context_window: model.context_window,
            max_output: model.max_output,
        }
    }

    /// The provider's own list first; what it leaves out (window, output limit) comes from the
    /// models.dev file.
    fn catalog(&self, at: &Access) -> Result<Vec<ModelEntry>, String> {
        if !self.row.lists_models() {
            return Err(format!(
                "{} lists no models of its own; they come from the models.dev file",
                self.row.name
            ));
        }
        let base = match at.endpoint.as_deref() {
            Some(given) => given.trim_end_matches('/').to_owned(),
            None => table::fill(&self.row.base, &self.row.defaults).map_err(|name| {
                format!(
                    "{} needs {{{name}}}: set it at `account add`",
                    self.row.name
                )
            })?,
        };
        let url = self.row.models_url(&base);
        let Some(secret) = at.credential.token() else {
            return Err(format!("no {} key or token is stored", self.row.name));
        };
        let mut values = self.row.values_in(&base);
        values.extend(at.asked.clone());
        let mut headers = self.row.quirks.headers_for(&values);
        headers.extend(at.headers.iter().map(|(k, v)| (k.as_str(), v.clone())));
        let is_token = self
            .row
            .quirks
            .bearer_when
            .as_deref()
            .is_some_and(|prefix| secret.starts_with(prefix));
        let key_header = self.row.quirks.key_header.as_deref();
        headers.push(key_header.filter(|_| !is_token).map_or_else(
            || ("Authorization", format!("Bearer {secret}")),
            |header| (header, secret.to_owned()),
        ));
        // A listing carries a generic agent and nothing else of this machine.
        headers.push(("User-Agent", models::AGENT.to_owned()));
        let listing = catalog::get_json(&url, &headers)?;
        let mut models = listed(&listing);
        if models.is_empty() {
            return Err("the models endpoint returned nothing usable".to_owned());
        }
        if let Some(root) = self.home.as_deref() {
            models::fill_in_from(&models::under(root), self.row.catalogue_id(), &mut models);
        }
        catalog::order(&mut models);
        Ok(models)
    }
}

/// Who a turn is from: `agent` when its last message carries on with tool results.
fn initiator(out: &Outbound<'_>) -> &'static str {
    let carries_on = out
        .body
        .and_then(Body::tree)
        .and_then(|body| {
            body.get("messages")?
                .as_array()?
                .last()?
                .get("content")?
                .as_array()
        })
        .is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
        });
    if carries_on { "agent" } else { "user" }
}

/// When a spent plan is good again, as the body of its 429 says (`resets_in_seconds`, or
/// `resets_at` in seconds of the epoch).
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // positive milliseconds
fn back_in_ms(reply: &Reply<'_>) -> Option<u64> {
    let body: Value = serde_json::from_slice(reply.body?).ok()?;
    let error = body.get("error").unwrap_or(&body);
    let number = |field: &str| error.get(field).and_then(Value::as_f64);
    let wait = number("resets_in_seconds")
        .map(|s| s * 1000.0)
        .or_else(|| number("resets_at").map(|at| at * 1000.0 - reply.now_ms))?;
    (wait > 0.0).then_some(wait as u64)
}

/// Whether a row is `OpenAI`'s own API, which takes the whole of its protocol; every other base
/// gets the plain one.
fn on_openai(row: &Row) -> bool {
    row.base.contains("://api.openai.com/") || row.base.ends_with("://api.openai.com")
}

fn responses_of(row: &Row) -> OpenAiResponses {
    OpenAiResponses::new(if on_openai(row) {
        Backend::API_KEY
    } else {
        Backend::COMPATIBLE
    })
}

/// Where one call goes.
struct Place {
    values: BTreeMap<String, String>,
    base: String,
    path: String,
    model: String,
}

/// How the account is let in.
enum Auth {
    Bearer(String),
    /// The key in the row's own header (`api-key`, `cf-aig-authorization`).
    InHeader(String, String),
    Signed(sigv4::Keys),
}

/// The Chat Completions body: the model, the translated fields (the client's `max_tokens` under
/// the field the server takes) and the stream flags.
fn chat_body(
    fields: &Map<String, Value>,
    parsed: &Value,
    model: &str,
    limit: &str,
) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("model".to_owned(), model.into());
    for (name, value) in fields {
        let name = if name == "max_tokens" { limit } else { name };
        body.insert(name.to_owned(), value.clone());
    }
    if parsed.get("stream").and_then(Value::as_bool) == Some(true) {
        body.insert("stream".to_owned(), true.into());
        body.insert(
            "stream_options".to_owned(),
            serde_json::json!({"include_usage": true}),
        );
    }
    body
}

fn put(headers: &mut HeaderMap, name: &str, value: &str) {
    if let (Ok(name), Ok(value)) = (
        HeaderName::from_bytes(name.as_bytes()),
        HeaderValue::from_str(value),
    ) {
        headers.insert(name, value);
    }
}

fn authorize(headers: &mut HeaderMap, auth: &Auth) {
    headers.remove(http::header::AUTHORIZATION);
    match auth {
        Auth::Bearer(secret) => {
            let bearer = format!("Bearer {secret}");
            put(headers, "authorization", &bearer);
        }
        // A header named as an authorization one (`cf-aig-authorization`) takes a bearer; a key
        // header (`api-key`, `x-api-key`) takes the key as it is.
        Auth::InHeader(name, secret) => {
            if name.to_ascii_lowercase().ends_with("authorization") {
                let bearer = format!("Bearer {secret}");
                put(headers, name, &bearer);
            } else {
                put(headers, name, secret);
            }
        }
        Auth::Signed(_) => {}
    }
}

/// The base and the path of an address, as it was built.
fn split_url(address: &str) -> (String, String) {
    let (scheme, rest) = address.split_once("://").unwrap_or(("", address));
    match rest.split_once('/') {
        Some((host, path)) => (format!("{scheme}://{host}"), format!("/{path}")),
        None => (address.to_owned(), String::new()),
    }
}

/// A provider's own words beside its code, on one line.
fn reason(code: &str, message: &str) -> String {
    let flat: String = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = code.to_owned();
    if !code.is_empty() && !flat.is_empty() {
        out.push_str(": ");
    }
    for (at, c) in flat.chars().enumerate() {
        if at >= REASON {
            break;
        }
        out.push(c);
    }
    out
}

/// Anthropic's 529 (overloaded): once more here, then on.
fn overloaded(reply: &Reply<'_>) -> Verdict {
    if reply.attempts < 1 {
        Verdict::RetrySame { after_ms: 500 }
    } else {
        chat::next(format!("upstream returned {} (overloaded)", reply.status))
    }
}

/// The plan of an account that declares none: a daily budget of nothing.
pub const UNSTATED: Plan = Plan::Metered {
    daily_budget_usd: 0.0,
};

/// A model list as most servers give it: `data` (an `OpenAI` list) or `models`, each row with an
/// `id`, a `slug` or a `name`. What no Messages call can use is left out.
fn listed(listing: &Value) -> Vec<ModelEntry> {
    let rows = listing
        .get("data")
        .or_else(|| listing.get("models"))
        .and_then(Value::as_array);
    rows.into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row
                .get("id")
                .or_else(|| row.get("slug"))
                .or_else(|| row.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty() && !NOT_CHAT.iter().any(|word| id.contains(word)))
                .map(|id| id.strip_prefix("models/").unwrap_or(id).to_owned())?;
            let label = ["display_name", "displayName", "name"]
                .into_iter()
                .find_map(|field| row.get(field).and_then(Value::as_str))
                .filter(|label| !label.trim().is_empty())
                .map(|label| label.trim().to_owned());
            let released = row
                .get("created")
                .and_then(Value::as_i64)
                .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
                .map(|at| at.format("%Y-%m-%dT%H:%M:%SZ").to_string())
                .or_else(|| Some(row.get("created_at")?.as_str()?.to_owned()));
            let count = |fields: &[&str]| {
                fields
                    .iter()
                    .find_map(|field| row.get(*field).and_then(Value::as_u64))
                    .filter(|tokens| *tokens > 0)
            };
            Some(ModelEntry {
                label,
                released_at: released,
                context_window: count(&["context_window", "context_length", "max_input_tokens"]),
                max_output: count(&["max_output_tokens", "max_completion_tokens", "max_tokens"]),
                ..catalog::entry(&id, None)
            })
        })
        .collect()
}

/// The translator of a listed row: each model speaks its own dialect, as the row's rules say,
/// and a stream is remembered by the session the request named.
struct Listed {
    responses: OpenAiResponses,
    row: &'static Row,
    speaking: Mutex<HashMap<String, Vec<bool>>>,
}

impl Listed {
    fn of(row: &'static Row) -> Self {
        Self {
            responses: responses_of(row),
            row,
            speaking: Mutex::new(HashMap::new()),
        }
    }

    /// Whether a model speaks Responses here (Messages is never translated, so it reads as Chat).
    fn is_responses(&self, model: &str) -> bool {
        self.row.dialect_for(model).0 == Dialect::Responses
    }

    fn said(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<bool>>> {
        self.speaking
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The translator of a whole reply, by its shape: Responses has `output`, Chat `choices`.
    fn by_shape(&self, body: &Value) -> &dyn Translator {
        if body.get("output").is_some() && body.get("choices").is_none() {
            &self.responses
        } else {
            &OpenAiChat
        }
    }
}

impl Translator for Listed {
    fn request(&self, body: &Value, model: &str, session: &str) -> Result<Value, Unsupported> {
        let responses = self.is_responses(model);
        self.said()
            .entry(session.to_owned())
            .or_default()
            .push(responses);
        if responses {
            self.responses.request(body, model, session)
        } else {
            OpenAiChat.request(body, model, session)
        }
    }

    fn response(&self, body: &Value, session: &str) -> Result<Value, Unsupported> {
        self.said().remove(session);
        self.by_shape(body).response(body, session)
    }

    fn stream(&self, session: &str) -> Box<dyn StreamTranslator> {
        let mut said = self.said();
        let responses = said.get_mut(session).and_then(Vec::pop).unwrap_or(false);
        if said.get(session).is_some_and(Vec::is_empty) {
            said.remove(session);
        }
        if responses {
            self.responses.stream(session)
        } else {
            OpenAiChat.stream(session)
        }
    }

    fn gathered(&self, stream: &[u8]) -> Option<Result<Value, Unsupported>> {
        self.responses.gathered(stream)
    }

    fn error(&self, status: u16, body: &[u8]) -> Value {
        OpenAiChat.error(status, body)
    }
}

/// A driver for a name the table has no row for.
struct Unheard(&'static str);

impl Driver for Unheard {
    fn id(&self) -> ProviderId {
        ProviderId::Keyed(self.0)
    }

    fn label(&self) -> &'static str {
        self.0
    }

    fn describe(&self) -> (&'static str, &'static str) {
        (
            "A provider this build has no row for",
            "rust/assets/providers.json names no such provider; run rust/bench/providers.py and rebuild",
        )
    }

    fn auth(&self) -> &'static [AuthScheme] {
        &[]
    }

    fn header_policy(&self) -> HeaderPolicy {
        HeaderPolicy::Allow(&[])
    }

    fn prepare(&self, out: &Outbound<'_>) -> Result<Upstream, Unsupported> {
        Err(Unsupported(format!(
            "{} is with {}, which this build's provider table has no row for; run rust/bench/providers.py and rebuild, or remove the account",
            out.account, self.0
        )))
    }

    fn classify(&self, _reply: &Reply<'_>) -> Verdict {
        Verdict::Next {
            penalty: None,
            why: format!("{} is in no provider table", self.0),
        }
    }

    fn billing(&self, _declared: &Value) -> Billing {
        Billing::Metered {
            daily_budget_usd: 0.0,
        }
    }

    fn caps(&self, _model: &ModelEntry) -> Caps {
        Caps {
            messages_native: false,
            tools: false,
            thinking: Thinking::None,
            cache_control: false,
            images: false,
            context_window: None,
            max_output: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use http::HeaderMap;

    use super::*;
    use crate::model::testkit::{Answer, http_server};
    use crate::providers::Burst;
    use crate::providers::chat::testkit::{claude_code_headers, deliver};

    fn request() -> Value {
        serde_json::json!({
            "model": "claude-opus-5", "max_tokens": 64, "stream": true,
            "system": [
                {"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.0"},
                {"type": "text", "text": "You are Claude Code"}],
            "tools": [{"name": "Bash", "description": "run", "input_schema": {"type": "object"}}],
            "messages": [{"role": "user", "content": "hi"}]
        })
    }

    fn key(secret: &str) -> Credential {
        Credential::Secret(secret.to_owned())
    }

    /// `driver` prepares `request()` for `model` on `credential`, with the account's endpoint.
    fn prepare(
        id: &str,
        endpoint: Option<&str>,
        credential: &Credential,
        model: &str,
        extra: &[(String, String)],
    ) -> Result<Upstream, Unsupported> {
        prepare_body(
            id,
            endpoint,
            credential,
            model,
            extra,
            &request(),
            "/v1/messages?beta=true",
        )
    }

    fn prepare_body(
        id: &str,
        endpoint: Option<&str>,
        credential: &Credential,
        model: &str,
        extra: &[(String, String)],
        body: &Value,
        path: &str,
    ) -> Result<Upstream, Unsupported> {
        let headers = claude_code_headers();
        let raw = Bytes::new();
        let body = Body::from(body);
        let mut access = Access::new(endpoint, credential.clone());
        access.headers = extra.to_vec();
        driver(id)
            .unwrap_or_else(|| panic!("{id} is in the table"))
            .prepare(&Outbound {
                method: &Method::POST,
                path_and_query: path,
                headers: &headers,
                body: Some(&body),
                raw_body: &raw,
                account: "roomy",
                access: &access,
                model,
                one_million: false,
            })
    }

    #[test]
    fn a_chat_row_sends_chat_completions_with_its_key_and_its_quirks() {
        let up = prepare(
            "cloudflare-workers-ai",
            Some("https://api.cloudflare.com/client/v4/accounts/acc/ai/v1/"),
            &key("cf-key"),
            "llama-x",
            &[],
        )
        .unwrap();
        assert!(up.translated);
        assert_eq!(
            up.url,
            "https://api.cloudflare.com/client/v4/accounts/acc/ai/v1/chat/completions"
        );
        let got = deliver(&up);
        assert_eq!(got.seen.method, "POST");
        let names: Vec<&str> = got.headers.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "accept",
                "accept-encoding",
                "authorization",
                "content-type",
                "user-agent"
            ],
            "{:?}",
            got.headers
        );
        let value = |k: &str| got.seen.header(k).unwrap_or_default().to_owned();
        assert_eq!(value("authorization"), "Bearer cf-key");
        assert_eq!(value("accept"), "text/event-stream");
        assert_eq!(value("user-agent"), wire::USER_AGENT);
        assert_eq!(got.body["model"], "llama-x");
        assert_eq!(got.body["max_completion_tokens"], 64);
        assert_eq!(got.body["stream_options"]["include_usage"], true);
        assert_eq!(got.body["messages"][0]["content"], "You are Claude Code");

        let up = prepare("cohere", None, &key("co-key"), "command-x", &[]).unwrap();
        let got = deliver(&up);
        assert_eq!(
            got.seen.path(),
            "/compatibility/v1/chat/completions",
            "the source's base, which has no /v1"
        );
        assert_eq!(
            got.body["max_tokens"], 64,
            "Cohere takes the field as the client names it"
        );
        assert!(got.body.get("max_completion_tokens").is_none());

        let up = prepare(
            "databricks",
            Some("https://dbc.cloud.databricks.com/serving-endpoints//"),
            &key("pat"),
            "endpoint-1",
            &[],
        )
        .unwrap();
        let got = deliver(&up);
        assert_eq!(
            got.seen.path(),
            "/serving-endpoints/endpoint-1/invocations",
            "the model is a serving endpoint"
        );
        assert_eq!(got.body["max_tokens"], 64);

        let extra = [("AI-Resource-Group".to_owned(), "rg-1".to_owned())];
        let up = prepare(
            "sap-ai-core",
            Some("https://api.ai.eu10.hana.ondemand.com/v2"),
            &key("bearer-of-sap"),
            "dep-1",
            &extra,
        )
        .unwrap();
        let got = deliver(&up);
        assert_eq!(
            got.seen.path(),
            "/v2/inference/deployments/dep-1/chat/completions"
        );
        assert_eq!(got.seen.query("api-version").as_deref(), Some("2024-10-21"));
        assert_eq!(
            got.seen.header("ai-resource-group"),
            Some("rg-1"),
            "the account's own header, declared by the profile"
        );
        let bare = prepare(
            "sap-ai-core",
            Some("https://api.ai.eu10.hana.ondemand.com/v2"),
            &key("k"),
            "dep-1",
            &[],
        )
        .unwrap();
        assert!(
            deliver(&bare).seen.header("ai-resource-group").is_none(),
            "a placeholder is never sent as it is"
        );
    }

    #[test]
    fn a_key_goes_where_the_row_says_and_a_token_is_a_bearer() {
        let endpoint = Some("https://my-res.openai.azure.com/openai/v1");
        let up = prepare("azure", endpoint, &key("32-bytes-of-key"), "gpt-4o", &[]).unwrap();
        let got = deliver(&up);
        assert_eq!(got.seen.path(), "/openai/v1/chat/completions");
        assert_eq!(got.seen.header("api-key"), Some("32-bytes-of-key"));
        assert!(got.seen.header("authorization").is_none());
        let jwt = format!("eyJ{}.{}.sig", "hbGciOiJSUzI1NiJ9", "cGF5bG9hZCI");
        let got = deliver(&prepare("azure", endpoint, &key(&jwt), "gpt-4o", &[]).unwrap());
        assert_eq!(
            got.seen.header("authorization"),
            Some(format!("Bearer {jwt}").as_str())
        );
        assert!(got.seen.header("api-key").is_none());

        let asked = prepare("azure", None, &key("k"), "gpt-4o", &[])
            .unwrap_err()
            .0;
        assert!(
            asked.contains("roomy has no endpoint") && asked.contains("{resource}"),
            "{asked}"
        );
        let none = prepare("azure", endpoint, &Credential::None, "gpt-4o", &[])
            .unwrap_err()
            .0;
        assert!(none.contains("holds no key or token"), "{none}");
        let other_path = prepare_body(
            "cohere",
            None,
            &key("k"),
            "m",
            &[],
            &request(),
            "/v1/messages/count_tokens",
        )
        .unwrap_err()
        .0;
        assert!(
            other_path.contains("only /v1/messages is translated"),
            "{other_path}"
        );
        let not_json = serde_json::json!("a string");
        let refused = prepare_body(
            "cohere",
            None,
            &key("k"),
            "m",
            &[],
            &not_json,
            "/v1/messages",
        )
        .unwrap_err()
        .0;
        assert!(
            refused.contains("no messages"),
            "{refused}: the translator refuses what it cannot express"
        );
    }

    #[test]
    fn a_messages_row_sends_messages_with_the_row_s_quirks() {
        let up = prepare(
            "gitlab",
            Some("https://cloud.gitlab.com/ai/v1/proxy/anthropic"),
            &key("gl-token"),
            "claude-sonnet-4.5",
            &[],
        )
        .unwrap();
        assert!(!up.translated);
        let got = deliver(&up);
        assert_eq!(got.seen.path(), "/ai/v1/proxy/anthropic/v1/messages");
        assert_eq!(got.seen.query("beta").as_deref(), Some("true"));
        let names: Vec<&str> = got.headers.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            names,
            [
                "accept",
                "accept-encoding",
                "anthropic-beta",
                "anthropic-version",
                "authorization",
                "content-type",
                "user-agent"
            ],
            "{:?}",
            got.headers
        );
        let value = |k: &str| got.seen.header(k).unwrap_or_default().to_owned();
        assert_eq!(value("authorization"), "Bearer gl-token");
        assert_eq!(
            value("anthropic-beta"),
            "context-1m-2025-08-07",
            "the row's, never the client's"
        );
        assert_eq!(value("user-agent"), wire::USER_AGENT);
        assert_eq!(
            got.body["system"],
            serde_json::json!([{"type": "text", "text": "You are Claude Code"}]),
            "the attribution block is out, the other blocks as they came"
        );
        assert!(got.body.get("metadata").is_none());
        let bare = prepare("gitlab", None, &key("gl-token"), "claude-sonnet-4.5", &[]).unwrap();
        assert!(
            bare.url
                .starts_with("https://cloud.gitlab.com/ai/v1/proxy/anthropic/v1/messages"),
            "{}",
            bare.url
        );

        let vertex = prepare(
            "google-vertex",
            Some("https://us-east5-aiplatform.googleapis.com/v1/projects/prj/locations/us-east5"),
            &key("ya29.vertex"),
            "claude-opus-5",
            &[],
        )
        .unwrap();
        assert_eq!(
            vertex.url,
            "https://us-east5-aiplatform.googleapis.com/v1/projects/prj/locations/us-east5/publishers/anthropic/models/claude-opus-5:streamRawPredict",
            "the model in the path, the streamed verb for a streamed call"
        );
        let got = deliver(&vertex);
        assert!(
            got.body.get("model").is_none(),
            "the model is in the path on Vertex"
        );
        assert_eq!(got.body["anthropic_version"], "2023-06-01");
        assert_eq!(got.seen.header("authorization"), Some("Bearer ya29.vertex"));

        let bearer = prepare(
            "amazon-bedrock",
            None,
            &key("bedrock-api-key"),
            "claude-opus-5",
            &[],
        )
        .unwrap();
        assert_eq!(
            bearer.url, "https://bedrock-mantle.us-east-1.api.aws/anthropic/v1/messages?beta=true",
            "the region's default"
        );
        assert_eq!(
            deliver(&bearer).seen.header("authorization"),
            Some("Bearer bedrock-api-key")
        );
    }

    #[test]
    fn vertex_sends_the_plain_verb_to_an_unstreamed_call() {
        let still = serde_json::json!({"model": "claude-opus-5", "max_tokens": 8, "system": "sys", "messages": [{"role": "user", "content": "hi"}]});
        let up = prepare_body(
            "google-vertex",
            Some("https://us-east5-aiplatform.googleapis.com/v1/projects/prj/locations/us-east5"),
            &key("t"),
            "claude-opus-5",
            &[],
            &still,
            "/v1/messages",
        )
        .unwrap();
        assert!(
            up.url
                .ends_with("/publishers/anthropic/models/claude-opus-5:rawPredict"),
            "{}",
            up.url
        );
        let got = deliver(&up);
        assert_eq!(
            got.body["system"], "sys",
            "a system string is kept as it is"
        );
    }

    #[test]
    fn bedrock_signs_with_the_credential_aws_prints() {
        let printed = r#"{"AccessKeyId":"AKIAEXAMPLE","SecretAccessKey":"wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY","SessionToken":"FwoGZXIvYXdzEBYa"}"#;
        let up = prepare(
            "amazon-bedrock",
            Some("https://bedrock-mantle.eu-west-2.api.aws/anthropic/v1"),
            &key(printed),
            "claude-opus-5",
            &[],
        )
        .unwrap();
        let value = |k: &str| {
            up.headers
                .get(k)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        let authorization = value("authorization");
        assert!(
            authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/"),
            "{authorization}"
        );
        assert!(authorization.contains("/eu-west-2/bedrock-mantle/aws4_request, SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date;x-amz-security-token, Signature="), "{authorization}");
        assert_eq!(value("x-amz-security-token"), "FwoGZXIvYXdzEBYa");
        assert_eq!(value("x-amz-content-sha256").len(), 64);
        assert_eq!(value("x-amz-date").len(), 16);
        assert_eq!(value("content-type"), "application/json");
        assert_eq!(value("anthropic-version"), "2023-06-01");
        // Another body is another payload hash, so another signature.
        let other = prepare(
            "amazon-bedrock",
            Some("https://bedrock-mantle.eu-west-2.api.aws/anthropic/v1"),
            &key(printed),
            "claude-haiku-5",
            &[],
        )
        .unwrap();
        let other_hash = other
            .headers
            .get("x-amz-content-sha256")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        assert_ne!(other_hash, value("x-amz-content-sha256"));
        let no_region = prepare(
            "amazon-bedrock",
            Some("https://example.test/anthropic/v1"),
            &key(printed),
            "m",
            &[],
        )
        .unwrap_err()
        .0;
        assert!(no_region.contains("names no AWS region"), "{no_region}");
    }

    #[test]
    fn a_listed_row_sends_each_model_to_its_own_api() {
        let copilot = |model: &str| {
            prepare(
                "github-copilot",
                None,
                &key("github-oauth-token"),
                model,
                &[],
            )
            .unwrap()
        };
        let claude = copilot("claude-sonnet-4.5");
        assert!(!claude.translated);
        assert_eq!(
            claude.url,
            "https://api.githubcopilot.com/v1/messages?beta=true"
        );
        let got = deliver(&claude);
        assert_eq!(
            got.seen.header("x-initiator"),
            Some("user"),
            "a turn a person typed is billed as one"
        );
        assert_eq!(
            got.seen.header("authorization"),
            Some("Bearer github-oauth-token")
        );
        let gpt = copilot("gpt-5-codex");
        assert!(gpt.translated);
        assert_eq!(gpt.url, "https://api.githubcopilot.com/responses");
        let value = |k: &str| {
            gpt.headers
                .get(k)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        assert_eq!(value("x-github-api-version"), "2026-08-01");
        assert_eq!(
            value("session-id"),
            cache_key("s-1"),
            "the same value as the body's cache key"
        );
        let got = deliver(&gpt);
        assert_eq!(got.body["model"], "gpt-5-codex");
        assert_eq!(got.body["stream"], true);
        let old = copilot("gpt-4o");
        assert!(old.translated);
        assert_eq!(old.url, "https://api.githubcopilot.com/chat/completions");

        let gateway = |model: &str| {
            prepare(
                "cloudflare-ai-gateway",
                Some("https://api.cloudflare.com/client/v4/accounts/acc/ai/v1"),
                &key("cf-token"),
                model,
                &[],
            )
            .unwrap()
        };
        let claude = gateway("anthropic/claude-sonnet-4.5");
        assert_eq!(
            claude.url,
            "https://gateway.ai.cloudflare.com/v1/acc/default/anthropic/v1/messages?beta=true",
            "the rule's base, the account's values read back from the endpoint"
        );
        let got = deliver(&claude);
        assert_eq!(got.body["model"], "claude-sonnet-4-5");
        assert_eq!(
            got.seen.header("cf-aig-authorization"),
            Some("Bearer cf-token")
        );
        assert!(got.seen.header("authorization").is_none());
        let openai = gateway("openai/gpt-x");
        assert!(openai.translated);
        assert_eq!(
            openai.url,
            "https://gateway.ai.cloudflare.com/v1/acc/default/openai/responses"
        );
        assert_eq!(deliver(&openai).body["model"], "gpt-x");
        let rest = gateway("@cf/llama");
        assert_eq!(
            rest.url,
            "https://api.cloudflare.com/client/v4/accounts/acc/ai/v1/chat/completions"
        );
        let got = deliver(&rest);
        assert_eq!(got.seen.header("cf-aig-gateway-id"), Some("default"));
        assert_eq!(got.seen.header("authorization"), Some("Bearer cf-token"));
        assert!(
            driver("github-copilot").unwrap().translator().is_some(),
            "one translator that tells each model's reply"
        );
        assert!(driver("gitlab").unwrap().translator().is_none());
    }

    #[test]
    fn a_listed_translator_asks_each_model_in_its_own_dialect() {
        let dispatcher = Listed::of(row("github-copilot").unwrap());
        let body = serde_json::json!({"model":"gpt-5-codex","max_tokens":8,"messages":[{"role":"user","content":"hi"}]});
        assert!(
            dispatcher.request(&body, "gpt-5-codex", "s-9").is_ok(),
            "asked as Responses"
        );
        let chat = dispatcher.request(&body, "gpt-4o", "s-8").unwrap();
        assert!(
            chat.get("store").is_none() && chat.get("stream").is_none(),
            "gpt-4o is asked as Chat: {chat}"
        );
        assert_eq!(
            *dispatcher.said().get("s-9").unwrap(),
            [true],
            "the stream will be read as Responses"
        );
        assert_eq!(
            dispatcher.said().get("s-8").map(Vec::as_slice),
            Some(&[false][..])
        );
        let chat_reply = serde_json::json!({"id":"c","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}});
        let as_chat = dispatcher.response(&chat_reply, "s-8").unwrap();
        assert!(
            as_chat.get("choices").is_none() && as_chat["content"][0]["type"] == "text",
            "{as_chat}"
        );
        assert!(
            dispatcher.said().get("s-8").is_none(),
            "a whole reply forgets what was asked"
        );
        let error = dispatcher.error(429, br#"{"error":{"code":"rate_limit_exceeded"}}"#);
        assert_eq!(error["error"]["type"], "rate_limit_error");
        assert_eq!(dispatcher.stream("s-9").feed(b"").len(), 0);
        assert!(
            dispatcher.said().get("s-9").is_none(),
            "a stream forgets what was asked"
        );
        let _ = dispatcher.stream("never-asked").feed(b"");
    }

    fn verdict_with(
        id: &str,
        status: u16,
        body: &str,
        retry_after: Option<&str>,
        attempts: u64,
        error: Option<&str>,
    ) -> Verdict {
        let mut headers = HeaderMap::new();
        if let Some(wait) = retry_after {
            headers.insert("retry-after", wait.parse().unwrap());
        }
        let reply = Reply {
            status,
            headers: &headers,
            body: Some(body.as_bytes()),
            error,
            streamed: false,
            now_ms: 0.0,
            attempts,
            burst: Burst::default(),
            tier: None,
            jitter: 0.5,
        };
        driver(id).unwrap().classify(&reply)
    }

    fn verdict(
        id: &str,
        status: u16,
        body: &str,
        retry_after: Option<&str>,
        attempts: u64,
    ) -> Verdict {
        verdict_with(id, status, body, retry_after, attempts, None)
    }

    fn penalty_ms(verdict: &Verdict) -> Option<u64> {
        match verdict {
            Verdict::Next { penalty, .. } => penalty.as_ref().and_then(|p| p.for_ms),
            _ => None,
        }
    }

    fn why(verdict: &Verdict) -> String {
        match verdict {
            Verdict::Next { why, .. } => why.clone(),
            _ => String::new(),
        }
    }

    #[test]
    fn a_google_plan_is_asked_at_its_one_endpoint_with_the_token_and_no_key_header() {
        let mut body = request();
        body["stream"] = Value::Bool(false);
        let token = key("ga-1");
        let up = prepare_body(
            "google-ai-plan",
            None,
            &token,
            "gemini-x",
            &[],
            &body,
            "/v1/messages",
        );
        let up = up.unwrap();
        assert_eq!(
            up.url,
            "https://generativelanguage.googleapis.com/v1beta/interactions:createPerUserQuota"
        );
        assert_eq!(up.headers["authorization"], "Bearer ga-1");
        assert_eq!(up.headers["accept"], "text/event-stream", "it only streams");
        for name in ["x-goog-api-key", "session-id", "x-claude-code-session-id"] {
            assert!(!up.headers.contains_key(name), "{name}");
        }
        let sent: Value = serde_json::from_slice(&up.body).unwrap();
        assert_eq!(sent["model"], "gemini-x");
        assert_eq!(
            (&sent["stream"], &sent["store"]),
            (&Value::Bool(true), &Value::Bool(false))
        );
        assert_eq!(sent["system_instruction"], "You are Claude Code");
        let translator = driver("google-ai-plan").unwrap().translator().unwrap();
        assert!(
            translator.gathered(b"").unwrap().is_err(),
            "Interactions reads it"
        );
    }

    #[test]
    fn a_429_is_judged_by_its_code_and_its_words() {
        let spent = r#"{"error":{"type":"insufficient_quota","code":"insufficient_quota","message":"You exceeded your current quota"}}"#;
        let out = verdict("cloudflare-workers-ai", 429, spent, None, 0);
        assert_eq!(penalty_ms(&out), Some(COOLDOWN_CAP_MS));
        assert!(
            why(&out).contains("insufficient_quota: you exceeded your current quota"),
            "{}",
            why(&out)
        );
        let budget = r#"{"error":"Your team has either used all available credits or reached its monthly spending limit"}"#;
        assert_eq!(
            penalty_ms(&verdict("cohere", 429, budget, None, 0)),
            Some(COOLDOWN_CAP_MS),
            "the words that came with xAI's driver"
        );
        let room = r#"{"error":"The model is at capacity, try again later"}"#;
        assert_eq!(
            penalty_ms(&verdict("cohere", 429, room, None, 0)),
            Some(NO_ROOM_MS)
        );
        let slow = r#"{"code":"slow_down","error":"You are sending requests too frequently and have reached the rate limit."}"#;
        assert_eq!(
            verdict("cohere", 429, slow, Some("3"), 0),
            Verdict::RetrySame { after_ms: 3000 }
        );
        assert_eq!(
            penalty_ms(&verdict("cohere", 429, slow, Some("300"), 0)),
            Some(300_000),
            "a long wait is a spent limit"
        );
        assert_eq!(
            verdict("cohere", 429, slow, Some("3"), 1),
            Verdict::RetrySame { after_ms: 3000 },
            "the burst's second wait"
        );
        assert_eq!(
            penalty_ms(&verdict("cohere", 429, slow, None, 2)),
            Some(60_000),
            "then the account sits out a minute"
        );
        assert_eq!(
            verdict("cohere", 429, "", None, 0),
            Verdict::RetrySame { after_ms: 1000 },
            "a 429 with no words is paced"
        );
    }

    #[test]
    fn a_short_lived_token_refused_is_had_again_and_a_key_sits_out() {
        for short in [
            "azure",
            "amazon-bedrock",
            "gitlab",
            "github-copilot",
            "openai",
        ] {
            assert_eq!(
                verdict(short, 401, "", None, 0),
                Verdict::Reauth,
                "{short}: its token is had again"
            );
        }
        for long in ["cohere", "cloudflare-workers-ai"] {
            assert_eq!(
                penalty_ms(&verdict(
                    long,
                    401,
                    r#"{"error":{"code":"invalid_api_key"}}"#,
                    None,
                    0
                )),
                Some(3_600_000),
                "{long}"
            );
        }
        assert_eq!(
            penalty_ms(&verdict("cohere", 403, "{}", None, 0)),
            Some(600_000)
        );
        assert_eq!(
            verdict("cohere", 529, "{}", None, 0),
            Verdict::RetrySame { after_ms: 500 }
        );
        assert!(matches!(
            verdict("cohere", 529, "{}", None, 1),
            Verdict::Next { penalty: None, .. }
        ));
        assert_eq!(
            verdict(
                "cohere",
                400,
                r#"{"error":{"code":"context_length_exceeded","message":"too long"}}"#,
                None,
                0
            ),
            Verdict::Surface,
            "Claude Code compacts on it"
        );
        assert_eq!(verdict("cohere", 200, "", None, 0), Verdict::Serve);
        assert!(matches!(
            verdict("cohere", 404, "{}", None, 0),
            Verdict::Next { penalty: None, .. }
        ));
        assert_eq!(
            verdict("cohere", 503, "{}", None, 0),
            Verdict::RetrySame { after_ms: 500 }
        );
        assert_eq!(
            verdict_with("cohere", 0, "", None, 0, Some("connection reset")),
            Verdict::RetrySame { after_ms: 250 }
        );
        assert!(
            matches!(verdict_with("cohere", 0, "", None, 1, Some("connection reset")), Verdict::Next { penalty: Some(p), .. } if p.for_ms == Some(60_000))
        );
    }

    #[test]
    fn the_billing_is_what_the_profile_declares_and_the_caps_come_from_the_file() {
        let metered = driver("cohere")
            .unwrap()
            .billing(&serde_json::json!({"plan": "metered", "dailyBudgetUsd": 5.5}));
        assert_eq!(
            metered,
            Billing::Metered {
                daily_budget_usd: 5.5
            }
        );
        assert_eq!(
            driver("cohere").unwrap().billing(&serde_json::json!({})),
            Billing::Metered {
                daily_budget_usd: 0.0
            },
            "no budget, never spent"
        );
        let no_file = Keyed::under("cohere", None).unwrap();
        let caps = no_file.caps(&catalog::entry("command-x", Some("Command X".to_owned())));
        assert!(caps.tools && caps.images && !caps.messages_native && !caps.cache_control);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("cache")).unwrap();
        let file = models::File {
            version: 1,
            source: models::SOURCE.to_owned(),
            fetched_at: 0.0,
            providers: BTreeMap::from([(
                "cohere".to_owned(),
                BTreeMap::from([(
                    "command-x".to_owned(),
                    Facts {
                        window: Some(262_144),
                        output: Some(4_096),
                        input_usd: Some(0.0),
                        cached_usd: None,
                        written_usd: None,
                        output_usd: None,
                        tools: Some(true),
                        images: Some(false),
                        takes: None,
                    },
                )]),
            )]),
        };
        std::fs::write(
            models::path(&crate::model::paths::Home::at(dir.path())),
            serde_json::to_string(&file).unwrap(),
        )
        .unwrap();
        let with_file = Keyed::under("cohere", Some(dir.path().to_path_buf())).unwrap();
        let caps = with_file.caps(&catalog::entry("command-x", None));
        assert!(
            caps.tools && !caps.images,
            "tools and images from models.dev, unknown ones allowed"
        );
        assert!(
            with_file.caps(&catalog::entry("unheard", None)).images,
            "unknown is not refused"
        );
    }

    #[test]
    fn models_are_asked_of_the_provider_first_and_filled_from_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (base, log) = http_server(|_| {
            Answer::ok(
                &serde_json::json!({"object":"list","data":[{"id":"@cf/new","created":1_797_000_000},{"id":"text-embedding-4","created":1},{"display_name":"No id"}]}),
            )
        });
        let home = Some(dir.path().to_path_buf());
        let url = format!("{base}/ai/v1");
        let before = Keyed::under("cloudflare-workers-ai", home.clone())
            .unwrap()
            .catalog(&Access::new(Some(&url), key("cf-key")))
            .unwrap();
        let ids: Vec<&str> = before.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            ["@cf/new"],
            "a row without an id is no model, and an embedding serves no Messages call"
        );
        assert_eq!(
            before[0].context_window, None,
            "the list says nothing of a window, and there is no file yet"
        );
        let seen = log.lock().unwrap().remove(0);
        assert_eq!(
            (seen.method.as_str(), seen.path()),
            ("GET", "/ai/v1/models")
        );
        assert_eq!(seen.header("authorization"), Some("Bearer cf-key"));
        assert_eq!(
            seen.header("user-agent"),
            Some("cdeck"),
            "a listing carries a generic agent"
        );

        std::fs::create_dir(dir.path().join("cache")).unwrap();
        let file = models::File {
            version: 1,
            source: models::SOURCE.to_owned(),
            fetched_at: 0.0,
            providers: BTreeMap::from([(
                "cloudflare-workers-ai".to_owned(),
                BTreeMap::from([(
                    "@cf/new".to_owned(),
                    Facts {
                        window: Some(262_144),
                        output: Some(4_096),
                        input_usd: Some(0.0),
                        cached_usd: None,
                        written_usd: None,
                        output_usd: None,
                        tools: Some(true),
                        images: Some(false),
                        takes: None,
                    },
                )]),
            )]),
        };
        std::fs::write(
            models::path(&crate::model::paths::Home::at(dir.path())),
            serde_json::to_string(&file).unwrap(),
        )
        .unwrap();
        let after = Keyed::under("cloudflare-workers-ai", home)
            .unwrap()
            .catalog(&Access::new(Some(&url), key("cf-key")))
            .unwrap();
        assert_eq!(
            (after[0].context_window, after[0].max_output),
            (Some(262_144), Some(4_096)),
            "what the list leaves out comes from models.dev"
        );
    }

    #[test]
    fn a_list_is_asked_with_the_rows_own_header_or_refused_in_words() {
        let (base, log) = http_server(|_| {
            Answer::ok(&serde_json::json!({"object":"list","data":[{"id":"one"}]}))
        });
        let azure = Keyed::under("azure", None).unwrap();
        azure
            .catalog(&Access::new(
                Some(&*format!("{base}/openai/v1")),
                key("az-key"),
            ))
            .unwrap();
        let seen = log.lock().unwrap().remove(0);
        assert_eq!(
            seen.header("api-key"),
            Some("az-key"),
            "the list is asked with the row's own header"
        );
        assert!(seen.header("authorization").is_none());
        assert!(
            Keyed::under("google-vertex", None)
                .unwrap()
                .catalog(&Access::new(None, key("k")))
                .unwrap_err()
                .contains("lists no models")
        );
        let no_key = azure
            .catalog(&Access::new(
                Some("https://r.openai.azure.com/openai/v1"),
                Credential::None,
            ))
            .unwrap_err();
        assert!(no_key.contains("no Azure OpenAI key"), "{no_key}");
        assert!(
            Keyed::under("azure", None)
                .unwrap()
                .catalog(&Access::new(None, key("k")))
                .unwrap_err()
                .contains("{resource}")
        );
        assert!(
            Keyed::under("cohere", None)
                .unwrap()
                .catalog(&Access::new(Some("http://127.0.0.1:9/v1"), key("k")))
                .is_err()
        );
        assert_eq!(
            driver("cohere")
                .unwrap()
                .observe(&HeaderMap::new(), 0.0)
                .len(),
            0,
            "silence is no window"
        );
    }

    #[test]
    fn a_name_without_a_row_is_refused_in_words() {
        let unheard = driver_of("no-such-provider");
        assert_eq!(unheard.label(), "no-such-provider");
        assert_eq!(unheard.auth(), []);
        let headers = HeaderMap::new();
        let refused = unheard
            .prepare(&Outbound {
                method: &Method::POST,
                path_and_query: "/v1/messages",
                headers: &headers,
                body: None,
                raw_body: &Bytes::new(),
                account: "roomy",
                access: &Access::secret("k"),
                model: "m",
                one_million: false,
            })
            .unwrap_err()
            .0;
        assert!(
            refused.contains("roomy") && refused.contains("providers.py"),
            "{refused}"
        );
        assert!(
            std::ptr::eq(driver_of("no-such-provider"), unheard),
            "one per name"
        );
        for row in table::rows() {
            assert!(driver(&row.id).is_some(), "{}: a driver per row", row.id);
            assert_eq!(
                driver(&row.id).unwrap().id(),
                ProviderId::Keyed(row.id.as_str())
            );
        }
        assert!(driver("no-such-provider").is_none());
    }
}
