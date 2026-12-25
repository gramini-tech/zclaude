//! The provider table: one row per provider cdeck reaches through [`super::Keyed`], made by
//! `rust/bench/providers.py` from models.dev's `api.json` and its overrides file, and compiled in.
//!
//! A row is data: where the API is (`{placeholders}` are asked at sign-in), which dialect it
//! speaks, the ways in, and the quirks a server has (extra headers, a path of its own, a field it
//! refuses). The driver reads them and holds no provider's name. Models, prices and limits are not
//! here: [`super::models`] keeps the models.dev file.
//!
//! The file is read once and checked: every row has a dialect and a way in. A row that fails keeps
//! the whole table out and [`error`] says which, so a bad generated file is a failed test and an
//! empty table at run time, never a panic.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::carried::{Carried, carried};
use crate::providers::{AuthKind, AuthScheme, Isolation, Question, Refresher, SignIn};

/// The generated table (`rust/bench/providers.py` writes it).
const ASSET: Carried = carried!("providers.json");

/// A row's `models`: the provider lists no models of its own.
pub const NO_MODELS: &str = "none";

/// The placeholder a path fills with the model it sends.
pub const MODEL: &str = "model";

/// The placeholder a header fills with who a turn is from: `user` for one a person typed,
/// `agent` for one that carries on with tool results (Copilot bills by it).
pub const INITIATOR: &str = "initiator";

/// The placeholder a header fills with a key of the session, by which a provider keeps its cache.
pub const SESSION: &str = "session";

/// The placeholders the driver fills itself; the account is asked for every other.
const BY_DRIVER: [&str; 3] = [MODEL, INITIATOR, SESSION];

/// The `AWS` service a signature is for, where a row names none.
pub const AWS_BEDROCK: &str = "bedrock";

/// Key prefixes that name their provider: a pasted key finds its row by them.
const KEY_PREFIXES: &[(&str, &str)] = &[
    ("gsk_", "groq"),
    ("sk-or-", "openrouter"),
    ("xai-", "xai"),
    ("nvapi-", "nvidia"),
    ("pplx-", "perplexity"),
];

/// Why the table is empty, when it is.
static FAULT: OnceLock<String> = OnceLock::new();
static ROWS: OnceLock<&'static [Row]> = OnceLock::new();

/// Which wire format a provider speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dialect {
    /// Anthropic Messages.
    Messages,
    /// `OpenAI` Chat Completions.
    Chat,
    /// `OpenAI` Responses.
    Responses,
    /// Google's Interactions, as a plan is served by it.
    Interactions,
    /// Each model names its own ([`Row::dialect_for`]).
    Listed,
}

impl Dialect {
    /// As the table writes it.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::Chat => "chat",
            Self::Responses => "responses",
            Self::Interactions => "interactions",
            Self::Listed => "listed",
        }
    }

    /// The path a call goes to under a rule's base, where the rule names none.
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::Messages => "/messages",
            Self::Chat => "/chat/completions",
            Self::Interactions => "/interactions",
            // A rule is never `listed` itself; the arm keeps the match whole.
            Self::Responses | Self::Listed => "/responses",
        }
    }
}

/// How an account signs in and is let in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    /// A key pasted at `account add`.
    Key,
    /// A key read from the row's first environment variable.
    Env,
    /// A short-lived token from the vendor's own command (`az account get-access-token`).
    Command(String),
    /// A short-lived token had for the key at the row's [`Token`] address.
    Exchange,
    /// An `AWS` SigV4 signature with credentials as `aws configure export-credentials` prints them.
    SigV4,
    /// A device sign-in, run by the flow of this name in `accounts::oauth`.
    Device(String),
    /// A browser sign-in, run by the flow of this name in `accounts::oauth`.
    Browser(String),
}

impl How {
    /// The command's words.
    #[must_use]
    pub fn argv(&self) -> Vec<&str> {
        match self {
            Self::Command(command) => command.split_whitespace().collect(),
            _ => Vec::new(),
        }
    }

    /// The name of the flow in `accounts::oauth`, for a device or browser sign-in.
    #[must_use]
    pub fn flow(&self) -> Option<&str> {
        match self {
            Self::Device(flow) | Self::Browser(flow) => Some(flow),
            _ => None,
        }
    }
}

/// How a key is had for a short-lived token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Style {
    /// The key as a bearer at the token address (GitHub's token for Copilot).
    Bearer,
    /// A form body with the grant and the key (`watsonx`: an `IBM` Cloud API key).
    Body,
    /// `Basic clientid:clientsecret` of two fields of a pasted `JSON` key (`SAP AI Core`).
    BasicJson,
}

/// The verb a token address is called with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    /// `GET`, as GitHub's token address is.
    Get,
    /// `POST`, as GitLab's direct access is.
    Post,
}

/// Where a short-lived token comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// The token address, with `{placeholders}` the account filled at sign-in.
    pub url: String,
    pub style: Style,
    pub method: Method,
    /// `grant_type`, where there is one.
    pub grant: Option<String>,
    /// The body's field that carries the key ([`Style::Body`]).
    pub param: Option<String>,
    /// The reply's field that holds the token.
    pub field: String,
    /// The reply's field that says how long it is good: seconds, or a date.
    pub expires: Option<String>,
}

/// What a listed row does to a model id before it sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelId {
    /// Sends it as it is.
    Keep,
    /// Sends it without the prefix that chose the rule.
    Strip,
    /// [`Self::Strip`], with dots as dashes (Cloudflare's gateway names Claude models).
    Dash,
}

/// One rule of a listed row: the models whose id starts with one of `models`, and where they go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub api: Dialect,
    pub models: Vec<String>,
    /// `None`: the row's base.
    pub base: Option<String>,
    /// `None`: the dialect's own path under the base.
    pub path: Option<String>,
    pub model: ModelId,
    /// `None`: the row's own way with a key.
    pub key_header: Option<String>,
}

impl Rule {
    /// The longest of its starts that this model's id has.
    fn start_of(&self, model: &str) -> Option<&str> {
        let starts = self.models.iter().map(String::as_str);
        starts
            .filter(|start| model.starts_with(start))
            .max_by_key(|start| start.len())
    }

