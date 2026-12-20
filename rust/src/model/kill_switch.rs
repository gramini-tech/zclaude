//! The kill switch: while `<home>/off` exists, every `claude` start passes
//! zclaude by (the shims test it with `[ -e ]`, no Node). Its content records
//! what `off` turned off so `on` can put it back; a hand-made empty file means
//! nothing to restore (kill-switch.js, formats spec 2.12).

use serde_json::{Value, json};

use crate::model::paths::Home;
use crate::model::store::{self, Read};

/// What `zclaude off` recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffRecord {
    pub at: String,
    /// Whether routing was on, so `on` turns it back on.
    pub routing: bool,
    /// The Anthropic mode routing was in (`sticky` or `balanced`).
    pub anthropic: String,
    /// Whether the claude shims were installed.
    pub shims: bool,
}

/// Whether zclaude is switched off.
#[must_use]
pub fn is_off(home: &Home) -> bool {
    home.off_marker().exists()
}

/// The record `off` wrote, or `None` when on, or off by a hand-made marker.
#[must_use]
pub fn off_record(home: &Home) -> Option<OffRecord> {
    let Read::Json(value) = store::read_json(&home.off_marker()) else {
        return None;
    };
    let text = |f: &str| value.get(f).and_then(Value::as_str).map(str::to_owned);
    Some(OffRecord {
        at: text("at")?,
        routing: value.get("routing") == Some(&Value::Bool(true)),
        anthropic: text("anthropic").unwrap_or_else(|| "sticky".into()),
        shims: value.get("shims") == Some(&Value::Bool(true)),
    })
}

/// Write the marker (first, before anything else `off` does: from this write
/// on, a shim still on disk passes through). A second `off` keeps the first record.
pub fn write_off(home: &Home, record: &OffRecord) -> std::io::Result<()> {
    let keep = off_record(home);
    let record = keep.as_ref().unwrap_or(record);
    let value = json!({ "at": record.at, "routing": record.routing, "anthropic": record.anthropic, "shims": record.shims });
    store::write_json_atomic(&home.off_marker(), &value, 0o600)
}

/// Remove the marker (the last step of `on`).
pub fn clear_off(home: &Home) -> std::io::Result<()> {
    match std::fs::remove_file(home.off_marker()) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_once_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        assert!(!is_off(&home));
        let first = OffRecord {
            at: "2026-12-20T10:00:00.000Z".into(),
            routing: true,
            anthropic: "sticky".into(),
            shims: true,
        };
        write_off(&home, &first).unwrap();
        assert!(is_off(&home));
        let later = OffRecord {
            routing: false,
            ..first.clone()
        };
        write_off(&home, &later).unwrap();
        assert_eq!(
            off_record(&home),
            Some(first),
            "a second off keeps the first record"
        );
        assert_eq!(
            std::fs::read_to_string(home.off_marker()).unwrap(),
            "{\n  \"at\": \"2026-12-20T10:00:00.000Z\",\n  \"routing\": true,\n  \"anthropic\": \"sticky\",\n  \"shims\": true\n}\n"
        );
        clear_off(&home).unwrap();
        assert!(!is_off(&home));
        clear_off(&home).unwrap();
    }

    #[test]
    fn treats_a_hand_made_empty_marker_as_off_with_nothing_to_restore() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(home.off_marker(), "").unwrap();
        assert!(is_off(&home));
        assert_eq!(off_record(&home), None);
    }
}
