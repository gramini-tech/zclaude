//! Events that a line of text tells, in words.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::session::event::{ListChange, Touched, WakeResult};

/// A change of the list; `text` is that of its item.
pub(super) fn listed(change: &ListChange, text: &str) -> String {
    match change {
        ListChange::Add { text, .. } => format!("listed: {text}"),
        ListChange::Close { level, .. } => {
            let level = format!("{level:?}").to_lowercase();
            format!("done ({level}): {text}")
        }
        ListChange::Drop { owner_words } => format!("dropped: {text} ({owner_words})"),
    }
}

/// `None` where a wake found nothing, which nobody needs to read.
pub(super) const fn woken(result: WakeResult) -> Option<&'static str> {
    match result {
        WakeResult::Nothing => None,
        WakeResult::Dropped => Some("called off"),
        WakeResult::Progress => Some("progress"),
        WakeResult::Done => Some("done"),
        WakeResult::Blocked => Some("blocked"),
        WakeResult::NeedsYou => Some("needs you"),
    }
}

pub(super) fn set(values: &BTreeMap<String, Value>) -> String {
    let one = |(key, value): (&String, &Value)| {
        let value = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned);
        format!("{key} = {value}")
    };
    let all: Vec<String> = values.iter().map(one).collect();
    format!("set {}", all.join(", "))
}

pub(super) fn gone_back(undone: bool, touched: &[Touched], left: &[String]) -> String {
    let mut text = if undone { "undone" } else { "went back" }.to_owned();
    if !touched.is_empty() {
        let paths: Vec<&str> = touched.iter().map(|t| t.path.as_str()).collect();
        text = format!("{text}; files put back: {}", paths.join(", "));
    }
    if !left.is_empty() {
        text = format!("{text}\nleft as they are: {}", left.join("; "));
    }
    text
}
