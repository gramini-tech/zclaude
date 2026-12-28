//! What `cdeck rules` prints: how often each gate and check fired, and whether the work went by
//! it. Read from the logs, one after the other; nothing is counted anywhere else.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::Serialize;
use serde_json::Value;

use super::{FIRED, Wants, command_of, is_scratch, squeezed};
use crate::session::event::{Body, Event, RunEnd, Touched, calls};
use crate::session::ids::CallId;
use crate::session::reading::Reading;

/// A rule that has not fired for this long is listed for removal.
const UNUSED_MS: u64 = 60 * 24 * 3600 * 1000;

/// The rules that a gate or a check holds: each can fire, so each can be unused.
pub const HELD: [&str; 19] = [
    "00.1", "01.20", "01.27", "02.4", "02.19", "02.21", "03.9", "04.1", "04.5", "04.7", "04.11",
    "06.10", "08.21", "09.1", "09.2", "09.4", "09.5", "14.2", PRODUCT,
];
/// That product goes first has no number of the person's.
pub const PRODUCT: &str = "product";

/// Of one rule.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Row {
    pub fired: u32,
    pub followed: u32,
    pub overruled: u32,
    pub last_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Report {
    pub rows: BTreeMap<String, Row>,
    /// The oldest event read.
    pub since_ms: Option<u64>,
}

/// A rule that fired and is not yet judged.
#[derive(Debug, Clone)]
struct Pending {
    id: String,
    wants: Wants,
    at: Vec<String>,
}

/// Reads [`Report`]. Give it each session's events from the first on.
#[derive(Debug, Default)]
pub struct Tally {
    report: Report,
    pending: Vec<Pending>,
    commands: BTreeMap<CallId, String>,
}

impl Tally {
    /// The work is done: what waited for it is judged by what did not happen.
    fn settle(&mut self) {
        for one in std::mem::take(&mut self.pending) {
            self.judge(&one.id, one.wants == Wants::Leave);
        }
    }

    fn judge(&mut self, id: &str, followed: bool) {
        let row = self.report.rows.entry(id.to_owned()).or_default();
        if followed {
            row.followed += 1;
        } else {
            row.overruled += 1;
        }
    }

    /// A call ran: it may be what a rule asked for, or what a rule asked not to do.
    fn ran(&mut self, call: &CallId, how: &RunEnd, touched: &[Touched]) {
        let command = self.commands.remove(call);
        if matches!(how, RunEnd::Denied(_)) {
            return;
        }
        let changed: Vec<&str> = touched
            .iter()
            .map(|t| t.path.as_str())
            .filter(|p| !is_scratch(p))
            .collect();
        let mut judged = Vec::new();
        self.pending.retain(|one| {
            let touched_it = one.at.iter().any(|at| changed.contains(&at.as_str()));
            let same = command.as_ref().is_some_and(|c| one.at.contains(c));
            let done = match one.wants {
                Wants::Leave => touched_it || same,
                Wants::Change => {
                    let is_command = one.at.iter().any(|at| at.contains(' '));
                    touched_it
                        || (is_command && !changed.is_empty())
                        // A claim is answered with a command that shows it, or a change.
                        || (one.at.is_empty()
                            && (!changed.is_empty() || command.is_some() && *how == RunEnd::Ok))
                        || (same && *how == RunEnd::Ok)
                }
            };
            if done {
                judged.push((one.id.clone(), one.wants == Wants::Change));
            }
            !done
        });
        for (id, followed) in judged {
            self.judge(&id, followed);
        }
    }
}

impl Reading for Tally {
    type Out = Report;

    fn take(&mut self, event: &Event) {
        let since = self.report.since_ms.get_or_insert(event.at_ms);
        *since = (*since).min(event.at_ms);
        match &event.body {
            // Another session: nothing of the one before is waited for.
            Body::Opened(_) => {
                self.settle();
                self.commands.clear();
            }
            Body::Told { key, value, .. } => {
                let Some(id) = key.strip_prefix(FIRED) else {
                    return;
                };
                let row = self.report.rows.entry(id.to_owned()).or_default();
                row.fired += 1;
                row.last_ms = row.last_ms.max(event.at_ms);
                let at = value.get("at").and_then(Value::as_array);
                self.pending.push(Pending {
                    id: id.to_owned(),
                    wants: Wants::of(
                        value
                            .get("wants")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    ),
                    at: at
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                });
            }
            Body::Replied { parts, .. } => {
                self.commands.extend(calls(parts).filter_map(|c| {
                    Some((c.id.clone(), squeezed(command_of(&c.name, &c.input)?)))
                }));
            }
            Body::Ran {
                call, how, touched, ..
            } => self.ran(call, how, touched),
            Body::Ended { .. } => self.settle(),
            _ => {}
        }
    }

