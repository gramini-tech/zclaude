//! Google's model list (`GET /v1beta/models`, the key in `x-goog-api-key`), each entry tiered
//! from the built-in table, its context and output limits read from `inputTokenLimit` and
//! `outputTokenLimit`. Only models that take `generateContent` are listed (embedding and
//! image-only models are not for this driver).

use serde_json::Value;

use super::KEY_HEADER;
use crate::providers::catalog::{entry, get_json, order};
use crate::providers::{Credential, ModelEntry};

/// A listing is read page by page, up to this many pages.
const MAX_PAGES: usize = 10;

/// The models of one `models.list` page.
#[must_use]
pub fn parse(listing: &Value) -> Vec<ModelEntry> {
    listing
        .get("models")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|model| {
            model
                .get("supportedGenerationMethods")
                .and_then(Value::as_array)
                .is_none_or(|methods| methods.iter().any(|m| m == "generateContent"))
        })
        .filter_map(|model| {
            let id = model
                .get("name")
                .and_then(Value::as_str)?
                .trim_start_matches("models/");
            if id.is_empty() {
                return None;
            }
            let label = model
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|l| !l.is_empty())
                .map(str::to_owned);
            Some(ModelEntry {
                context_window: model.get("inputTokenLimit").and_then(Value::as_u64),
                max_output: model.get("outputTokenLimit").and_then(Value::as_u64),
                ..entry(id, label)
            })
        })
        .collect()
}

/// Every model the key can use, newest first.
///
/// # Errors
///
/// No key, the call failed, or the list held nothing usable.
pub fn list(base: &str, credential: &Credential) -> Result<Vec<ModelEntry>, String> {
    let Credential::Secret(key) = credential else {
        return Err("no Google key is stored".to_owned());
    };
    let base = base.trim_end_matches('/');
    let mut models = Vec::new();
    let mut page: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut url = format!("{base}/v1beta/models?pageSize=1000");
        if let Some(token) = &page {
            url.push_str("&pageToken=");
            url.push_str(
                &url::form_urlencoded::byte_serialize(token.as_bytes()).collect::<String>(),
            );
        }
        let listing = get_json(&url, &[(KEY_HEADER, key.clone())])?;
        models.extend(parse(&listing));
        page = listing
            .get("nextPageToken")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_owned);
        if page.is_none() {
            break;
        }
    }
    if models.is_empty() {
        return Err("the models endpoint returned nothing usable".to_owned());
    }
    order(&mut models);
    Ok(models)
}