    /// The model this rule sends.
    #[must_use]
    pub fn model_id(&self, model: &str) -> String {
        if self.model == ModelId::Keep {
            return model.to_owned();
        }
        let start = self.start_of(model).unwrap_or_default();
        let rest = model.strip_prefix(start).unwrap_or(model);
        if self.model == ModelId::Dash {
            rest.replace('.', "-")
        } else {
            rest.to_owned()
        }
    }
}

/// What one server has that its dialect does not say.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Quirks {
    /// The header a key goes in, where it is not the bearer.
    pub key_header: Option<String>,
    /// The secret goes as a bearer when it starts with this, else in `key_header` (a token is a
    /// `JWT`, which starts `eyJ`; a key does not).
    pub bearer_when: Option<String>,
    /// Sent with every call, a placeholder filled from what the account was asked for.
    pub headers: Vec<(String, String)>,
    /// The call's path under the base, where the dialect's own is not it.
    pub path: Option<String>,
    /// The same for a streamed call (Vertex's `:streamRawPredict`).
    pub stream_path: Option<String>,
    /// Added to the call's address.
    pub query: Option<String>,
    /// Where the model list is; [`NO_MODELS`]: the provider has none.
    pub models: Option<String>,
    /// The ids offered of the models that models.dev has; empty: all of them.
    pub offers: Vec<String>,
    /// Request fields the server refuses.
    pub drop: Vec<String>,
    /// Request fields set to a value.
    pub set: Vec<(String, String)>,
    /// The field that carries the client's `max_tokens` in Chat (it is
    /// `max_completion_tokens` there unless a row says otherwise).
    pub limit_field: Option<String>,
    /// The `AWS` service a signature is for.
    pub aws: Option<String>,
    /// Anthropic's own models answer: the cache marks stay, thinking that Anthropic did not sign
    /// goes, and the betas a body needs are passed.
    pub claude: bool,
    pub listed: Vec<Rule>,
    pub token: Option<Token>,
}

impl Quirks {
    /// The path a Messages call takes, where the row has one of its own: the streamed one when
    /// the call streams and the row has that too.
    #[must_use]
    pub fn path_template(&self, stream: bool) -> Option<&str> {
        match (stream, self.stream_path.as_deref(), self.path.as_deref()) {
            (true, Some(streamed), _) => Some(streamed),
            (_, _, path) => path,
        }
    }

    /// The request without the fields the server refuses, with the fields it needs. A value with a
    /// placeholder takes it from `values`; one that nothing fills leaves the field out, and the
    /// server's own words say what is missing.
    pub fn shape(&self, body: &mut Map<String, Value>, values: &BTreeMap<String, String>) {
        for field in &self.drop {
            body.remove(field);
        }
        for (field, value) in &self.set {
            if let Ok(filled) = fill(value, values) {
                body.insert(field.clone(), Value::String(filled));
            }
        }
    }

    /// The headers a call sends, their placeholders filled from the account's `values`; one that
    /// nothing fills is left out, and the server's own words say what is missing.
    #[must_use]
    pub fn headers_for(&self, values: &BTreeMap<String, String>) -> Vec<(&str, String)> {
        self.headers
            .iter()
            .filter_map(|(name, value)| Some((name.as_str(), fill(value, values).ok()?)))
            .collect()
    }
}

/// One provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: String,
    pub name: String,
    /// The API's base, with `{placeholders}` asked at sign-in.
    pub base: String,
    pub dialect: Dialect,
    pub how: Vec<How>,
    /// Environment variables a key is read from, in order.
    pub env: Vec<String>,
    /// Environment variables that fill a placeholder of the base: (variable, placeholder).
    pub fill: Vec<(String, String)>,
    /// A placeholder's value when nothing gives one.
    pub defaults: BTreeMap<String, String>,
    pub quirks: Quirks,
    /// The name models.dev files its models under, where it is not `id`.
    pub catalogue: Option<String>,
    /// The ways its accounts are signed in, as `account add` offers them.
    pub auth: Vec<AuthScheme>,
    /// What an account is, and how: the two lines a form shows.
    words: (String, String),
}

/// What a search read the text as, and the rows it found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found<'a> {
    /// `name`, `key` or `url`.
    pub kind: &'static str,
    pub rows: Vec<&'a Row>,
}

/// The table's rows, in the file's order; empty when the file failed its check ([`error`]).
#[must_use]
pub fn rows() -> &'static [Row] {
    ROWS.get_or_init(|| match build(&ASSET.text()) {
        Ok(rows) => Box::leak(rows.into_boxed_slice()),
        Err(why) => {
            let _ = FAULT.set(why);
            &[]
        }
    })
}

/// Why the table is empty, when it is: the first row that failed its check.
#[must_use]
pub fn error() -> Option<&'static str> {
    rows()
        .is_empty()
        .then(|| FAULT.get().map(String::as_str))
        .flatten()
}

/// The row of a provider by its id.
#[must_use]
pub fn row(id: &str) -> Option<&'static Row> {
    rows().iter().find(|row| row.id == id)
}

