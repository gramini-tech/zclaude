//! Anthropic's `/v1/models`, which accepts the OAuth bearer a subscription login carries.

use serde_json::Value;

use crate::providers::catalog::{entry, get_json, order, rows};
use crate::providers::wire::ANTHROPIC_VERSION;
use crate::providers::{Credential, ModelEntry};

const BETA_HEADER: &str = "oauth-2025-04-20";
const PAGE_LIMIT: u32 = 100;

fn positive(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
}

/// One row of the listing, or `None` for a row without an id.
fn model(row: &Value) -> Option<ModelEntry> {
    let id = row.get("id")?.as_str().filter(|i| !i.is_empty())?;
    let label = row
        .get("display_name")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_owned();
    // Token counts far below 2^52, and positive.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let count = |field: &str| positive(row.get(field)).map(|n| n as u64);
    Some(ModelEntry {
        context_window: count("max_input_tokens"),
        max_output: count("max_tokens"),
        released_at: row
            .get("created_at")
            .and_then(Value::as_str)
            .map(str::to_owned),
        ..entry(id, Some(label))
    })
}

/// Every model the login can use, newest first.
///
/// # Errors
///
/// The call failed, or the list held nothing usable.
pub fn list(url: &str, credential: &Credential) -> Result<Vec<ModelEntry>, String> {
    let Credential::Secret(token) = credential else {
        return Err("no signed-in account has an unexpired token".into());
    };
    let headers = [
        ("Authorization", format!("Bearer {token}")),
        ("anthropic-beta", BETA_HEADER.to_owned()),
        ("anthropic-version", ANTHROPIC_VERSION.to_owned()),
    ];
    let listing = get_json(&format!("{url}?limit={PAGE_LIMIT}"), &headers)?;
    let mut models: Vec<ModelEntry> = rows(&listing).iter().filter_map(model).collect();
    if models.is_empty() {
        return Err("the models endpoint returned nothing usable".into());
    }
    order(&mut models);
    Ok(models)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn reads_a_row_and_drops_one_without_an_id() {
        let row = json!({"id": "m-1", "display_name": "M One", "max_input_tokens": 1000, "max_tokens": 0, "created_at": "2026-01-01T00:00:00Z"});
        let parsed = model(&row).unwrap();
        assert_eq!(parsed.label.as_deref(), Some("M One"));
        assert_eq!(parsed.context_window, Some(1000));
        assert_eq!(parsed.max_output, None, "a zero is nobody saying");
        assert!(model(&json!({"display_name": "x"})).is_none());
    }
}
