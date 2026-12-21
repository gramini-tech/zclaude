//! What every model listing shares: the blocking GET, the order models are offered in, the
//! words that mark a provider's small fast tier, and the key a context-window table uses.
//! One implementation of each; the drivers differ only in what their provider's list holds.

use std::cmp::Ordering;
use std::time::Duration;

use serde_json::Value;

use super::ModelEntry;
use crate::model::tiers::Tiers;
use crate::model::usage::iso_ms;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

/// A GET with the given headers, the body read as JSON.
///
/// # Errors
///
/// The call failed, answered something other than success, or did not answer JSON.
pub fn get_json(url: &str, headers: &[(&str, String)]) -> Result<Value, String> {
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

/// A GET read as text.
///
/// # Errors
///
/// The call failed or answered something other than success.
pub fn get_text(url: &str) -> Result<String, String> {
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

/// A listing's rows (`data`).
#[must_use]
pub fn rows(listing: &Value) -> Vec<Value> {
    listing
        .get("data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// A model entry for an id, its tier from the built-in table (the owner's override of it is
/// not read here: a driver has no home; the cataloguer that holds one may place the entry).
#[must_use]
pub fn entry(id: &str, label: Option<String>) -> ModelEntry {
    static TABLE: std::sync::OnceLock<Tiers> = std::sync::OnceLock::new();
    ModelEntry {
        id: id.to_owned(),
        label,
        tier: TABLE.get_or_init(Tiers::built_in).of(id),
        context_window: None,
        max_output: None,
        released_at: None,
    }
}

/// A model id as the context tables key it: lowercase, without Claude Code's `[1m]`.
#[must_use]
pub fn context_key(id: &str) -> String {
    let lower = id.trim().to_lowercase();
    lower.strip_suffix("[1m]").unwrap_or(&lower).to_owned()
}

/// A model id that names the provider's small, cheap tier: matched on the id and label, not
/// kept as a list, so a new model needs no edit.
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

/// Whether a catalogue entry is its provider's fast tier.
#[must_use]
pub fn is_fast(model: &ModelEntry) -> bool {
    is_fast_tier(&model.id, model.label.as_deref().unwrap_or_default())
}

/// The numbers in a model id, most significant first (`glm-5.3-flash` is `[5, 3]`).
fn version_key(id: &str) -> Vec<f64> {
    id.split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect()
}

fn newest_first(a: &ModelEntry, b: &ModelEntry) -> Ordering {
    let at = |m: &ModelEntry| m.released_at.as_deref().and_then(iso_ms).unwrap_or(0.0);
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

/// Newest first: a release date when there is one, else the id's own version numbers; a plain
/// id sorts ahead of a suffixed one of the same version so `latest` means the base model
/// rather than its flash variant.
pub fn order(models: &mut [ModelEntry]) {
    models.sort_by(newest_first);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, released: Option<&str>) -> ModelEntry {
        ModelEntry {
            released_at: released.map(str::to_owned),
            ..entry(id, None)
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
        order(&mut models);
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
        assert!(is_fast_tier("model mini", ""));
        assert!(
            !is_fast_tier("minimal-model", ""),
            "a word inside a word is not the tier"
        );
        assert!(!is_fast_tier("glm-5.3", ""));
        assert!(!is_fast_tier("flashy", ""));
    }

    #[test]
    fn a_model_id_keys_the_context_tables_without_its_1m_suffix() {
        assert_eq!(context_key(" GLM-5.4[1m] "), "glm-5.4");
    }
}