/// The generated file as rows, checked: every row has a dialect and a way in.
///
/// # Errors
///
/// The file is not read, or a row fails its check; the message names the row.
pub fn build(text: &str) -> Result<Vec<Row>, String> {
    let file: File =
        serde_json::from_str(text).map_err(|e| format!("the provider table is not read ({e})"))?;
    if file.version != 1 {
        return Err(format!(
            "the provider table is version {} and this build reads 1",
            file.version
        ));
    }
    let mut rows: Vec<Row> = Vec::with_capacity(file.rows.len());
    for wire in file.rows {
        let row = Row::built(wire)?;
        if rows.iter().any(|other| other.id == row.id) {
            return Err(format!("{}: two rows", row.id));
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err("the provider table has no rows".to_owned());
    }
    Ok(rows)
}

impl Row {
    /// The call's dialect for a model: a listed row's rule whose start of an id fits the most of
    /// this one, else the row's.
    #[must_use]
    pub fn dialect_for(&self, model: &str) -> (Dialect, Option<&Rule>) {
        let rule = (self.quirks.listed.iter())
            .filter_map(|rule| Some((rule.start_of(model)?, rule)))
            .max_by_key(|(start, _)| start.len())
            .map(|(_, rule)| rule);
        match (self.dialect, rule) {
            (Dialect::Listed, Some(rule)) => (rule.api, Some(rule)),
            (Dialect::Listed, None) => (Dialect::Chat, None),
            (dialect, _) => (dialect, None),
        }
    }

    /// The values a rule of another base is filled with: the account's endpoint read against the
    /// row's own base, then the defaults.
    #[must_use]
    pub fn values_in(&self, endpoint: &str) -> BTreeMap<String, String> {
        let mut values = self.defaults.clone();
        values.extend(
            capture(&self.base, endpoint)
                .into_iter()
                .filter(|(_, value)| !value.is_empty()),
        );
        values
    }

    /// Every placeholder the account is asked for, in order; `{model}` is not one.
    #[must_use]
    pub fn placeholders(&self) -> Vec<String> {
        let mut templates = vec![self.base.as_str()];
        templates.extend(self.quirks.headers.iter().map(|(_, value)| value.as_str()));
        templates.extend(self.quirks.set.iter().map(|(_, value)| value.as_str()));
        self.quirks
            .token
            .iter()
            .map(|token| token.url.as_str())
            .for_each(|url| templates.push(url));
        let mut out: Vec<String> = Vec::new();
        for name in templates.iter().flat_map(|t| placeholders(t)) {
            if !BY_DRIVER.contains(&name.as_str()) && !out.contains(&name) {
                out.push(name);
            }
        }
        out
    }

    /// The placeholders as a form asks for them.
    #[must_use]
    pub fn asks(&self) -> Vec<Question> {
        self.placeholders()
            .into_iter()
            .map(|name| Question {
                default: self.defaults.get(&name).cloned(),
                environment: self
                    .fill
                    .iter()
                    .filter(|(_, placeholder)| *placeholder == name)
                    .map(|(variable, _)| variable.clone())
                    .collect(),
                name,
            })
            .collect()
    }

    /// The endpoint an account of this row is sent to: what the person gave at sign-in, then the
    /// environment (`fill`), then the defaults.
    ///
    /// # Errors
    ///
    /// A placeholder nothing fills; the message names it and the variable that would.
    pub fn endpoint(
        &self,
        environment: impl Fn(&str) -> Option<String>,
        asked: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        let mut values = self.defaults.clone();
        for (variable, placeholder) in &self.fill {
            if let Some(found) = environment(variable).filter(|v| !v.trim().is_empty()) {
                values.insert(placeholder.clone(), found.trim().to_owned());
            }
        }
        values.extend(asked.iter().map(|(k, v)| (k.clone(), v.clone())));
        let unfilled = std::iter::once(&self.base)
            .chain(self.quirks.set.iter().map(|(_, value)| value))
            .find_map(|template| fill(template, &values).err());
        if let Some(name) = unfilled {
            let variable = self
                .fill
                .iter()
                .find(|(_, placeholder)| placeholder == &name)
                .map_or("", |(variable, _)| variable);
            return Err(if variable.is_empty() {
                format!(
                    "{} needs {{{name}}}, which was not given at sign-in",
                    self.id
                )
            } else {
                format!(
                    "{} needs {{{name}}}: set {variable} or give it at sign-in",
                    self.id
                )
            });
        }
        fill(&self.base, &values)
    }

    /// Whether the provider has a model list.
    #[must_use]
    pub fn lists_models(&self) -> bool {
        self.quirks.models.as_deref() != Some(NO_MODELS)
    }

    /// Where the model list is: the row's own address, else `models` under `base`.
    #[must_use]
    pub fn models_url(&self, base: &str) -> String {
        match self.quirks.models.as_deref() {
            Some(url) => url.to_owned(),
            None => format!("{}/models", base.trim_end_matches('/')),
        }
    }

    /// The command a token comes from, where the row has one.
    #[must_use]
    pub fn command_argv(&self) -> Option<Vec<&str>> {
        self.how.iter().find_map(|way| match way {
            How::Command(command) => Some(command.split_whitespace().collect()),
            _ => None,
        })
    }

    /// Where a token is had for the key, where the row has that way in.
    #[must_use]
    pub fn token(&self) -> Option<&Token> {
        let token = self.quirks.token.as_ref();
        token.filter(|_| self.how.contains(&How::Exchange))
    }

    /// Whether what lets an account in may be a token that is had again (from a sign-in, a
    /// command or an exchange): a 401 is then answered with a new one, before the account sits out.
    #[must_use]
    pub fn renews(&self) -> bool {
        self.how
            .iter()
            .any(|way| matches!(way, How::Command(_) | How::Exchange) || way.flow().is_some())
    }

    /// The name models.dev files this provider's models under.
    #[must_use]
    pub fn catalogue_id(&self) -> &str {
        self.catalogue.as_deref().unwrap_or(&self.id)
    }

    /// The flow of a sign-in, where the row has one.
    #[must_use]
    pub fn flow(&self) -> Option<&str> {
        self.how.iter().find_map(How::flow)
    }

    /// The `AWS` service a signature of this row is for.
    #[must_use]
    pub fn aws_service(&self) -> &str {
        self.quirks.aws.as_deref().unwrap_or(AWS_BEDROCK)
    }

    /// What an account of this row is, and how, as a form offers it.
    #[must_use]
    pub fn describe(&self) -> (&str, &str) {
        (&self.words.0, &self.words.1)
    }

    /// The row of the file's, checked.
    fn built(wire: FileRow) -> Result<Self, String> {
        let id = wire.id.trim().to_owned();
        let good =
            |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-');
        if id.is_empty() || !id.chars().all(good) {
            return Err(format!(
                "{id}: an id is lowercase letters, digits, dots, dashes and underscores"
            ));
        }
        if wire.name.trim().is_empty() {
            return Err(format!("{id}: no name"));
        }
        if wire.base.trim().is_empty() {
            return Err(format!("{id}: no base address"));
        }
        if wire.how.is_empty() {
            return Err(format!("{id}: no way in"));
        }
        let how = wire.hows(&id)?;
        let listed = wire.rules(&id)?;
        if wire.dialect == Dialect::Listed && listed.is_empty() {
            return Err(format!("{id}: dialect `listed` with no rule"));
        }
        let token = wire.token(&id)?;
        let mut defaults = BTreeMap::new();
        defaults.extend(wire.defaults);
        let name = wire.name.trim().to_owned();
        let base = wire.base.trim().to_owned();
        let aws = how
            .contains(&How::SigV4)
            .then(|| wire.aws.map_or(AWS_BEDROCK.to_owned(), |aws| aws.service));
        let quirks = Quirks {
            key_header: wire.key_header,
            bearer_when: wire.bearer_when,
            headers: wire.headers.into_iter().collect(),
            path: wire.path,
            stream_path: wire.stream_path,
            query: wire.query,
            models: wire.models,
            offers: wire.offers,
            drop: wire.drop,
            set: wire.set.into_iter().collect(),
            limit_field: wire.limit_field,
            aws,
            claude: wire.claude,
            listed,
            token,
        };
        let words = describe(&name, &base, &how);
        let auth = schemes_of(&how, &wire.env);
        Ok(Self {
            id,
            name,
            base,
            dialect: wire.dialect,
            how,
            env: wire.env,
            fill: wire.fill.into_iter().collect(),
            defaults,
            quirks,
            catalogue: wire.catalogue,
            auth,
            words,
        })
    }
}

/// `template` with each `{name}` replaced from `values`. Where the template has its own scheme, a
/// value may carry one too, and the rest of the template's host (`DATABRICKS_HOST` is given with
/// `https://`; a person pastes the whole address of their region).
///
/// # Errors
///
/// The first placeholder with no value, by name.
pub fn fill(template: &str, values: &BTreeMap<String, String>) -> Result<String, String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{')
        && let Some((name, tail)) = after.split_once('}')
    {
        let value = values.get(name).map_or("", String::as_str).trim();
        let value = match value.split_once("://") {
            Some((_, host)) if before.ends_with("://") => {
                let host = host.trim_end_matches('/');
                let label_end = tail.split('/').next().unwrap_or_default();
                host.strip_suffix(label_end).unwrap_or(host)
            }
            _ => value.trim_end_matches('/'),
        };
        if value.is_empty() {
            return Err(name.to_owned());
        }
        out.push_str(before);
        out.push_str(value);
        rest = tail;
    }
    out.push_str(rest);
    Ok(out)
}

/// The placeholders of a template, in order.
#[must_use]
pub fn placeholders(template: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some((_, after)) = rest.split_once('{')
        && let Some((name, tail)) = after.split_once('}')
    {
        out.push(name.to_owned());
        rest = tail;
    }
    out
}

/// What a filled text holds where a template has its placeholders: `https://{resource}.x.com/v1`
/// read against `https://mine.x.com/v1` gives `resource` is `mine`.
#[must_use]
pub fn capture(template: &str, filled: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for (want, have) in template.split('/').zip(filled.split('/')) {
        let Some((prefix, rest)) = want.split_once('{') else {
            continue;
        };
        if let Some((name, suffix)) = rest.split_once('}') {
            let value = have
                .strip_prefix(prefix)
                .and_then(|have| have.strip_suffix(suffix))
                .unwrap_or("");
            values
                .entry(name.to_owned())
                .or_insert_with(|| value.to_owned());
        }
    }
    values
}

/// Whether a text is a template written out: segment for segment, a placeholder standing for any
/// text between what stands around it, and either ending first. A match on placeholders alone
/// says nothing, so it is none.
#[must_use]
pub fn matches(template: &str, text: &str) -> bool {
    let mut literal = false;
    let fits = template
        .split('/')
        .zip(text.split('/'))
        .all(|(want, have)| {
            let around = want
                .split_once('{')
                .and_then(|(start, rest)| rest.rsplit_once('}').map(|(_, end)| (start, end)));
            let Some((start, end)) = around else {
                literal |= !want.is_empty();
                return want == have;
            };
            literal |= !start.is_empty() || !end.is_empty();
            have.strip_prefix(start)
                .is_some_and(|rest| rest.len() > end.len() && rest.ends_with(end))
        });
    fits && literal
}

/// Rows by a name, a pasted key or a pasted base address, for `account add`. The text is written
/// nowhere by this: a key may be in it.
#[must_use]
pub fn search(text: &str) -> Found<'static> {
    find(rows(), text)
}

