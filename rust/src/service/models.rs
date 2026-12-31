//! Which models each provider has, asked rather than remembered (Node's
//! router/catalogue.js). Both providers publish a list and both are reachable
//! with credentials cdeck already holds: Anthropic's `/v1/models` accepts the
//! OAuth bearer a subscription login carries, Z.ai's answers with ids only.
//!
//! It never mints a token: listing models is not worth a renewal. And it never fails a caller: an
//! unreachable provider answers from the last live list, else with nothing and the reason.
//!
//! Z.ai's list has no context windows. Z.ai publishes them in its models overview
//! (a table with a Context column, `1M`, `200K`), read with the list and kept with
//! it; a per-model override (`model-overrides.json`, set from the console) wins
//! (owner, 20 Dec 2026: "read it from a config setting exposed in the web
//! management interface ... and for now build it by parsing what's published").
//! No model version is written into the code.

use crate::accounts::oauth::store as logins;
use crate::model::credentials;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::store::{self, Read};
use crate::model::tiers::Tier;
use crate::model::time::js;
use crate::providers::catalog::{context_key, is_fast};
use crate::providers::{Access, Credential, Limits, ModelEntry, ProviderId, driver};
use serde_json::{Map, Value, json};

pub const PROVIDERS: [&str; 2] = ["anthropic", "zai"];
/// Six hours: a provider ships a model a few times a year.
const TTL_MS: f64 = 6.0 * 60.0 * 60.0 * 1000.0;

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

/// Every context window cdeck knows without asking anyone: the last catalogue's (from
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

/// The newest Claude model of each family, as the last catalogue has them: `opus` and its id.
#[must_use]
pub fn newest_claude(home: &Home) -> Vec<(&'static str, String)> {
    let Read::Json(value) = store::read_json(&home.root().join("models.json")) else {
        return Vec::new();
    };
    let Some(catalogue) = value.pointer("/providers/anthropic") else {
        return Vec::new();
    };
    // Newest first, as it was filed.
    let models = Catalogue::from_value("anthropic", catalogue).models;
    let families = Tier::ALL.into_iter().filter_map(Tier::claude_family);
    families
        .filter_map(|family| {
            let newest = models.iter().find(|model| model.id.contains(family))?;
            Some((family, newest.id.clone()))
        })
        .collect()
}

