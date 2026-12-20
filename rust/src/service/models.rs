//! Which models each provider has, asked rather than remembered (Node's
//! router/catalogue.js). Both providers publish a list and both are reachable
//! with credentials zclaude already holds: Anthropic's `/v1/models` accepts the
//! OAuth bearer a subscription login carries, Z.ai's answers with ids only.
//!
//! Two rules hold it together. It never mints a token: listing models is not
//! worth a refresh (lineage.rs explains why a second refresher signs people
//! out). And it never fails a caller: an unreachable provider answers from the
//! last live list, else with nothing and the reason.
//!
//! Z.ai's list has no context windows. Z.ai publishes them in its models overview
//! (a table with a Context column, `1M`, `200K`), read with the list and kept with
//! it; a per-model override (`model-overrides.json`, set from the console) wins
//! (owner, 20 Dec 2026: "read it from a config setting exposed in the web
//! management interface ... and for now build it by parsing what's published").
//! No model version is written into the code.

use std::cmp::Ordering;
use std::time::Duration;

use crate::model::paths::Home;
use crate::model::store::{self, Read};
use crate::model::usage::iso_ms;
use serde_json::{Map, Value, json};

use crate::service::lineage::Machine;

pub const PROVIDERS: [&str; 2] = ["anthropic", "zai"];
pub const ANTHROPIC_MODELS_URL: &str = "https://api.anthropic.com/v1/models";
const BETA_HEADER: &str = "oauth-2025-04-20";
/// Six hours: a provider ships a model a few times a year.
const TTL_MS: f64 = 6.0 * 60.0 * 60.0 * 1000.0;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const PAGE_LIMIT: u32 = 100;
/// Where Z.ai publishes each model's context window (a markdown table).
pub const ZAI_DOCS_URL: &str = "https://docs.z.ai/guides/overview/overview.md";

/// One model, as the catalogue lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub label: String,
    pub context_window: Option<f64>,
    pub max_output: Option<f64>,
    pub released_at: Option<String>,
    pub fast: bool,
    /// Where the context window came from: `provider`, `published` or `override`.
    pub context_from: Option<String>,
}

impl Model {
    fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "label": self.label,
            "contextWindow": self.context_window,
            "maxOutput": self.max_output,
            "releasedAt": self.released_at,
            "fast": self.fast,
            "contextFrom": self.context_from,
        })
    }

    fn from_value(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_owned(),
            label: value
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            context_window: value.get("contextWindow").and_then(Value::as_f64),
            max_output: value.get("maxOutput").and_then(Value::as_f64),
            released_at: value
                .get("releasedAt")
                .and_then(Value::as_str)
                .map(str::to_owned),
            fast: value.get("fast").and_then(Value::as_bool).unwrap_or(false),
            context_from: value
                .get("contextFrom")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

/// A model id as the context tables key it: lowercase, without Claude Code's `[1m]`.
#[must_use]
pub fn context_key(id: &str) -> String {
    let lower = id.trim().to_lowercase();
    lower.strip_suffix("[1m]").unwrap_or(&lower).to_owned()
}

/// `1M`, `200K`, `128k`, `131072` as tokens; decimal units, as Z.ai's Claude Code guide
/// counts them (`CLAUDE_CODE_AUTO_COMPACT_WINDOW: 1000000` for a 1M model).
fn tokens(text: &str) -> Option<u64> {
    let text = text.trim().to_uppercase();
    let (number, unit) = match text.chars().last()? {
        'M' => (text.get(..text.len() - 1)?, 1_000_000.0),
        'K' => (text.get(..text.len() - 1)?, 1_000.0),
        _ => (text.as_str(), 1.0),
    };
    let value: f64 = number.trim().parse().ok()?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // positive, below 2^53
    (value > 0.0 && value < 1e12).then(|| (value * unit).round() as u64)
}

/// Every model in Z.ai's published overview with its context window: the rows of any
/// markdown table whose header names a `Model` and a `Context` column (rows quoted with
/// `>` count too). Cells that are not a size (`multiple resolutions`) are skipped.
#[must_use]
pub fn parse_published_contexts(markdown: &str) -> std::collections::BTreeMap<String, u64> {
    let mut out = std::collections::BTreeMap::new();
    let mut columns: Option<(usize, usize)> = None;
    for line in markdown.lines() {
        let row = line.trim_start_matches(|c: char| c == '>' || c.is_whitespace());
        if !row.starts_with('|') {
            columns = None;
            continue;
        }
        let cells: Vec<&str> = row
            .trim()
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .collect();
        let at = |name: &str| cells.iter().position(|c| c.eq_ignore_ascii_case(name));
        if let (Some(model), Some(context)) = (at("model"), at("context")) {
            columns = Some((model, context));
            continue;
        }
        let Some((model, context)) = columns else {
            continue;
        };
        if let (Some(id), Some(size)) = (
            cells.get(model).map(|m| context_key(m)),
            cells.get(context).and_then(|c| tokens(c)),
        ) && !id.is_empty()
            && !id.starts_with('-')
        {
            out.insert(id, size);
        }
    }
    out
}

/// `<home>/model-overrides.json`: context windows set by hand, per model id.
fn overrides_path(home: &Home) -> std::path::PathBuf {
    home.root().join("model-overrides.json")
}

/// The context windows set by hand.
#[must_use]
pub fn context_overrides(home: &Home) -> std::collections::BTreeMap<String, u64> {
    match store::read_json(&overrides_path(home)) {
        Read::Json(value) => value
            .get("contextWindow")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(id, n)| Some((context_key(id), n.as_u64().filter(|n| *n > 0)?)))
            .collect(),
        _ => std::collections::BTreeMap::new(),
    }
}

