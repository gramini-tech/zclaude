//! Whether the person is at a screen, and since when not. A sign is a key or a click on a surface,
//! or words to a session, wherever they were typed. Each machine tells the others of the last one
//! that it has seen.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::link::{HERE, Links};
use crate::model::api::{ApiError, Reply};
use crate::model::time::now_ms;

/// The row of the news.
const YOU: &str = "you";
/// A sign so soon after the last one says nothing new.
const EVERY_MS: i64 = 30_000;
/// Longer than the name of any surface.
const AT_MAX: usize = 32;

/// The last sign of the person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::link) struct Sign {
    pub ms: i64,
    /// The surface.
    pub at: String,
}

impl Sign {
    fn is_news(&self, said: Option<&Self>) -> bool {
        said.is_none_or(|said| self.ms >= said.ms.saturating_add(EVERY_MS))
    }
}

impl Links {
    fn seen_here(&self) -> Option<Sign> {
        let me = self.me().unwrap_or_else(|| HERE.to_owned());
        serde_json::from_value(self.news.one(&me, YOU)?).ok()
    }

    /// The person showed a sign on this machine.
    pub(super) fn sees_you(&self, at: &str, ms: i64) {
        let at = at.chars().take(AT_MAX).collect();
        let sign = Sign { ms, at };
        if sign.is_news(self.seen_here().as_ref()) {
            self.news.say(YOU, Some(&json!(sign)));
        }
    }

    /// The last sign, on any machine.
    pub(in crate::link) fn you(&self) -> Option<Sign> {
        let others = self.news.of_others(YOU).into_iter();
        let others = others.filter_map(|(_, sign)| serde_json::from_value(sign).ok());
        others.chain(self.seen_here()).max_by_key(|sign| sign.ms)
    }

    /// `POST inbox/here {at}`, from a surface.
    pub(super) fn is_here(&self, body: &Value) -> Reply {
        let at = body.get("at").and_then(Value::as_str).unwrap_or_default();
        if at.is_empty() {
            return Err(ApiError::invalid("Say where, as `at`."));
        }
        self.sees_you(at, now_ms());
        Ok(json!({ "you": self.you() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_is_told_when_the_last_one_is_old_and_never_goes_back() {
        let sign = |ms| Sign {
            ms,
            at: "console".to_owned(),
        };
        let said = sign(100_000);
        assert!(sign(1).is_news(None));
        assert!(!sign(100_001).is_news(Some(&said)));
        assert!(!sign(1).is_news(Some(&said)), "words read late from a log");
        assert!(sign(130_000).is_news(Some(&said)));
    }
}
