//! A question about the code. A small model searches and names the places, and code quotes their
//! lines, so whoever asked pays for what it has to see and not for the search. The small model's
//! own words never stand for the code: only its line numbers are used.

use std::time::Duration;

use serde_json::Value;

use super::Cx;
use super::places::{self, Found};
use super::search::{Question, looked_for};
use crate::model::tiers::Tier;
use crate::session::block::Block;

/// When it is given up.
const LIMIT: Duration = Duration::from_secs(240);
/// Who searches: the smallest tier finds the places nearly as well as a large one, for a tenth.
pub(super) const TIER: Tier = Tier::T4;
/// What the ledger says that it is for.
const WHY: &str = "question";

const SYSTEM: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/prompt/question.md"
));

/// The places that answer `op`, and their lines, `room` bytes at most.
pub(super) async fn answered(op: &Value, room: usize, cx: &Cx) -> Result<Vec<Block>, String> {
    let question = Question {
        words: asked(op)?,
        system: SYSTEM,
        tier: TIER,
        why: WHY,
    };
    let found = tokio::time::timeout(LIMIT, looked_for(question, Found::read, cx)).await;
    let late = |_| Err(format!("it took longer than {} s", LIMIT.as_secs()));
    let found = found.unwrap_or_else(late).map_err(|why| unanswered(&why))?;
    Ok(places::quoted(found, room, cx).await)
}

/// What the small model is asked.
fn asked(op: &Value) -> Result<String, String> {
    let word = |key: &str| op.pointer(key).and_then(Value::as_str).map(str::trim);
    let asked = word("/ask/question").filter(|words| !words.is_empty());
    let asked = asked.ok_or("`ask` is a question in words.")?;
    Ok(match word("/ask/in") {
        None | Some("" | ".") => asked.to_owned(),
        Some(place) => format!("{asked}\n\nLook in {place}."),
    })
}

fn unanswered(why: &str) -> String {
    format!(
        "The question got no answer: {}. Search for it yourself with `find` and `read`.",
        why.trim_end_matches('.')
    )
}