/// Set (or with `None` clear) one model's context window by hand.
pub fn set_context_override(home: &Home, id: &str, window: Option<u64>) -> std::io::Result<()> {
    let mut all = context_overrides(home);
    match window {
        Some(n) => all.insert(context_key(id), n),
        None => all.remove(&context_key(id)),
    };
    store::write_json_atomic(
        &overrides_path(home),
        &json!({ "version": 1, "contextWindow": all }),
        0o600,
    )
}

/// Every context window zclaude knows without asking anyone: the last catalogue's (from
/// the provider or Z.ai's published table), then the ones set by hand over them. Read by
/// the launcher, which never waits on the network.
#[must_use]
pub fn known_context_windows(home: &Home) -> std::collections::BTreeMap<String, u64> {
    let mut known = std::collections::BTreeMap::new();
    if let Read::Json(value) = store::read_json(&home.root().join("models.json")) {
        for provider in PROVIDERS {
            let catalogue = value
                .pointer(&format!("/providers/{provider}"))
                .map(|v| Catalogue::from_value(provider, v));
            for model in catalogue.into_iter().flat_map(|c| c.models) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                if let Some(n) = model.context_window.filter(|n| *n > 0.0) {
                    known.insert(context_key(&model.id), n as u64);
                }
            }
        }
    }
    known.extend(context_overrides(home));
    known
}

/// Put the hand-set windows over a catalogue's.
fn apply_overrides(catalogue: &mut Catalogue, overrides: &std::collections::BTreeMap<String, u64>) {
    for model in &mut catalogue.models {
        #[allow(clippy::cast_precision_loss)] // token counts far below 2^52
        if let Some(n) = overrides.get(&context_key(&model.id)) {
            model.context_window = Some(*n as f64);
            model.context_from = Some("override".to_owned());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Live,
    Cached,
    Fallback,
}

impl Source {
    const fn word(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Cached => "cached",
            Self::Fallback => "fallback",
        }
    }
}

/// A provider's models, newest first.
#[derive(Debug, Clone, PartialEq)]
pub struct Catalogue {
    pub provider: &'static str,
    pub models: Vec<Model>,
    pub source: Source,
    pub fetched_at: f64,
    /// Why it is not live, when it is not.
    pub detail: Option<String>,
}

impl Catalogue {
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "provider": self.provider,
            "models": self.models.iter().map(Model::to_value).collect::<Vec<_>>(),
            "source": self.source.word(),
            "fetchedAt": self.fetched_at,
            "detail": self.detail,
        })
    }

    /// A catalogue as `to_value` wrote it (the cache, or an API reply).
    #[must_use]
    pub fn from_value(provider: &'static str, value: &Value) -> Self {
        Self {
            provider,
            models: value
                .get("models")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Model::from_value)
                .collect(),
            source: match value.get("source").and_then(Value::as_str) {
                Some("live") => Source::Live,
                Some("cached") => Source::Cached,
                _ => Source::Fallback,
            },
            fetched_at: value
                .get("fetchedAt")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            detail: value
                .get("detail")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }

    fn fallback(provider: &'static str, detail: impl Into<String>) -> Self {
        Self {
            provider,
            models: Vec::new(),
            source: Source::Fallback,
            fetched_at: 0.0,
            detail: Some(detail.into()),
        }
    }
}

