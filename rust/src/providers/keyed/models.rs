//! The models.dev file: what a provider's own model list leaves out (context window, output
//! limit, price, tool use, images) for every provider of the table. It is read when a table
//! account exists and then once a day, reduced to those facts, and kept as one small file in the
//! cdeck home's cache folder, written whole or not at all. Offline the last file serves.
//!
//! The raw file is many megabytes of `JSON` and is never held whole: it is read as it comes in, one
//! model at a time, and what is written is a fraction of it.
//! A request for it carries a generic agent and nothing else of this machine.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use serde::de::{DeserializeSeed, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::model::js;
use crate::model::paths::Home;
use crate::model::store;
use crate::model::web;
use crate::providers::ModelEntry;

/// Where the file comes from.
pub const SOURCE: &str = "https://models.dev/api.json";

/// The agent every request of this file carries.
pub const AGENT: &str = "cdeck";

/// How long a file serves before it is read again.
pub const DAY_MS: f64 = 86_400_000.0;

const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
/// Of the facts that are kept: a file of another one is read again.
const VERSION: u32 = 2;

/// What models.dev knows of one model. A field it does not know stays empty: unknown is never zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Facts {
    pub window: Option<u64>,
    pub output: Option<u64>,
    /// Dollars per million tokens: in, in from the cache, in and kept there, and out.
    pub input_usd: Option<f64>,
    pub cached_usd: Option<f64>,
    pub written_usd: Option<f64>,
    pub output_usd: Option<f64>,
    pub tools: Option<bool>,
    pub images: Option<bool>,
    /// What it takes in besides words.
    pub takes: Option<Vec<Medium>>,
}

/// What a model may take in besides words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Medium {
    Image,
    Pdf,
    Audio,
    Video,
}

/// Tokens by what each costs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Used {
    pub input: u64,
    pub cached: u64,
    /// Kept in the cache for five minutes, or for an hour.
    pub written: u64,
    pub written_for_an_hour: u64,
    pub output: u64,
}

impl Used {
    /// As a provider says it in the `usage` of a reply.
    #[must_use]
    pub fn said(usage: &Value) -> Self {
        let names = [
            "/input_tokens",
            "/cache_read_input_tokens",
            "/cache_creation_input_tokens",
            "/cache_creation/ephemeral_1h_input_tokens",
            "/output_tokens",
        ];
        Self::under(usage, names)
    }

    /// The counts in `usage`, each under the pointer given for it: what was read anew and from the
    /// cache, what was written to it at all and for an hour, and what was answered.
    #[must_use]
    pub fn under(usage: &Value, names: [&str; 5]) -> Self {
        let count = |at: &str| usage.pointer(at).and_then(Value::as_u64);
        let [input, cached, written, for_an_hour, output] =
            names.map(|at| count(at).unwrap_or_default());
        Self {
            input,
            cached,
            written: written.saturating_sub(for_an_hour),
            written_for_an_hour: for_an_hour,
            output,
        }
    }

    /// All that was read, from wherever.
    #[must_use]
    pub const fn asked(&self) -> u64 {
        self.input + self.cached + self.written + self.written_for_an_hour
    }

    /// What was read and what was written.
    #[must_use]
    pub const fn sum(&self) -> u64 {
        self.asked() + self.output
    }

    /// With a later count of the same reply, which is of all of it and not of what is new.
    #[must_use]
    pub fn then(self, later: Self) -> Self {
        let asked = if later.asked() >= self.asked() {
            later
        } else {
            self
        };
        Self {
            output: self.output.max(later.output),
            ..asked
        }
    }
}

impl std::ops::AddAssign for Used {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.cached += other.cached;
        self.written += other.written;
        self.written_for_an_hour += other.written_for_an_hour;
        self.output += other.output;
    }
}

/// What a token that is kept for an hour costs, against one that is not kept.
const HOUR: f64 = 2.0;