/// [`search`] over rows given.
#[must_use]
pub fn find<'a>(table: &'a [Row], text: &str) -> Found<'a> {
    let text = text.trim();
    if text.is_empty() {
        return Found {
            kind: "name",
            rows: Vec::new(),
        };
    }
    if let Some((_, given)) = text.split_once("://") {
        let mut found: Vec<&Row> = Vec::new();
        for row in table {
            let bases = std::iter::once(row.base.as_str()).chain(
                row.quirks
                    .listed
                    .iter()
                    .filter_map(|rule| rule.base.as_deref()),
            );
            let hit = bases
                .map(|base| base.split_once("://").map_or(base, |(_, rest)| rest))
                .any(|base| matches(base, given.trim_start_matches('/')));
            if hit && !found.iter().any(|f| f.id == row.id) {
                found.push(row);
            }
        }
        found.sort_by_key(|row| row.base.len());
        // A row whose whole host is the person's own fits every address, so one that is named
        // by its host goes before it.
        let is_named = |row: &&Row| !row.base.starts_with('{');
        if found.iter().any(is_named) {
            found.retain(is_named);
        }
        return Found {
            kind: "url",
            rows: found,
        };
    }
    if let Some((_, id)) = KEY_PREFIXES
        .iter()
        .copied()
        .find(|(prefix, _)| text.starts_with(prefix))
    {
        return Found {
            kind: "key",
            rows: table.iter().filter(|row| row.id == id).collect(),
        };
    }
    let lower = text.to_lowercase();
    let name_has = |row: &Row, from_start: bool| {
        let name = row.name.to_lowercase();
        let starts = row.id.starts_with(&lower) || name.split(' ').any(|w| w.starts_with(&lower));
        let inside = row.id.contains(&lower) || name.contains(&lower);
        if from_start { starts } else { inside }
    };
    let mut found: Vec<&Row> = table.iter().filter(|row| name_has(row, true)).collect();
    if lower.chars().count() > 2 {
        found.extend(
            table
                .iter()
                .filter(|row| name_has(row, false) && !name_has(row, true)),
        );
    }
    // Nobody's name is that long in one piece: a key whose start no row is known by.
    let is_key = found.is_empty() && text.len() >= 16 && !text.contains(char::is_whitespace);
    Found {
        kind: if is_key { "key" } else { "name" },
        rows: found,
    }
}

