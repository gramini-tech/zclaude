//! Z.ai's model list, which answers with ids only, and the page where Z.ai publishes each
//! model's context window (a markdown table with a Context column: `1M`, `200K`).

use std::collections::BTreeMap;

use crate::providers::catalog::{context_key, entry, get_json, get_text, order, rows};
use crate::providers::{Credential, ModelEntry};
use serde_json::Value;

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
pub fn parse_published_contexts(markdown: &str) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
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

/// The context windows Z.ai publishes at `docs_url`.
///
/// # Errors
///
/// The page could not be read.
pub fn published_contexts(docs_url: &str) -> Result<BTreeMap<String, u64>, String> {
    get_text(docs_url).map(|text| parse_published_contexts(&text))
}

/// Every model the key can use, newest first.
///
/// # Errors
///
/// The call failed, or the list held nothing usable.
pub fn list(url: &str, credential: &Credential) -> Result<Vec<ModelEntry>, String> {
    let Credential::Secret(key) = credential else {
        return Err("no Z.ai key is stored".into());
    };
    let listing = get_json(url, &[("Authorization", format!("Bearer {key}"))])?;
    let mut models: Vec<ModelEntry> = rows(&listing)
        .iter()
        .filter_map(|r| {
            r.get("id")
                .and_then(Value::as_str)
                .filter(|i| !i.is_empty())
        })
        .map(|id| entry(id, Some(id.to_owned())))
        .collect();
    if models.is_empty() {
        return Err("the models endpoint returned nothing usable".into());
    }
    order(&mut models);
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}