impl Facts {
    /// What these tokens cost in dollars; `None` without a price. What of the cache has none costs
    /// what any other token does.
    #[must_use]
    #[allow(clippy::cast_precision_loss)] // token counts are far below 2^53
    pub fn cost(&self, used: &Used) -> Option<f64> {
        let (input, output) = (self.input_usd?, self.output_usd?);
        let parts = [
            (used.input, input),
            (used.cached, self.cached_usd.unwrap_or(input)),
            (used.written, self.written_usd.unwrap_or(input)),
            (used.written_for_an_hour, input * HOUR),
            (used.output, output),
        ];
        let costs = parts.iter().map(|(tokens, usd)| *tokens as f64 * usd);
        Some(costs.sum::<f64>() / 1_000_000.0)
    }
}

/// The file as it is kept.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct File {
    pub version: u32,
    pub source: String,
    pub fetched_at: f64,
    #[serde(default)]
    pub providers: BTreeMap<String, BTreeMap<String, Facts>>,
}

/// Where the file is kept under a cdeck home.
#[must_use]
pub fn path(home: &Home) -> PathBuf {
    under(home.root())
}

/// [`path`] of a home's root.
#[must_use]
pub fn under(root: &Path) -> PathBuf {
    root.join("cache").join("models.dev.json")
}

/// Whether the file is missing, a day old, or has not all that is known of a model now.
#[must_use]
pub fn due(home: &Home, now_ms: f64) -> bool {
    match read(&path(home)) {
        None => true,
        Some(file) => file.version != VERSION || now_ms - file.fetched_at >= DAY_MS,
    }
}

/// Reads models.dev, keeps only the facts and writes them over the last ones.
///
/// # Errors
///
/// The file could not be read, was cut short, or held no model: the last file is kept, and the
/// message says which.
pub fn refresh(home: &Home, url: &str, now_ms: f64) -> Result<usize, String> {
    let (providers, models) = compile(BufReader::new(download(url)?))?;
    let file = File {
        version: VERSION,
        source: url.to_owned(),
        fetched_at: now_ms,
        providers,
    };
    let json = serde_json::to_string(&file).map_err(|error| error.to_string())?;
    store::write_text_atomic(&path(home), &json, 0o600).map_err(|error| {
        format!("the models file was not written ({error}); the last one serves")
    })?;
    held()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&path(home));
    Ok(models)
}

/// Every provider's models by id, with their facts.
pub type Providers = BTreeMap<String, BTreeMap<String, Facts>>;

/// The models.dev file reduced to its facts: (every provider's models, how many models).
///
/// # Errors
///
/// The file did not come whole, is not `JSON`, or holds no model.
pub fn compile(from: impl Read) -> Result<(Providers, usize), String> {
    let mut reader = serde_json::Deserializer::from_reader(from);
    let reading = reader
        .deserialize_map(Reading::default())
        .map_err(|error| format!("the models.dev file is cut short or not JSON ({error})"))?;
    reader
        .end()
        .map_err(|error| format!("the models.dev file ends early ({error})"))?;
    if reading.models == 0 {
        return Err("the models.dev file holds no model".to_owned());
    }
    Ok((reading.providers, reading.models))
}

/// What models.dev says of one model; what it does not know stays empty.
#[must_use]
pub fn facts(home: &Home, provider: &str, model: &str) -> Facts {
    facts_in(&path(home), provider, model)
}

/// [`facts`] of a file given.
#[must_use]
pub fn facts_in(at: &Path, provider: &str, model: &str) -> Facts {
    read(at)
        .and_then(|file| {
            file.providers
                .get(provider)
                .and_then(|models| models.get(model))
                .cloned()
        })
        .unwrap_or_default()
}

/// What a call costs by this price, in dollars. A cached token whose price nobody states costs
/// what any other does.
#[allow(clippy::cast_precision_loss)] // token counts are far below 2^53
fn cost(price: (f64, f64, f64), input: u64, cached: u64, output: u64) -> f64 {
    (input as f64 * price.0 + cached as f64 * price.1 + output as f64 * price.2) / 1_000_000.0
}

/// The price of a provider nobody has priced, dearer than its models are likely to be: an unknown
/// spend is overstated and so ends early, and is never hidden.
const UNPRICED: (f64, f64, f64) = (10.0, 1.0, 50.0);