/// A model id that names the provider's small, cheap tier: matched on the id
/// and label, not kept as a list, so a new model needs no edit.
#[must_use]
pub fn is_fast_tier(id: &str, label: &str) -> bool {
    let text = format!("{id} {label}").to_lowercase();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    ["flash", "haiku", "mini", "lite", "turbo", "small"]
        .iter()
        .any(|w| {
            text.match_indices(w).any(|(at, _)| {
                let before = text.get(..at).and_then(|t| t.chars().last());
                let after = text.get(at + w.len()..).and_then(|t| t.chars().next());
                !before.is_some_and(word) && !after.is_some_and(word)
            })
        })
}

/// The numbers in a model id, most significant first (`glm-5.3-flash` is `[5, 3]`).
fn version_key(id: &str) -> Vec<f64> {
    id.split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect()
}

fn newest_first(a: &Model, b: &Model) -> Ordering {
    let at = |m: &Model| m.released_at.as_deref().and_then(iso_ms).unwrap_or(0.0);
    at(b)
        .partial_cmp(&at(a))
        .unwrap_or(Ordering::Equal)
        .then_with(|| {
            let (left, right) = (version_key(&a.id), version_key(&b.id));
            (0..left.len().max(right.len()))
                .map(|i| {
                    let (x, y) = (
                        left.get(i).copied().unwrap_or(-1.0),
                        right.get(i).copied().unwrap_or(-1.0),
                    );
                    y.partial_cmp(&x).unwrap_or(Ordering::Equal)
                })
                .find(|o| *o != Ordering::Equal)
                .unwrap_or(Ordering::Equal)
        })
        .then_with(|| a.id.len().cmp(&b.id.len()))
        .then_with(|| a.id.cmp(&b.id))
}

/// Newest first: a release date when there is one, else the id's own version
/// numbers; a plain id sorts ahead of a suffixed one of the same version so
/// `latest` means the base model rather than its flash variant.
fn order_models(models: &mut [Model]) {
    models.sort_by(newest_first);
}

fn positive(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
}

fn anthropic_model(entry: &Value) -> Option<Model> {
    let id = entry
        .get("id")?
        .as_str()
        .filter(|i| !i.is_empty())?
        .to_owned();
    let label = entry
        .get("display_name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_owned();
    Some(Model {
        fast: is_fast_tier(&id, &label),
        context_window: positive(entry.get("max_input_tokens")),
        context_from: positive(entry.get("max_input_tokens")).map(|_| "provider".to_owned()),
        max_output: positive(entry.get("max_tokens")),
        released_at: entry
            .get("created_at")
            .and_then(Value::as_str)
            .map(str::to_owned),
        label,
        id,
    })
}

/// Where the catalogue asks.
pub struct Sources<'a> {
    pub anthropic_url: &'a str,
    pub zai_url: String,
    /// Where Z.ai publishes its models' context windows (`ZAI_DOCS_URL`).
    pub zai_docs_url: String,
    /// A Z.ai key, if any profile has one.
    pub zai_key: Option<String>,
}

pub struct Lister<'a> {
    pub home: &'a Home,
    pub machine: &'a Machine<'a>,
    pub sources: Sources<'a>,
    pub now_ms: f64,
}

fn get(url: &str, headers: &[(&str, String)]) -> Result<Value, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    let mut request = client.get(url);
    for (name, value) in headers {
        request = request.header(*name, value);
    }
    let response = request.send().map_err(|e| e.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    response.json().map_err(|e| e.to_string())
}

