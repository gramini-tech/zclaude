//! A question about the code. A small model searches and names the places, and code quotes their
//! lines, so whoever asked pays for what it has to see and not for the search. The small model's
//! own words never stand for the code: only its line numbers are used.

use std::time::Duration;

use serde_json::Value;

use super::Cx;
use super::places::{self, Found};
use super::search::Search;
use crate::session::block::Block;

/// When it is given up.
const LIMIT: Duration = Duration::from_secs(240);

/// The places that answer `op`, and their lines, `room` bytes at most.
pub(super) async fn answered(op: &Value, room: usize, cx: &Cx) -> Result<Vec<Block>, String> {
    let asked = asked(op)?;
    let found = tokio::time::timeout(LIMIT, looked_for(asked, cx)).await;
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

/// Have the small model look until it answers.
async fn looked_for(asked: String, cx: &Cx) -> Result<Found, String> {
    let mut search = Search::begun(asked, cx).await?;
    loop {
        if let Some(found) = search.step().await? {
            return Ok(found);
        }
    }
}