    fn out(&self) -> Report {
        self.report.clone()
    }
}

impl Report {
    /// The rules to look at again, each with why.
    #[must_use]
    pub fn to_remove(&self, now_ms: u64) -> Vec<(String, &'static str)> {
        let old = now_ms.saturating_sub(UNUSED_MS);
        // Before the logs reach back that far, silence says nothing.
        let reaches = self.since_ms.is_some_and(|since| since <= old);
        let mut out: Vec<(String, &'static str)> = self
            .rows
            .iter()
            .filter(|(_, row)| row.overruled > row.followed)
            .map(|(id, _)| (id.clone(), "overruled more often than followed"))
            .collect();
        if reaches {
            let silent = HELD.iter().filter(|id| {
                self.rows.get(**id).is_none_or(|row| row.last_ms < old)
                    && !out.iter().any(|(listed, _)| listed == *id)
            });
            let silent: Vec<&&str> = silent.collect();
            out.extend(
                silent
                    .into_iter()
                    .map(|id| ((*id).to_owned(), "not fired in 60 days")),
            );
        }
        out
    }

    /// The table of `cdeck rules`.
    #[must_use]
    pub fn say(&self, now_ms: u64) -> String {
        let mut out = String::from("rule   fired  followed  overruled\n");
        for (id, row) in &self.rows {
            let _ = writeln!(
                out,
                "{id:<6} {:>5}  {:>8}  {:>9}",
                row.fired, row.followed, row.overruled
            );
        }
        for (id, why) in self.to_remove(now_ms) {
            let _ = writeln!(out, "To remove: {id}, {why}.");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::fired;
    use super::super::testkit::Log;
    use super::*;
    use crate::session::reading::read;

    fn fire(log: &mut Log, id: &str, wants: Wants, at: &str) {
        log.push(fired(id, wants, &[at.to_owned()], ""));
    }

    #[test]
    fn a_rule_is_followed_or_overruled_by_what_happened_next() {
        let mut log = Log::new();
        // Asked to change a file, and changed.
        fire(&mut log, "04.7", Wants::Change, "tests/a.rs");
        log.edit("tests/a.rs", Some("a"), "b");
        // Asked, and the turn ended without it.
        fire(&mut log, "09.1", Wants::Change, "docs/a.md");
        log.edit("src/x.rs", None, "x");
        log.ended();
        // Asked not to run the suite again, and it was not.
        fire(&mut log, "04.5", Wants::Leave, "cargo test");
        log.shell("cargo test a", 0, "");
        log.ended();
        // And again, and it was.
        fire(&mut log, "04.5", Wants::Leave, "cargo test");
        log.shell("cargo  test", 0, "");
        log.ended();
        // A gate whose act the person let through.
        fire(&mut log, "02.4", Wants::Leave, "old.rs");
        log.edit("old.rs", Some("x"), "");
        let report = read::<Tally>(&log.events);
        let row = |id: &str| {
            let r = &report.rows[id];
            (r.fired, r.followed, r.overruled)
        };
        assert_eq!(row("04.7"), (1, 1, 0));
        assert_eq!(row("09.1"), (1, 0, 1));
        assert_eq!(row("04.5"), (2, 1, 1));
        assert_eq!(row("02.4"), (1, 0, 1));
    }

    #[test]
    fn what_is_silent_or_overruled_is_listed_only_when_the_logs_reach_back() {
        let mut log = Log::new();
        fire(&mut log, "09.1", Wants::Change, "a.md");
        log.ended();
        let report = read::<Tally>(&log.events);
        assert_eq!(
            report.to_remove(10_000),
            [("09.1".to_owned(), "overruled more often than followed")]
        );
        let later = UNUSED_MS + 100_000;
        let listed = report.to_remove(later);
        assert!(listed.contains(&("03.9".to_owned(), "not fired in 60 days")));
        assert_eq!(listed.len(), HELD.len(), "each once: {listed:?}");
        assert!(
            report
                .say(later)
                .contains("09.1       1         0          1")
        );
        assert_eq!(Report::default().to_remove(later).len(), 0);
    }
}