/// What one call of a model cost, in US dollars, by the prices in the file. A model it does not
/// price costs what the provider's dearest one does.
#[must_use]
pub fn cost_usd(home: &Home, provider: &str, model: &str, tokens: (u64, u64, u64)) -> f64 {
    let priced = |facts: &Facts| {
        let (input, output) = (facts.input_usd?, facts.output_usd?);
        Some((input, facts.cached_usd.unwrap_or(input), output))
    };
    let file = read(&path(home));
    let of = file.as_ref().and_then(|file| file.providers.get(provider));
    let price = of
        .and_then(|models| models.get(model).and_then(priced))
        .or_else(|| {
            let all = of?.values().filter_map(priced);
            all.max_by(|a, b| a.2.total_cmp(&b.2))
        })
        .unwrap_or(UNPRICED);
    cost(price, tokens.0, tokens.1, tokens.2)
}

/// Every model the file has of a provider that lists none itself.
#[must_use]
pub fn listing(home: &Home, provider: &str) -> Vec<ModelEntry> {
    let file = read(&path(home));
    let models = file.as_ref().and_then(|file| file.providers.get(provider));
    models
        .into_iter()
        .flatten()
        .map(|(id, facts)| ModelEntry {
            context_window: facts.window,
            max_output: facts.output,
            ..crate::providers::catalog::entry(id, None)
        })
        .collect()
}

/// The models of a row that lists none itself: the file's, of which a row can offer some. Those are
/// known by name before the file has come.
#[must_use]
pub fn offered(home: &Home, row: &super::Row) -> Vec<ModelEntry> {
    let offers = &row.quirks.offers;
    let mut models = listing(home, row.catalogue_id());
    if !offers.is_empty() {
        models.retain(|model| offers.contains(&model.id));
        for id in offers {
            if !models.iter().any(|model| model.id == *id) {
                models.push(crate::providers::catalog::entry(id, None));
            }
        }
    }
    models
}

/// The provider's own list first: each model's window and output limit come from the file only
/// where the list has none.
pub fn fill_in(home: &Home, provider: &str, models: &mut [ModelEntry]) {
    fill_in_from(&path(home), provider, models);
}

/// [`fill_in`] of a file given.
pub fn fill_in_from(at: &Path, provider: &str, models: &mut [ModelEntry]) {
    for model in models {
        let facts = facts_in(at, provider, &model.id);
        model.context_window = model.context_window.or(facts.window);
        model.max_output = model.max_output.or(facts.output);
    }
}

/// The file at `path`, read once per version of it (the clock of its last write).
fn read(path: &Path) -> Option<Arc<File>> {
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()?;
    {
        let cache = held()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, file)) = cache.get(path)
            && *at == modified
        {
            return Some(Arc::clone(file));
        }
    }
    let text = std::fs::read_to_string(path).ok()?;
    let file = Arc::new(serde_json::from_str::<File>(&text).ok()?);
    held()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(path.to_owned(), (modified, Arc::clone(&file)));
    Some(file)
}

/// The files read, each with the time it was written then.
type Held = Mutex<HashMap<PathBuf, (SystemTime, Arc<File>)>>;

fn held() -> &'static Held {
    static HELD: OnceLock<Held> = OnceLock::new();
    HELD.get_or_init(Held::default)
}

/// The source as it comes in, so that nobody has to hold all of it.
fn download(url: &str) -> Result<reqwest::blocking::Response, String> {
    let client = web::waiting()
        .timeout(FETCH_TIMEOUT)
        .user_agent(AGENT)
        .build();
    let asked = client
        .and_then(|client| client.get(url).send())
        .and_then(reqwest::blocking::Response::error_for_status);
    asked.map_err(|error| {
        format!(
            "models.dev could not be read ({}); the last file serves",
            error.without_url()
        )
    })
}

// ---------------------------------------------------------------------------------------
// Reading the source provider by provider.

#[derive(Deserialize)]
struct SourceProvider {
    models: Option<BTreeMap<String, Known>>,
}

/// A model of the source, reduced to its facts as soon as it is read.
#[derive(Deserialize)]
#[serde(from = "SourceModel")]
struct Known(Facts);