/// The ways an account of a row is signed in, one scheme each, in the order the row gives them:
/// a key (pasted, or from the environment), a sign-in, the vendor's own program.
fn schemes_of(how: &[How], env: &[String]) -> Vec<AuthScheme> {
    let scheme = |kind: AuthKind, sign_in: Vec<SignIn>, refresher: Refresher| AuthScheme {
        kind,
        sign_in: Box::leak(sign_in.into_boxed_slice()),
        isolation: Isolation::PerProcessEnv,
        refresher,
        syncs: kind == AuthKind::ApiKey,
        enabled: true,
    };
    let mut schemes: Vec<AuthScheme> = Vec::new();
    for way in how {
        let (kind, sign_in, refresher) = match way {
            How::Key | How::Env => {
                let from = env.first().filter(|_| how.contains(&How::Env));
                let from =
                    from.map(|name| SignIn::EnvKey(Box::leak(name.clone().into_boxed_str())));
                let ways = std::iter::once(SignIn::PasteKey).chain(from).collect();
                (AuthKind::ApiKey, ways, Refresher::Nobody)
            }
            How::Device(_) | How::Browser(_) => (
                AuthKind::SubscriptionOAuth,
                vec![SignIn::BrowserPkce],
                Refresher::Cdeck,
            ),
            How::Command(command) => (
                AuthKind::VendorProgram,
                vec![SignIn::Program(Box::leak(command.clone().into_boxed_str()))],
                Refresher::Client,
            ),
            // How a key is used, and no way in of its own.
            How::Exchange | How::SigV4 => continue,
        };
        if !schemes.iter().any(|known| known.kind == kind) {
            schemes.push(scheme(kind, sign_in, refresher));
        }
    }
    schemes
}

/// What an account is, and how, in a sentence each.
fn describe(name: &str, base: &str, how: &[How]) -> (String, String) {
    // The subscription is known by its own name (ChatGPT, SuperGrok).
    let subscription = how
        .iter()
        .find_map(How::flow)
        .and_then(crate::accounts::oauth::row)
        .map(|row| row.label);
    let by_key = how.iter().any(|way| matches!(way, How::Key | How::Env));
    let what = match subscription {
        Some(_) if !by_key => format!("{name}, by its subscription"),
        Some(plan) if name.contains(plan) => format!("{name}, by its subscription or an API key"),
        Some(plan) => format!("{plan}, or {name} by an API key"),
        None => format!("{name}, by an API key"),
    };
    let host = base.split_once("://").map_or(base, |(_, rest)| rest);
    let host = host.split('/').next().unwrap_or(host);
    let host = host.rsplit('}').next().unwrap_or(host);
    let host = host.trim_start_matches(['-', '.']);
    let mut how_text = if host.is_empty() {
        "models at the address you give".to_owned()
    } else {
        format!("models through {host}")
    };
    if by_key {
        how_text.push_str("; a key says how it is paid for");
    }
    if let Some(command) = how.iter().find_map(|way| {
        let words = way.argv();
        (words.len() > 1).then(|| words.into_iter().take(2).collect::<Vec<_>>().join(" "))
    }) {
        let _ = write!(
            how_text,
            "; or a short-lived token from `{command}`, which this machine must be signed into"
        );
    }
    if let Some(plan) = subscription {
        let _ = write!(how_text, "; {plan} is signed in to in your browser");
    }
    (what, how_text)
}

// ---------------------------------------------------------------------------------------
// The file's shapes. A field the file has and these do not keeps the whole table out.

