//! The browsers that were let in. Each is known by its public key, whose other half it cannot give away.

use serde::{Deserialize, Serialize};

use super::entries::{Entries, Kind};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// One that was not seen for so long is let in anew.
const UNSEEN_MS: i64 = 90 * DAY_MS;
/// One on a computer that is not its person's goes after this at the latest.
const FOREIGN_MS: i64 = 12 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Browser {
    /// What it says that it is.
    pub called: String,
    pub since_ms: i64,
    /// When it was here last, to a day.
    pub seen_ms: i64,
    /// Until when it is in at most.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<i64>,
}

impl Browser {
    #[must_use]
    pub fn new(called: String, is_foreign: bool, now_ms: i64) -> Self {
        Self {
            called,
            since_ms: now_ms,
            seen_ms: now_ms,
            until_ms: is_foreign.then_some(now_ms + FOREIGN_MS),
        }
    }

    fn is_in(&self, now_ms: i64) -> bool {
        let is_seen = now_ms < self.seen_ms + UNSEEN_MS;
        is_seen && self.until_ms.is_none_or(|until| now_ms < until)
    }

    /// The same as it is seen now, where that is a day later than it was.
    #[must_use]
    pub fn seen(&self, now_ms: i64) -> Option<Self> {
        (now_ms >= self.seen_ms + DAY_MS).then(|| Self {
            seen_ms: now_ms,
            ..self.clone()
        })
    }
}

impl Entries {
    /// The browsers that are in at `now_ms`, by their keys.
    #[must_use]
    pub fn browsers(&self, now_ms: i64) -> Vec<(String, Browser)> {
        let all = self.all::<Browser>(Kind::Browser);
        let are_in = all.filter(|(_, browser)| browser.is_in(now_ms));
        are_in
            .map(|(key, browser)| (key.to_owned(), browser))
            .collect()
    }

    /// The one with the key `key`, if it is in.
    #[must_use]
    pub fn browser(&self, key: &str, now_ms: i64) -> Option<Browser> {
        let browser: Browser = self.get(&Kind::Browser.of(key))?;
        browser.is_in(now_ms).then_some(browser)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_is_in_until_it_is_removed_unseen_for_long_or_was_a_foreign_one() {
        let mut entries = Entries::default();
        let mut put = |name: &str, browser: Option<Browser>| {
            let value = browser.map(|browser| serde_json::to_value(browser).unwrap());
            entries.put(Kind::Browser.of(name), value, "m", 1);
            entries.clone()
        };
        put("own", Some(Browser::new("Safari".into(), false, 0)));
        put("hotel", Some(Browser::new("Chrome".into(), true, 0)));
        let all = put("gone", None);
        let names = |at: i64| -> Vec<String> {
            all.browsers(at).into_iter().map(|(name, _)| name).collect()
        };
        assert_eq!(names(FOREIGN_MS - 1), ["hotel", "own"]);
        assert_eq!(names(FOREIGN_MS), ["own"]);
        assert!(all.browser("own", UNSEEN_MS - 1).is_some());
        assert_eq!(all.browser("own", UNSEEN_MS), None);
        let own = all.browser("own", 5).unwrap();
        assert_eq!(own.seen(DAY_MS - 1), None);
        assert_eq!(own.seen(DAY_MS).unwrap().seen_ms, DAY_MS);
    }
}