impl From<SourceModel> for Known {
    fn from(model: SourceModel) -> Self {
        Self(model.facts())
    }
}

#[derive(Deserialize)]
struct SourceModel {
    limit: Option<Value>,
    cost: Option<Value>,
    tool_call: Option<Value>,
    attachment: Option<Value>,
    modalities: Option<Value>,
}

impl SourceModel {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // positive token counts
    fn facts(&self) -> Facts {
        let count = |value: Option<&Value>| {
            value
                .and_then(js::number)
                .filter(|n| n.is_finite() && *n > 0.0)
                .map(|n| n as u64)
        };
        let cost = |value: Option<&Value>, field: &str| {
            value
                .and_then(|limit| limit.get(field))
                .and_then(js::number)
                .filter(|n| n.is_finite() && *n >= 0.0)
        };
        Facts {
            window: count(self.limit.as_ref().and_then(|limit| limit.get("context"))),
            output: count(self.limit.as_ref().and_then(|limit| limit.get("output"))),
            input_usd: cost(self.cost.as_ref(), "input"),
            cached_usd: cost(self.cost.as_ref(), "cache_read"),
            written_usd: cost(self.cost.as_ref(), "cache_write"),
            output_usd: cost(self.cost.as_ref(), "output"),
            tools: flag(self.tool_call.as_ref()),
            images: flag(self.attachment.as_ref()),
            takes: self.takes(),
        }
    }

    /// Of `text` and what is not known here nothing is said.
    fn takes(&self) -> Option<Vec<Medium>> {
        let all = self.modalities.as_ref()?.get("input")?.as_array()?;
        let known = all.iter().filter_map(|one| Medium::deserialize(one).ok());
        Some(known.collect())
    }
}

/// models.dev writes a capability as a boolean, and in places as a word (`native`).
fn flag(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(found) => Some(*found),
        Value::String(word) => Some(!matches!(word.trim(), "" | "none" | "false")),
        _ => None,
    }
}

/// One provider at a time of the top-level object.
#[derive(Default)]
struct Reading {
    providers: BTreeMap<String, BTreeMap<String, Facts>>,
    models: usize,
}

impl<'de> DeserializeSeed<'de> for Reading {
    type Value = Reading;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Reading, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Reading {
    type Value = Reading;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an object of providers")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Reading, A::Error> {
        let mut out = self;
        while let Some((id, provider)) = map.next_entry::<String, Option<SourceProvider>>()? {
            let models: BTreeMap<String, Facts> = provider
                .and_then(|provider| provider.models)
                .unwrap_or_default()
                .into_iter()
                .map(|(id, model)| (id, model.0))
                .filter(|(_, facts)| *facts != Facts::default())
                .collect();
            out.models += models.len();
            if !models.is_empty() {
                out.providers.insert(id, models);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testkit::{Answer, http_server};
    use crate::providers::catalog;

    /// A models.dev file in miniature: the shapes its fields come in.
    const GOOD: &str = r#"{"groq":{"id":"groq","name":"Groq","env":["GROQ_API_KEY"],"npm":"@ai-sdk/groq","api":"https://api.groq.com/openai/v1","doc":"https://groq.com","models":{
        "llama-x":{"id":"llama-x","name":"Llama X","attachment":true,"reasoning":false,"temperature":true,"tool_call":true,"knowledge":"2025-01-01","release_date":"2026-02-24","modalities":{"input":["text","image","smell"],"output":["text"]},"limit":{"context":131072,"output":8192},"cost":{"input":0.1,"output":0.1,"cache_read":0.01},"status":"beta"},
        "no-tools":{"tool_call":false,"attachment":false,"limit":{"context":0,"output":0}},
        "worded":{"cost":{"input":"0.59","output":"0.79"},"tool_call":"native","attachment":true}}},
    "empty":{"id":"empty","name":"Empty","models":null},
    "bare":{"id":"bare"},
    "zeroes":{"id":"z","models":{"m":{"limit":{"context":0},"cost":{"input":0}}}}}"#;

