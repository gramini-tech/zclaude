//! Events that a line of text tells, in words.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::session::block::Block;
use crate::session::event::{Body, Touched, WakeResult};

/// An event that is told in one line.
pub(super) fn plain(body: &Body) -> Option<String> {
    Some(match body {
        Body::Noted { text, .. } => format!("noted: {text}"),
        Body::Rang { text, files } => {
            let lines = std::iter::once(format!("to your phone: {text}"));
            let all: Vec<String> = lines.chain(files.iter().map(Block::say)).collect();
            all.join("\n")
        }
        Body::Later(later) => format!("will wake: {}", later.prompt),
        Body::Woke { result, .. } => format!("woke: {}", woken(*result)?),
        Body::Set { values } => set(values),
        _ => return None,
    })
}

/// `None` where a wake found nothing, which nobody needs to read.
const fn woken(result: WakeResult) -> Option<&'static str> {
    match result {
        WakeResult::Nothing => None,
        WakeResult::Dropped => Some("called off"),
        WakeResult::Progress => Some("progress"),
        WakeResult::Done => Some("done"),
        WakeResult::Blocked => Some("blocked"),
        WakeResult::NeedsYou => Some("needs you"),
    }
}

fn set(values: &BTreeMap<String, Value>) -> String {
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