#[derive(Deserialize)]
struct File {
    version: u32,
    rows: Vec<FileRow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRow {
    id: String,
    name: String,
    base: String,
    dialect: Dialect,
    how: Vec<HowWord>,
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    token: Option<FileToken>,
    #[serde(default)]
    device: Option<String>,
    #[serde(default)]
    browser: Option<String>,
    #[serde(default)]
    key_header: Option<String>,
    #[serde(default)]
    bearer_when: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    stream_path: Option<String>,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    models: Option<String>,
    #[serde(default)]
    offers: Vec<String>,
    #[serde(default)]
    drop: Vec<String>,
    #[serde(default)]
    set: BTreeMap<String, String>,
    #[serde(default)]
    limit_field: Option<String>,
    #[serde(default)]
    fill: BTreeMap<String, String>,
    #[serde(default)]
    defaults: BTreeMap<String, String>,
    #[serde(default)]
    aws: Option<FileAws>,
    #[serde(default)]
    claude: bool,
    #[serde(default)]
    catalogue: Option<String>,
    #[serde(default)]
    listed: Vec<FileRule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileToken {
    url: String,
    style: Style,
    #[serde(default)]
    method: Option<Method>,
    #[serde(default)]
    grant: Option<String>,
    #[serde(default)]
    param: Option<String>,
    field: String,
    #[serde(default)]
    expires: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileAws {
    service: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileRule {
    api: Dialect,
    models: Vec<String>,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    model: Option<ModelId>,
    #[serde(default)]
    key_header: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HowWord {
    Key,
    Env,
    Command,
    Exchange,
    #[serde(rename = "sigv4")]
    SigV4,
    Device,
    Browser,
}

impl FileRow {
    /// The ways in, each with what it needs.
    fn hows(&self, id: &str) -> Result<Vec<How>, String> {
        if self.how.is_empty() {
            return Err(format!("{id}: no way in"));
        }
        self.how
            .iter()
            .map(|way| {
                let needs = |field: &str, given: Option<String>| {
                    given
                        .filter(|given| !given.trim().is_empty())
                        .ok_or_else(|| format!("{id}: way in `{}` needs `{field}`", way.word()))
                };
                Ok(match way {
                    HowWord::Key => How::Key,
                    HowWord::Env => {
                        if self.env.is_empty() {
                            return Err(format!("{id}: way in `env` names no variable"));
                        }
                        How::Env
                    }
                    HowWord::Command => How::Command(needs("command", self.command.clone())?),
                    HowWord::Exchange => How::Exchange,
                    HowWord::SigV4 => How::SigV4,
                    HowWord::Device => How::Device(needs("device", self.device.clone())?),
                    HowWord::Browser => How::Browser(needs("browser", self.browser.clone())?),
                })
            })
            .collect()
    }

    /// The rules of a listed row.
    fn rules(&self, id: &str) -> Result<Vec<Rule>, String> {
        self.listed
            .iter()
            .map(|rule| {
                if rule.models.is_empty() {
                    return Err(format!("{id}: a listed rule names no model prefix"));
                }
                if matches!(rule.api, Dialect::Listed | Dialect::Interactions) {
                    let word = rule.api.word();
                    return Err(format!("{id}: a listed rule cannot be `{word}`"));
                }
                Ok(Rule {
                    api: rule.api,
                    models: rule.models.clone(),
                    base: rule.base.clone(),
                    path: rule.path.clone(),
                    model: rule.model.unwrap_or(ModelId::Keep),
                    key_header: rule.key_header.clone(),
                })
            })
            .collect()
    }

    /// Where a token is had, where the row has that way in.
    fn token(&self, id: &str) -> Result<Option<Token>, String> {
        let Some(token) = &self.token else {
            return if self.how.contains(&HowWord::Exchange) {
                Err(format!("{id}: way in `exchange` needs `token`"))
            } else {
                Ok(None)
            };
        };
        for (field, value) in [("url", &token.url), ("field", &token.field)] {
            if value.trim().is_empty() {
                return Err(format!("{id}: `token` needs `{field}`"));
            }
        }
        let param = token.param.clone().filter(|param| !param.trim().is_empty());
        if token.style == Style::Body && param.is_none() {
            return Err(format!(
                "{id}: `token` of style `body` needs `param`, the field its key goes in"
            ));
        }
        Ok(Some(Token {
            url: token.url.trim().to_owned(),
            style: token.style,
            method: token.method.unwrap_or(Method::Get),
            grant: token.grant.clone(),
            param,
            field: token.field.trim().to_owned(),
            expires: token.expires.clone(),
        }))
    }
}

impl HowWord {
    const fn word(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Env => "env",
            Self::Command => "command",
            Self::Exchange => "exchange",
            Self::SigV4 => "sigv4",
            Self::Device => "device",
            Self::Browser => "browser",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small table by hand, for the shapes the generated one does not have all of.
    const MINI: &str = r#"{"version":1,"rows":[
        {"id":"cloudy","name":"Cloudy","base":"https://{region}.cloudy.test/v1","dialect":"chat","how":["key","env","command"],"env":["CLOUDY_KEY"],"command":"cloudy token get","fill":{"CLOUDY_REGION":"region"},"defaults":{"region":"eu"}},
        {"id":"mine","name":"Mine Gateway","base":"https://{account}.mine.test","dialect":"listed","how":["key"],"listed":[{"api":"messages","models":["anthropic/"],"base":"https://gw.mine.test/{account}/anthropic","path":"/v1/messages","model":"dash"},{"api":"responses","models":["openai/"]}]}
    ]}"#;

    fn mini() -> Vec<Row> {
        build(MINI).expect("the small table is well formed")
    }

    fn planted(from: &str, old: &str, new: &str) -> String {
        let text = from.replace(old, new);
        assert_ne!(text, from, "the planted change must land");
        text
    }

    #[test]
    fn a_row_with_a_sign_in_and_no_key_never_speaks_of_one() {
        let (what, how) = row("google-ai-plan").unwrap().describe();
        assert_eq!(what, "Google AI Ultra, by its subscription");
        assert!(
            how.contains("signed in to in your browser") && !how.contains("key"),
            "{how}"
        );
        assert_eq!(row("google-ai-plan").unwrap().auth.len(), 1);
    }

    #[test]
    fn every_row_parses_and_has_a_dialect_and_a_way_in() {
        assert_eq!(error(), None, "the generated table reads");
        let table = rows();
        assert!(table.len() > 1);
        for row in table {
            assert!(!row.how.is_empty(), "{}: no way in", row.id);
            assert!(!row.base.is_empty(), "{}: no base", row.id);
            assert_eq!(
                super::row(&row.id).map(|r| r.id.as_str()),
                Some(row.id.as_str())
            );
            if row.dialect == Dialect::Listed {
                assert!(!row.quirks.listed.is_empty(), "{}", row.id);
            }
            let scheme = row.auth.first().expect("one scheme");
            assert!(scheme.enabled, "{}: `account add` takes it", row.id);
            let (what, how_text) = row.describe();
            assert!(
                what.contains(&row.name) && !how_text.contains(['{', '}']),
                "{what} | {how_text}"
            );
        }
        for id in [
            "amazon-bedrock",
            "google-vertex",
            "azure",
            "sap-ai-core",
            "cloudflare-workers-ai",
            "cloudflare-ai-gateway",
            "databricks",
            "snowflake-cortex",
            "cohere",
            "gitlab",
            "github-copilot",
        ] {
            assert!(row(id).is_some(), "{id}: a row checked by hand is missing");
        }
    }

    #[test]
    fn a_planted_bad_row_is_refused() {
        let how_gone = planted(MINI, r#""how":["key","env","command"]"#, r#""how":[]"#);
        assert!(build(&how_gone).unwrap_err().contains("cloudy: no way in"));
        let env_gone = planted(MINI, r#""how":["key"]"#, r#""how":["env"]"#);
        assert!(build(&env_gone).unwrap_err().contains("names no variable"));
        let rule_gone = planted(
            MINI,
            r#","listed":[{"api":"messages""#,
            r#","listed":[{"api":"banana""#,
        );
        assert!(
            build(&rule_gone).is_err(),
            "a rule's api is one of the dialects"
        );
        let no_rules = r#"{"version":1,"rows":[{"id":"l","name":"L","base":"https://l.test","dialect":"listed","how":["key"]}]}"#;
        assert!(build(no_rules).unwrap_err().contains("with no rule"));
        let no_command = planted(MINI, r#""command":"cloudy token get","#, "");
        assert!(build(&no_command).unwrap_err().contains("needs `command`"));
        let unknown = planted(
            MINI,
            r#""dialect":"chat","#,
            r#""dialect":"chat","bogus":1,"#,
        );
        assert!(build(&unknown).unwrap_err().contains("bogus"));
        let twice = planted(MINI, r#"{"id":"mine""#, r#"{"id":"cloudy""#);
        assert!(build(&twice).unwrap_err().contains("two rows"));
        assert!(
            build(r#"{"version":2,"rows":[]}"#)
                .unwrap_err()
                .contains("version 2")
        );
        assert!(build("{").unwrap_err().contains("not read"));
        let of_the_asset = planted(
            &ASSET.text(),
            r#""how":["key","env","command","sigv4"]"#,
            r#""how":["command"]"#,
        );
        assert!(build(&of_the_asset).is_ok(), "a command alone is a way in");
    }

    #[test]
    fn a_placeholder_is_asked_for_and_filled_from_the_environment_or_a_default() {
        let table = mini();
        let cloudy = &table[0];
        let none = |_: &str| None::<String>;
        let given = BTreeMap::from([("region".to_owned(), "us".to_owned())]);
        assert_eq!(
            cloudy.endpoint(none, &given).unwrap(),
            "https://us.cloudy.test/v1"
        );
        assert_eq!(
            cloudy
                .endpoint(|_| Some(" fr ".to_owned()), &BTreeMap::new())
                .unwrap(),
            "https://fr.cloudy.test/v1",
            "the environment fills it"
        );
        assert_eq!(
            cloudy.endpoint(none, &BTreeMap::new()).unwrap(),
            "https://eu.cloudy.test/v1",
            "else the default"
        );
        let asked = BTreeMap::from([("region".to_owned(), "https://de.cloudy.test/".to_owned())]);
        assert_eq!(
            cloudy.endpoint(none, &asked).unwrap(),
            "https://de.cloudy.test/v1",
            "a value with its own scheme stands for both"
        );
        let bare = planted(MINI, r#","defaults":{"region":"eu"}"#, "");
        let no_default = build(&bare).unwrap().remove(0);
        let missing = no_default.endpoint(none, &BTreeMap::new()).unwrap_err();
        assert!(
            missing.contains("{region}") && missing.contains("CLOUDY_REGION"),
            "{missing}"
        );
        let unset = planted(
            &bare,
            r#""fill":{"CLOUDY_REGION":"region"}"#,
            r#""fill":{}"#,
        );
        let no_fill = build(&unset).unwrap().remove(0);
        let asked_only = no_fill.endpoint(none, &BTreeMap::new()).unwrap_err();
        assert!(asked_only.contains("not given at sign-in"), "{asked_only}");
        assert_eq!(cloudy.placeholders(), ["region"]);
        assert_eq!(
            cloudy.values_in("https://us.cloudy.test/v1").get("region"),
            Some(&"us".to_owned()),
            "the endpoint gives the values back for a rule of another base"
        );
        assert_eq!(
            fill(
                "/{model}/x",
                &BTreeMap::from([("model".to_owned(), "m/1".to_owned())])
            )
            .unwrap(),
            "/m/1/x"
        );
        assert_eq!(
            placeholders("https://{a}.x/{b}/{model}"),
            ["a", "b", "model"]
        );
    }

    #[test]
    fn a_listed_row_names_each_of_its_models_dialect() {
        let table = mini();
        let (dialect, rule) = table[1].dialect_for("anthropic/claude-sonnet-4.5");
        assert_eq!(dialect, Dialect::Messages);
        let rule = rule.expect("the rule that chose it");
        assert_eq!(
            rule.model_id("anthropic/claude-sonnet-4.5"),
            "claude-sonnet-4-5"
        );
        assert_eq!(table[1].dialect_for("openai/gpt-x").0, Dialect::Responses);
        assert_eq!(
            table[1]
                .dialect_for("openai/gpt-x")
                .1
                .unwrap()
                .model_id("openai/gpt-x"),
            "openai/gpt-x"
        );
        assert_eq!(
            table[1].dialect_for("llama"),
            (Dialect::Chat, None),
            "the rest is chat"
        );
        let copilot = row("github-copilot").expect("in the table");
        assert_eq!(
            copilot.dialect_for("claude-sonnet-4.5").0,
            Dialect::Messages
        );
        assert_eq!(copilot.dialect_for("gpt-5-codex").0, Dialect::Responses);
        assert_eq!(copilot.dialect_for("gpt-4o").0, Dialect::Chat);
        let gateway = row("cloudflare-ai-gateway").expect("in the table");
        let (dialect, rule) = gateway.dialect_for("anthropic/claude-sonnet-4.5");
        assert_eq!(dialect, Dialect::Messages);
        assert_eq!(
            rule.unwrap().key_header.as_deref(),
            Some("cf-aig-authorization"),
            "the native endpoints take the key in their own header"
        );
        assert_eq!(
            gateway
                .dialect_for("workers-ai/@cf/llama")
                .1
                .unwrap()
                .model_id("workers-ai/@cf/llama"),
            "@cf/llama"
        );
        let chat = row("azure").expect("in the table");
        assert_eq!(chat.dialect_for("gpt-4o"), (Dialect::Chat, None));
        // The longest start decides, whichever rule stands first.
        let rule = |api, start: &str| Rule {
            api,
            models: vec![start.to_owned()],
            base: None,
            path: None,
            model: ModelId::Keep,
            key_header: None,
        };
        let mut mixed = copilot.clone();
        mixed.quirks.listed = vec![
            rule(Dialect::Responses, ""),
            rule(Dialect::Messages, "m-2"),
            rule(Dialect::Chat, "m-2.1"),
        ];
        let speaks = |model| mixed.dialect_for(model).0;
        assert_eq!(speaks("m-2.1-free"), Dialect::Chat);
        assert_eq!(speaks("m-2"), Dialect::Messages);
        assert_eq!(speaks("other"), Dialect::Responses);
    }

    #[test]
    fn a_search_finds_a_row_by_name_by_key_and_by_base_address() {
        let table = mini();
        let found = find(&table, "mine");
        assert_eq!((found.kind, found.rows.len()), ("name", 1));
        assert_eq!(found.rows[0].id, "mine");
        assert_eq!(
            find(&table, "gateway").rows[0].id,
            "mine",
            "a word of the name"
        );
        assert!(
            find(&table, "in").rows.is_empty(),
            "too short to look inside names"
        );
        let found = find(&table, "https://eu.cloudy.test/v1/chat/completions");
        assert_eq!((found.kind, found.rows[0].id.as_str()), ("url", "cloudy"));
        let found = find(&table, "https://acme.mine.test");
        assert_eq!(
            found.rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["mine"]
        );
        assert_eq!(find(&table, "https://nowhere.test/v1").rows.len(), 0);
        let keyed = find(&table, "gsk_abcdefghijklmnopqrstuvwxyz");
        assert_eq!(
            (keyed.kind, keyed.rows.len()),
            ("key", 0),
            "no groq in the small table"
        );
        assert_eq!(search("xai-abcdefghijklmnopqrstuvwxyz").kind, "key");
        assert_eq!(
            search(" bedrock ").rows[0].id,
            "amazon-bedrock",
            "trimmed, inside a name"
        );
        assert_eq!(search("Amazon Bedrock").kind, "name");
        let azure = search("https://my-res.openai.azure.com/openai/v1/responses");
        assert_eq!((azure.kind, azure.rows[0].id.as_str()), ("url", "azure"));
        let gateway = search("https://gateway.ai.cloudflare.com/v1/acc/gw/anthropic/v1/messages");
        assert_eq!(
            gateway.rows[0].id, "cloudflare-ai-gateway",
            "a rule's base is searched too"
        );
        assert_eq!(
            search("https://api.githubcopilot.com").rows[0].id,
            "github-copilot"
        );
        assert_eq!(search("").rows.len(), 0);
    }

    #[test]
    fn a_row_says_how_it_is_signed_in_and_what_its_token_costs() {
        let bedrock = row("amazon-bedrock").expect("in the table");
        assert!(bedrock.renews());
        assert_eq!(
            bedrock.command_argv(),
            Some(vec!["aws", "configure", "export-credentials"])
        );
        assert_eq!(bedrock.token(), None, "no exchange, no token address");
        assert_eq!(bedrock.aws_service(), "bedrock-mantle");
        assert!(!bedrock.lists_models());
        let copilot = row("github-copilot").expect("in the table");
        let ways = |scheme: &AuthScheme| -> Vec<&str> {
            scheme.sign_in.iter().map(|way| way.kind()).collect()
        };
        assert_eq!(
            copilot.auth.iter().map(ways).collect::<Vec<_>>(),
            [vec!["pasteKey", "envKey"], vec!["browserPkce"]],
            "a token given or from the environment, or a device sign-in"
        );
        assert!(!copilot.auth[1].syncs, "a sign-in never syncs");
        assert_eq!(
            copilot.token(),
            None,
            "GitHub's own token is the bearer on Copilot: no exchange"
        );
        assert!(copilot.renews(), "a sign-in is refreshed");
        let gitlab = row("gitlab").expect("in the table");
        assert!(
            gitlab.renews(),
            "GitLab's direct-access token is had for the sign-in"
        );
        assert_eq!(
            gitlab.token().map(|t| (t.method, t.url.as_str())),
            Some((
                Method::Post,
                "{instance}/api/v4/ai/third_party_agents/direct_access"
            ))
        );
        let groq_like = mini().remove(0);
        let kinds: Vec<&str> = groq_like.auth[0]
            .sign_in
            .iter()
            .map(|way| way.kind())
            .collect();
        assert_eq!(
            kinds,
            ["pasteKey", "envKey"],
            "a command is no sign-in of its own"
        );
        assert!(groq_like.auth[0].syncs);
        assert_eq!(
            groq_like.models_url("https://eu.cloudy.test/v1/"),
            "https://eu.cloudy.test/v1/models"
        );
        assert!(groq_like.renews(), "a command's token is short-lived");
        let (what, how_text) = copilot.describe();
        assert_eq!(what, "GitHub Copilot, by its subscription or an API key");
        assert!(
            how_text.contains("GitHub Copilot is signed in to in your browser"),
            "{how_text}"
        );
        let (_, how_text) = bedrock.describe();
        assert!(how_text.contains("`aws configure`"), "{how_text}");
    }

    #[test]
    fn quirks_shape_a_body_and_name_their_headers() {
        let vertex = row("google-vertex").expect("in the table");
        let mut body =
            serde_json::from_str::<Value>(r#"{"model":"claude-x","messages":[],"stream":true}"#)
                .unwrap()
                .as_object()
                .unwrap()
                .clone();
        let none = BTreeMap::new();
        vertex.quirks.shape(&mut body, &none);
        assert!(
            body.get("model").is_none(),
            "the model is in the path on Vertex"
        );
        assert_eq!(
            body.get("anthropic_version").and_then(Value::as_str),
            Some("2023-06-01")
        );
        assert!(
            vertex
                .quirks
                .path
                .as_deref()
                .unwrap()
                .contains("{model}:rawPredict")
        );
        assert!(
            vertex
                .quirks
                .stream_path
                .as_deref()
                .unwrap()
                .ends_with(":streamRawPredict")
        );
        let watsonx = row("watsonx-ai")
            .or_else(|| row("watsonx"))
            .expect("in the table");
        let mut body = serde_json::from_str::<Value>(r#"{"model":"granite","messages":[]}"#)
            .unwrap()
            .as_object()
            .unwrap()
            .clone();
        let values = BTreeMap::from([("project".to_owned(), "mine".to_owned())]);
        watsonx.quirks.shape(&mut body, &values);
        assert_eq!(
            body.get("project_id").and_then(Value::as_str),
            Some("mine"),
            "a field the row sets takes its value from sign-in"
        );
        let mut body = serde_json::from_str::<Value>(r#"{"model":"granite","messages":[]}"#)
            .unwrap()
            .as_object()
            .unwrap()
            .clone();
        watsonx.quirks.shape(&mut body, &none);
        assert!(
            body.get("project_id").is_none(),
            "a field nothing fills is left out"
        );
        assert!(watsonx.placeholders().contains(&"project".to_owned()));
        let sap = row("sap-ai-core").expect("in the table");
        let headers = sap.quirks.headers_for(&none);
        assert!(headers.is_empty(), "nothing fills it: {headers:?}");
        let given = BTreeMap::from([("resource_group".to_owned(), "team".to_owned())]);
        assert_eq!(
            sap.quirks.headers_for(&given),
            [("AI-Resource-Group", "team".to_owned())]
        );
        let copilot = row("github-copilot").expect("in the table");
        let headers = copilot.quirks.headers_for(&none);
        assert!(
            headers.contains(&("X-GitHub-Api-Version", "2026-08-01".to_owned())),
            "{headers:?}"
        );
        assert!(matches(
            "v1/{account}/anthropic",
            "v1/acme/anthropic/v1/messages"
        ));
        assert!(!matches("v1/{account}/anthropic", "v1/acme/openai"));
    }
}