    fn temp() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        (dir, home)
    }

    #[test]
    fn a_row_that_offers_some_models_offers_no_others_and_knows_them_before_the_file_has_come() {
        let (_dir, home) = temp();
        let row = super::super::row("google-ai-plan").unwrap();
        let ids = |models: Vec<ModelEntry>| -> Vec<String> {
            let mut ids: Vec<_> = models.into_iter().map(|model| model.id).collect();
            ids.sort();
            ids
        };
        let mut offers = row.quirks.offers.clone();
        offers.sort();
        assert_eq!(offers.len(), 6);
        assert_eq!(ids(offered(&home, row)), offers);
        let file = format!(
            r#"{{"google":{{"id":"google","models":{{"{}":{{"limit":{{"context":7000}}}},"other":{{"limit":{{"context":9}}}}}}}}}}"#,
            offers[0]
        );
        let (base, _) = http_server(move |_| Answer::status(200, &file));
        refresh(&home, &format!("{base}/api.json"), 1_000.0).unwrap();
        let models = offered(&home, row);
        let first = models.iter().find(|model| model.id == offers[0]).unwrap();
        assert_eq!(
            first.context_window,
            Some(7000),
            "with what the file says of it"
        );
        assert_eq!(ids(models), offers);
    }

    #[test]
    fn a_download_keeps_the_facts_and_nothing_else() {
        let (_dir, home) = temp();
        let (good, _) = http_server(|_| Answer::status(200, GOOD));
        assert_eq!(
            refresh(&home, &format!("{good}/api.json"), 1_000.0),
            Ok(4),
            "llama-x, no-tools, worded, and the zero-priced one: a price of nothing is a fact, a limit of nothing is not"
        );
        let kept = std::fs::read_to_string(path(&home)).unwrap();
        assert!(
            kept.contains("\"llama-x\"") && kept.contains("131072"),
            "{kept}"
        );
        for gone in ["npm", "api.groq.com", "release_date", "Llama X"] {
            assert!(!kept.contains(gone), "{gone} is not a fact and is not kept");
        }
        let llama = facts(&home, "groq", "llama-x");
        assert_eq!(
            (
                llama.window,
                llama.output,
                llama.input_usd,
                llama.output_usd,
                llama.tools,
                llama.images
            ),
            (
                Some(131_072),
                Some(8_192),
                Some(0.1),
                Some(0.1),
                Some(true),
                Some(true)
            )
        );
        let bare = facts(&home, "groq", "no-tools");
        assert_eq!(
            (bare.window, bare.tools, bare.images),
            (None, Some(false), Some(false))
        );
        let worded = facts(&home, "groq", "worded");
        assert_eq!(
            (worded.input_usd, worded.output_usd, worded.tools),
            (Some(0.59), Some(0.79), Some(true))
        );
        assert_eq!(
            facts(&home, "groq", "unheard"),
            Facts::default(),
            "unknown is never zero"
        );
        let kept_file = read(&path(&home)).unwrap();
        assert!(
            !kept_file.providers.contains_key("bare"),
            "no models, no entry"
        );
        assert_eq!(
            kept_file
                .providers
                .get("zeroes")
                .unwrap()
                .get("m")
                .unwrap()
                .input_usd,
            Some(0.0)
        );
    }

    #[test]
    fn a_download_cut_short_or_empty_keeps_the_last_file() {
        let (dir, home) = temp();
        let (good, _) = http_server(|_| Answer::status(200, GOOD));
        refresh(&home, &format!("{good}/api.json"), 1_000.0).unwrap();
        let kept = std::fs::read_to_string(path(&home)).unwrap();
        let cut: String = GOOD.chars().take(GOOD.chars().count() / 2).collect();
        let (cut_serve, _) = http_server(move |_| Answer::status(200, &cut));
        let why = refresh(&home, &format!("{cut_serve}/api.json"), 2_000.0).unwrap_err();
        assert!(why.contains("cut short"), "{why}");
        assert_eq!(
            std::fs::read_to_string(path(&home)).unwrap(),
            kept,
            "the last file is kept, to the byte"
        );

        let (none, _) = http_server(|_| Answer::status(200, r#"{"a":{"id":"a"}}"#));
        assert!(
            refresh(&home, &format!("{none}/api.json"), 2_000.0)
                .unwrap_err()
                .contains("no model")
        );
        let (broken, _) = http_server(|_| Answer::status(200, "not json"));
        assert!(
            refresh(&home, &format!("{broken}/api.json"), 2_000.0)
                .unwrap_err()
                .contains("cut short")
        );
        let (refused, _) = http_server(|_| Answer::status(503, "later"));
        assert!(
            refresh(&home, &format!("{refused}/api.json"), 2_000.0)
                .unwrap_err()
                .contains("503")
        );
        assert!(
            refresh(&home, "http://127.0.0.1:9/api.json", 2_000.0)
                .unwrap_err()
                .contains("could not be read")
        );
        assert_eq!(std::fs::read_to_string(path(&home)).unwrap(), kept);
        assert_eq!(
            facts(&home, "groq", "llama-x").window,
            Some(131_072),
            "and still serves"
        );
        drop(dir);
    }

    #[test]
    fn the_request_carries_a_generic_agent_and_nothing_else_of_this_machine() {
        let (dir, home) = temp();
        let (base, log) = http_server(|_| Answer::status(200, GOOD));
        refresh(&home, &format!("{base}/api.json"), 0.0).unwrap();
        let seen = log.lock().unwrap().remove(0);
        assert_eq!((seen.method.as_str(), seen.path()), ("GET", "/api.json"));
        let names: Vec<&str> = seen.headers.iter().map(|(name, _)| name.as_str()).collect();
        assert!(
            names.contains(&"user-agent") && names.contains(&"host"),
            "{names:?}"
        );
        for (name, _) in &seen.headers {
            let lower = name.to_ascii_lowercase();
            assert!(
                matches!(
                    lower.as_str(),
                    "host" | "user-agent" | "accept" | "accept-encoding"
                ),
                "{name}: nothing else is sent"
            );
        }
        assert_eq!(seen.header("user-agent"), Some(AGENT));
        drop(dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_written_whole_and_private() {
        use std::os::unix::fs::PermissionsExt as _;

        let (dir, home) = temp();
        assert!(due(&home, 0.0), "no file yet");
        let (base, _) = http_server(|_| Answer::status(200, GOOD));
        refresh(&home, &format!("{base}/api.json"), 1_797_000_000_000.0).unwrap();
        let written: Vec<String> = std::fs::read_dir(dir.path().join("cache"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(written, ["models.dev.json"], "no temporary file is left");
        let mode = std::fs::metadata(path(&home)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!due(&home, 1_797_000_000_000.0 + DAY_MS - 1.0));
        assert!(due(&home, 1_797_000_000_000.0 + DAY_MS));
        assert!(
            [&b"{}"[..], b"[]", b""]
                .into_iter()
                .all(|text| compile(text).is_err())
        );
    }

    #[test]
    fn a_provider_s_own_list_comes_first_and_the_file_fills_what_it_leaves_out() {
        let (dir, home) = temp();
        let mut listed = vec![
            ModelEntry {
                context_window: Some(200_000),
                ..catalog::entry("llama-x", None)
            },
            catalog::entry("no-tools", None),
            catalog::entry("unheard", None),
        ];
        fill_in(&home, "groq", &mut listed);
        assert_eq!(listed[1].context_window, None, "no file, nothing filled");
        let (base, _) = http_server(|_| Answer::status(200, GOOD));
        refresh(&home, &format!("{base}/api.json"), 0.0).unwrap();
        fill_in(&home, "groq", &mut listed);
        assert_eq!(
            listed[0].context_window,
            Some(200_000),
            "the provider's own number is first"
        );
        assert_eq!(
            listed[0].max_output,
            Some(8_192),
            "the file fills what the list lacks"
        );
        assert_eq!(
            listed[1].context_window, None,
            "a zero in the file is nobody saying"
        );
        assert_eq!(listed[2].context_window, None);
        fill_in(&home, "another-provider", &mut listed);
        assert_eq!(
            listed[0].max_output,
            Some(8_192),
            "filled once, from the right provider"
        );
        drop(dir);
    }
}