/// What the catalogues say of one model; a window set by hand wins.
#[must_use]
pub fn limits(home: &Home, id: &str) -> Limits {
    let key = context_key(id);
    let mut limits = Limits::default();
    if let Read::Json(value) = store::read_json(&home.root().join("models.json")) {
        let found = PROVIDERS.iter().find_map(|provider| {
            let catalogue = value.pointer(&format!("/providers/{provider}"))?;
            let models = Catalogue::from_value(provider, catalogue).models;
            models.into_iter().find(|m| context_key(&m.id) == key)
        });
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // token counts
        let count = |n: Option<f64>| n.filter(|n| *n > 0.0).map(|n| n as u64);
        if let Some(model) = found {
            limits = Limits {
                window: count(model.context_window),
                output: count(model.max_output),
            };
        }
    }
    limits.window = context_overrides(home).get(&key).copied().or(limits.window);
    limits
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

impl From<Model> for ModelEntry {
    fn from(model: Model) -> Self {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // token counts
        let count = |n: Option<f64>| n.filter(|n| *n > 0.0).map(|n| n as u64);
        Self {
            context_window: count(model.context_window),
            max_output: count(model.max_output),
            label: Some(model.label),
            tier: None,
            released_at: model.released_at,
            id: model.id,
        }
    }
}

/// A model as the catalogue files it, from what its driver listed.
fn model_of(entry: &ModelEntry) -> Model {
    #[allow(clippy::cast_precision_loss)] // token counts far below 2^52
    let window = entry.context_window.map(|n| n as f64);
    #[allow(clippy::cast_precision_loss)]
    let max_output = entry.max_output.map(|n| n as f64);
    Model {
        id: entry.id.clone(),
        label: entry.label.clone().unwrap_or_else(|| entry.id.clone()),
        context_window: window,
        max_output,
        released_at: entry.released_at.clone(),
        fast: is_fast(entry),
        context_from: window.map(|_| "provider".to_owned()),
    }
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

/// The token of a Claude account that is good now, else that of the default login.
fn read_only_token(home: &Home, env: &Env, now_ms: f64) -> Option<String> {
    let is_good = |until_ms: Option<f64>| until_ms.is_some_and(|until| until > now_ms);
    let of = |name: &str| {
        let (held, login) = logins::load(home, name).ok()??;
        let is_open = held.ended.is_none() && is_good(login.expires_at_ms.map(js));
        is_open.then_some(login.access_token)
    };
    let default = || credentials::default_login(env).ok()?;
    let default = || default().filter(|login| is_good(login.expires_at_ms));
    let registry = crate::accounts::support::registry(home);
    let claude = registry.profiles.iter();
    let mut claude = claude.filter(|p| p.provider == ProviderId::Anthropic);
    claude
        .find_map(|profile| of(&profile.name))
        .or_else(|| default().map(|login| login.access_token))
}

pub struct Lister<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
    pub sources: Sources<'a>,
    pub now_ms: f64,
}

impl Lister<'_> {
    fn fetch_anthropic(&self) -> Catalogue {
        let Some(token) = read_only_token(self.home, self.env, self.now_ms) else {
            return Catalogue::fallback("anthropic", "no signed-in account has an unexpired token");
        };
        let at = Access::new(Some(self.sources.anthropic_url), Credential::Secret(token));
        match driver(ProviderId::Anthropic).catalog(&at) {
            Err(why) => Catalogue::fallback("anthropic", why),
            Ok(listed) => self.live("anthropic", listed.iter().map(model_of).collect()),
        }
    }

    /// Z.ai answers with ids and no metadata, so no context window is known.
    fn fetch_zai(&self) -> Catalogue {
        let Some(key) = &self.sources.zai_key else {
            return Catalogue::fallback("zai", "no Z.ai key is stored");
        };
        let at = Access::new(Some(&self.sources.zai_url), Credential::Secret(key.clone()));
        match driver(ProviderId::Zai).catalog(&at) {
            Err(why) => Catalogue::fallback("zai", why),
            Ok(listed) => {
                let mut models: Vec<Model> = listed.iter().map(model_of).collect();
                self.publish_contexts(&mut models);
                self.live("zai", models)
            }
        }
    }

    /// Each Z.ai model's context window from Z.ai's published table; when that page cannot
    /// be read or parsed this time, the window the last catalogue had for the model stays.
    fn publish_contexts(&self, models: &mut [Model]) {
        let published = match crate::providers::zai::published_contexts(&self.sources.zai_docs_url)
        {
            Ok(windows) => windows,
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

/// Every provider's catalogue on this machine, from the cache while it is fresh (blocking).
#[must_use]
pub fn read(home: &Home, env: &Env, zai_key: Option<String>, force: bool) -> Vec<Catalogue> {
    let docs = env.pick("CDECK_ZAI_DOCS_URL");
    let lister = Lister {
        home,
        env,
        sources: Sources {
            anthropic_url: crate::providers::anthropic::MODELS_URL,
            zai_url: crate::providers::zai::models_url(env),
            zai_docs_url: docs.unwrap_or(crate::providers::zai::DOCS_URL).to_owned(),
            zai_key,
        },
        now_ms: crate::model::time::now_js(),
    };
    lister.list_all(force)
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
            fast: crate::providers::catalog::is_fast_tier(id, ""),
            context_from: None,
        }
    }

    #[test]
    fn selectors_resolve_to_the_current_model() {
        // As the driver lists them: newest first.
        let models = vec![
            model("glm-5.3", None),
            model("glm-5.3-flash", None),
            model("glm-4.5", None),
        ];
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
}