fn get_text(url: &str) -> Result<String, String> {
    let response = reqwest::blocking::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?
        .get(url)
        .send()
        .map_err(|e| e.without_url().to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    response.text().map_err(|e| e.to_string())
}

fn rows(listing: &Value) -> Vec<Value> {
    listing
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

impl Lister<'_> {
    /// An access token to ask with, from whichever signed-in store has an
    /// unexpired one. Read only, always: this never refreshes.
    fn read_only_token(&self) -> Option<String> {
        self.machine
            .all_stores(None)
            .into_iter()
            .filter_map(|s| s.login)
            .find(|l| l.expires_at_ms.is_some_and(|at| at > self.now_ms))
            .map(|l| l.access_token)
    }

    fn fetch_anthropic(&self) -> Catalogue {
        let Some(token) = self.read_only_token() else {
            return Catalogue::fallback("anthropic", "no signed-in account has an unexpired token");
        };
        let url = format!("{}?limit={PAGE_LIMIT}", self.sources.anthropic_url);
        let headers = [
            ("Authorization", format!("Bearer {token}")),
            ("anthropic-beta", BETA_HEADER.to_owned()),
            ("anthropic-version", "2023-06-01".to_owned()),
        ];
        match get(&url, &headers) {
            Err(why) => Catalogue::fallback("anthropic", why),
            Ok(listing) => {
                let mut models: Vec<Model> =
                    rows(&listing).iter().filter_map(anthropic_model).collect();
                if models.is_empty() {
                    return Catalogue::fallback(
                        "anthropic",
                        "the models endpoint returned nothing usable",
                    );
                }
                order_models(&mut models);
                self.live("anthropic", models)
            }
        }
    }

    /// Z.ai answers with ids and no metadata, so no context window is known.
    fn fetch_zai(&self) -> Catalogue {
        let Some(key) = &self.sources.zai_key else {
            return Catalogue::fallback("zai", "no Z.ai key is stored");
        };
        match get(
            &self.sources.zai_url,
            &[("Authorization", format!("Bearer {key}"))],
        ) {
            Err(why) => Catalogue::fallback("zai", why),
            Ok(listing) => {
                let mut models: Vec<Model> = rows(&listing)
                    .iter()
                    .filter_map(|r| {
                        r.get("id")
                            .and_then(Value::as_str)
                            .filter(|i| !i.is_empty())
                    })
                    .map(|id| Model {
                        id: id.to_owned(),
                        label: id.to_owned(),
                        context_window: None,
                        max_output: None,
                        released_at: None,
                        fast: is_fast_tier(id, ""),
                        context_from: None,
                    })
                    .collect();
                if models.is_empty() {
                    return Catalogue::fallback(
                        "zai",
                        "the models endpoint returned nothing usable",
                    );
                }
                self.publish_contexts(&mut models);
                order_models(&mut models);
                self.live("zai", models)
            }
        }
    }

    /// Each Z.ai model's context window from Z.ai's published table; when that page cannot
    /// be read or parsed this time, the window the last catalogue had for the model stays.
    fn publish_contexts(&self, models: &mut [Model]) {
        let published = match get_text(&self.sources.zai_docs_url) {
            Ok(text) => parse_published_contexts(&text),
            Err(why) => {
                tracing::debug!(%why, "Z.ai's published context windows not read");
                std::collections::BTreeMap::new()
            }
        };
        let before: std::collections::BTreeMap<String, (f64, Option<String>)> = self
            .cache()
            .get("zai")
            .map(|v| Catalogue::from_value("zai", v).models)
            .into_iter()
            .flatten()
            .filter(|m| m.context_from.as_deref() != Some("override"))
            .filter_map(|m| Some((context_key(&m.id), (m.context_window?, m.context_from))))
            .collect();
        for model in models {
            let key = context_key(&model.id);
            #[allow(clippy::cast_precision_loss)] // token counts far below 2^52
            if let Some(n) = published.get(&key) {
                model.context_window = Some(*n as f64);
                model.context_from = Some("published".to_owned());
            } else if let Some((n, from)) = before.get(&key) {
                model.context_window = Some(*n);
                model.context_from.clone_from(from);
            }
        }
    }

    fn live(&self, provider: &'static str, models: Vec<Model>) -> Catalogue {
        Catalogue {
            provider,
            models,
            source: Source::Live,
            fetched_at: self.now_ms,
            detail: None,
        }
    }

    fn cache(&self) -> Map<String, Value> {
        match store::read_json(&self.home.root().join("models.json")) {
            Read::Json(value) => value
                .get("providers")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            _ => Map::new(),
        }
    }

    /// A lost write costs one re-fetch, so a failure is logged and nothing else.
    fn write_cache(&self, providers: &Map<String, Value>) {
        let file = json!({ "version": 1, "providers": providers });
        if let Err(error) =
            store::write_json_atomic(&self.home.root().join("models.json"), &file, 0o600)
        {
            tracing::debug!(%error, "model cache not written");
        }
    }

    /// Every model a provider has, newest first. A fresh live answer is served from the cache;
    /// a stale one beats the empty fallback (the ids were real once), with the reason kept.
    #[must_use]
    pub fn list(&self, provider: &'static str, force: bool) -> Catalogue {
        let mut catalogue = self.list_unset(provider, force);
        apply_overrides(&mut catalogue, &context_overrides(self.home));
        catalogue
    }

    /// The catalogue as fetched or cached, before the hand-set windows.
    fn list_unset(&self, provider: &'static str, force: bool) -> Catalogue {
        let cache = self.cache();
        let cached = cache
            .get(provider)
            .map(|v| Catalogue::from_value(provider, v));
        if let Some(held) = cached.as_ref().filter(|c| c.source == Source::Live)
            && !force
            && self.now_ms - held.fetched_at < TTL_MS
        {
            return Catalogue {
                source: Source::Cached,
                ..held.clone()
            };
        }
        let fetched = if provider == "anthropic" {
            self.fetch_anthropic()
        } else {
            self.fetch_zai()
        };
        if fetched.source == Source::Live {
            let mut next = self.cache();
            next.insert(provider.to_owned(), fetched.to_value());
            self.write_cache(&next);
            return fetched;
        }
        match cached.filter(|c| !c.models.is_empty()) {
            Some(held) => Catalogue {
                source: Source::Cached,
                detail: fetched.detail,
                ..held
            },
            None => fetched,
        }
    }

    #[must_use]
    pub fn list_all(&self, force: bool) -> Vec<Catalogue> {
        PROVIDERS.iter().map(|p| self.list(p, force)).collect()
    }
}

/// How a selector resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub id: Option<String>,
    pub detail: Option<String>,
}

/// Node's `resolveModel`: `latest` and `latest:fast` keep meaning "the current
/// one" without an edit; an exact id is honoured while the provider lists it
/// and falls forward to the newest when it does not, and says so.
#[must_use]
pub fn resolve_model(selector: &str, catalogue: &Catalogue) -> Resolved {
    let models = &catalogue.models;
    let newest = |list: Vec<&Model>| list.first().map(|m| m.id.clone());
    let wanted = selector.trim();
    let none = |detail: &str| Resolved {
        id: None,
        detail: Some(detail.to_owned()),
    };
    if wanted.is_empty() || wanted == "latest" {
        return newest(models.iter().collect()).map_or_else(
            || none("the provider listed no models"),
            |id| Resolved {
                id: Some(id),
                detail: None,
            },
        );
    }
    if wanted == "latest:fast" {
        let fast: Vec<&Model> = models.iter().filter(|m| m.fast).collect();
        let had_fast = !fast.is_empty();
        return match newest(fast).or_else(|| newest(models.iter().collect())) {
            None => none("the provider listed no models"),
            Some(id) => Resolved {
                id: Some(id),
                detail: (!had_fast)
                    .then(|| "no model is marked as a fast tier; using the newest".to_owned()),
            },
        };
    }
    if models.iter().any(|m| m.id == wanted) {
        return Resolved {
            id: Some(wanted.to_owned()),
            detail: None,
        };
    }
    match newest(models.iter().collect()) {
        None => Resolved {
            id: Some(wanted.to_owned()),
            detail: Some("the provider list could not be read; using the id as written".into()),
        },
        Some(id) => Resolved {
            detail: Some(format!("\"{wanted}\" is no longer listed; using {id}")),
            id: Some(id),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, released: Option<&str>) -> Model {
        Model {
            id: id.into(),
            label: id.into(),
            context_window: None,
            max_output: None,
            released_at: released.map(str::to_owned),
            fast: is_fast_tier(id, ""),
            context_from: None,
        }
    }

    #[test]
    fn orders_by_date_then_version_then_plain_before_suffixed() {
        let mut models = vec![
            model("glm-5.3-flash", None),
            model("glm-4.5", None),
            model("glm-5.3", None),
            model("glm-5.10", None),
            model("old", Some("2025-01-01T00:00:00Z")),
            model("new", Some("2026-01-01T00:00:00Z")),
        ];
        order_models(&mut models);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "new",
                "old",
                "glm-5.10",
                "glm-5.3",
                "glm-5.3-flash",
                "glm-4.5"
            ]
        );
    }

    #[test]
    fn the_fast_tier_is_read_from_the_name() {
        assert!(is_fast_tier("glm-5.3-flash", ""));
        assert!(is_fast_tier("claude-x", "Claude Haiku 9"));
        assert!(
            !is_fast_tier("minimal-model", ""),
            "a word inside a word is not the tier"
        );
        assert!(!is_fast_tier("glm-5.3", ""));
    }

    #[test]
    fn selectors_resolve_to_the_current_model() {
        let mut models = vec![
            model("glm-5.3", None),
            model("glm-5.3-flash", None),
            model("glm-4.5", None),
        ];
        order_models(&mut models);
        let list = Catalogue {
            provider: "zai",
            models,
            source: Source::Live,
            fetched_at: 0.0,
            detail: None,
        };
        assert_eq!(
            resolve_model("latest", &list).id.as_deref(),
            Some("glm-5.3")
        );
        assert_eq!(resolve_model("", &list).id.as_deref(), Some("glm-5.3"));
        assert_eq!(
            resolve_model("latest:fast", &list).id.as_deref(),
            Some("glm-5.3-flash")
        );
        assert_eq!(
            resolve_model("glm-4.5", &list).id.as_deref(),
            Some("glm-4.5")
        );
        let gone = resolve_model("glm-3", &list);
        assert_eq!(gone.id.as_deref(), Some("glm-5.3"));
        assert!(gone.detail.unwrap().contains("no longer listed"));
        let empty = Catalogue {
            models: vec![],
            ..list
        };
        assert_eq!(resolve_model("latest", &empty).id, None);
        assert_eq!(resolve_model("glm-5", &empty).id.as_deref(), Some("glm-5"));
    }

    #[test]
    fn reads_an_anthropic_row_and_drops_one_without_an_id() {
        let row = json!({"id": "m-1", "display_name": "M One", "max_input_tokens": 1000, "max_tokens": 0, "created_at": "2026-01-01T00:00:00Z"});
        let parsed = anthropic_model(&row).unwrap();
        assert_eq!(parsed.label, "M One");
        assert_eq!(parsed.context_window, Some(1000.0));
        assert_eq!(parsed.max_output, None, "a zero is nobody saying");
        assert!(anthropic_model(&json!({"display_name": "x"})).is_none());
    }

    #[test]
    fn z_ai_s_published_overview_gives_each_model_its_context_window() {
        // The page as docs.z.ai served it on 20 Dec 2026 (goldens/service/zai-overview.md).
        let page = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/zai-overview.md"
        ));
        let windows = parse_published_contexts(page);
        assert_eq!(windows.get("glm-5.4"), Some(&1_000_000));
        assert_eq!(windows.get("glm-5.3-flash"), Some(&1_000_000));
        assert_eq!(
            windows.get("glm-5.2"),
            Some(&1_000_000),
            "a row quoted with >"
        );
        assert_eq!(windows.get("glm-5.1"), Some(&200_000));
        assert_eq!(windows.get("glm-4.6"), Some(&200_000));
        assert_eq!(windows.get("glm-image"), None, "not a size: skipped");
        assert!(windows.len() >= 10, "{windows:?}");
        assert_eq!(tokens("128k"), Some(128_000));
        assert_eq!(tokens("131072"), Some(131_072));
        assert_eq!(tokens("1.5M"), Some(1_500_000));
        assert_eq!(tokens("multiple resolutions"), None);
        assert_eq!(context_key(" GLM-5.4[1m] "), "glm-5.4");
    }
}
