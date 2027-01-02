//! The ledger: one row per answered request, in one file a day (UTC, by when the request
//! started) under `<home>/router/ledger/`. What was used is read from here and nowhere else:
//! `cdeck stats`, the router's status and log, the ranking, the house and VS Code.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// How long a day is kept.
pub const DAYS_KEPT: u64 = 90;
const DAY_MS: u64 = 24 * 3600 * 1000;
/// Read from the end of a file at a time.
const CHUNK: u64 = 256 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_creation: u64,
    /// How many of those are kept for an hour, which costs more than five minutes.
    pub cache_hour: u64,
}

impl Usage {
    /// The counts as a row holds them; an hour's share only where there is one.
    fn to_value(&self) -> Value {
        let hour = (self.cache_hour > 0).then_some(("cacheHour", self.cache_hour));
        let counts = [
            ("input", self.input),
            ("output", self.output),
            ("cacheRead", self.cache_read),
            ("cacheCreation", self.cache_creation),
        ];
        counts
            .into_iter()
            .chain(hour)
            .map(|(name, count)| (name.to_owned(), Value::from(count)))
            .collect()
    }
}

/// One row, the fields Node keeps, in its order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent flags, each a field of Node's JSON
pub struct Row {
    /// When the request started, epoch ms.
    pub at: u64,
    /// The tier the request was routed as (`T1` to `T5`).
    pub tier: String,
    /// The table's target name.
    pub target: Option<String>,
    /// Who answered: `own login`, a profile, a Z.ai profile, an endpoint.
    pub via: Option<String>,
    pub kind: Option<String>,
    pub session: Option<String>,
    pub account: Option<String>,
    pub attempts: u64,
    pub model: Option<String>,
    pub status: u16,
    pub ms: u64,
    pub usage: Option<Usage>,
    pub error: Option<String>,
    pub moved: bool,
    pub cross_org: bool,
    pub dropped: u64,
    pub command_check: bool,
    pub unchecked: bool,
    /// A subagent's request: its type, as the main agent's Agent call named it.
    pub agent: Option<String>,
    /// The role that type works in (roles.json's map).
    pub role: Option<String>,
    /// The id a session's log knows this request by.
    pub request: Option<String>,
    /// The session that asked: on the deck, the team.
    pub team: Option<String>,
    /// What it was for, where it was no turn of the session's own.
    pub why: Option<String>,
}

impl Row {
    #[must_use]
    pub fn to_value(&self) -> Value {
        let text = |v: &Option<String>| v.clone().map_or(Value::Null, Value::from);
        let mut out = Map::new();
        out.insert("at".into(), self.at.into());
        out.insert("tier".into(), self.tier.clone().into());
        out.insert("target".into(), text(&self.target));
        out.insert("via".into(), text(&self.via));
        out.insert("kind".into(), text(&self.kind));
        out.insert("session".into(), text(&self.session));
        out.insert("account".into(), text(&self.account));
        out.insert("attempts".into(), self.attempts.into());
        out.insert("model".into(), text(&self.model));
        out.insert("status".into(), self.status.into());
        out.insert("ms".into(), self.ms.into());
        out.insert(
            "usage".into(),
            self.usage.as_ref().map_or(Value::Null, Usage::to_value),
        );
        out.insert("error".into(), text(&self.error));
        // Node's moveMarks: kept only where set.
        if self.moved {
            out.insert("moved".into(), true.into());
        }
        if self.cross_org {
            out.insert("crossOrg".into(), true.into());
        }
        if self.dropped > 0 {
            out.insert("dropped".into(), self.dropped.into());
        }
        if self.command_check {
            out.insert("commandCheck".into(), true.into());
        }
        if self.unchecked {
            out.insert("unchecked".into(), true.into());
        }
        // Rust's marks, after Node's fields and only where set, so a main agent's row is Node's.
        if let Some(agent) = &self.agent {
            out.insert("agent".into(), agent.clone().into());
        }
        if let Some(role) = &self.role {
            out.insert("role".into(), role.clone().into());
        }
        if let Some(request) = &self.request {
            out.insert("request".into(), request.clone().into());
        }
        if let Some(team) = &self.team {
            out.insert("team".into(), team.clone().into());
        }
        if let Some(why) = &self.why {
            out.insert("why".into(), why.clone().into());
        }
        Value::Object(out)
    }

    /// The line Node appends: compact JSON and a newline.
    #[must_use]
    pub fn line(&self) -> String {
        let mut line = self.to_value().to_string();
        line.push('\n');
        line
    }
}

/// Node's `errorSummary`: `<type>: <message, first 280>` from an error body,
/// else the text's first 300 characters (UTF-16 units in Node; characters here).
#[must_use]
pub fn error_summary(text: &str) -> Option<String> {
    if let Ok(body) = serde_json::from_str::<Value>(text)
        && let Some(message) = body
            .pointer("/error/message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
    {
        let kind = body
            .pointer("/error/type")
            .and_then(Value::as_str)
            .unwrap_or("error");
        let cut: String = message.chars().take(280).collect();
        return Some(format!("{kind}: {cut}"));
    }
    let cut: String = text.chars().take(300).collect();
    (!cut.is_empty()).then_some(cut)
}

#[must_use]
pub fn folder(home: &Path) -> PathBuf {
    home.join("router").join("ledger")
}

/// The name of the day that this instant is in.
fn day_of(at_ms: u64) -> String {
    let at = i64::try_from(at_ms).ok();
    at.and_then(chrono::DateTime::from_timestamp_millis)
        .unwrap_or_default()
        .format("%Y-%m-%d")
        .to_string()
}

/// The file of the day that this instant is in.
#[must_use]
pub fn path_of(home: &Path, at_ms: u64) -> PathBuf {
    folder(home).join(day_of(at_ms) + ".jsonl")
}

/// The files there are, the oldest day first.
fn days(home: &Path) -> Vec<PathBuf> {
    let there = std::fs::read_dir(folder(home));
    let mut all: Vec<PathBuf> = there
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|end| end == "jsonl"))
        .collect();
    all.sort();
    all
}

/// Append one line. Never fails the request it describes: errors are logged and dropped.
pub fn append(home: &Path, row: &Row) {
    let path = path_of(home, row.at);
    let result = (|| -> std::io::Result<()> {
        let is_new = !path.exists();
        if is_new {
            make_private_dir(&folder(home))?;
        }
        // One write call per line, so concurrent routers interleave whole lines.
        open_append(&path)?.write_all(row.line().as_bytes())?;
        if is_new {
            forget_before(home, row.at.saturating_sub(DAYS_KEPT * DAY_MS))?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        tracing::debug!(%error, "ledger entry not written");
    }
}

/// Remove the days that ended before this instant.
fn forget_before(home: &Path, at_ms: u64) -> std::io::Result<()> {
    let first = path_of(home, at_ms);
    for day in days(home).into_iter().take_while(|day| *day < first) {
        std::fs::remove_file(day)?;
    }
    Ok(())
}

/// What `via` says where a session's own login answered.
pub const OWN_LOGIN: &str = "own login";

/// Reads the rows from a time on, and on the next call only what came since.
#[derive(Debug, Default)]
pub struct Follower {
    /// How far each file was read.
    read: BTreeMap<PathBuf, u64>,
}

impl Follower {
    /// The rows since `since_ms`, oldest day first. Only a line that is `wanted` is parsed.
    pub fn rows(
        &mut self,
        home: &Path,
        since_ms: u64,
        wanted: impl Fn(&str) -> bool,
    ) -> Vec<Value> {
        let mut rows = Vec::new();
        self.each(home, since_ms, wanted, |row| rows.push(row.clone()));
        rows
    }

    /// The same, one after another and none of them kept.
    pub fn each(
        &mut self,
        home: &Path,
        since_ms: u64,
        wanted: impl Fn(&str) -> bool,
        mut take: impl FnMut(&Value),
    ) {
        let first = path_of(home, since_ms);
        for day in days(home).into_iter().filter(|day| *day >= first) {
            let from = self.read.entry(day.clone()).or_default();
            let text = match text_from(&day, *from) {
                Ok(text) => text,
                Err(error) => {
                    tracing::debug!(%error, "a day of the ledger could not be read");
                    continue;
                }
            };
            // A line that is being written is left for the next time.
            let whole = text.rfind('\n').and_then(|end| text.get(..=end));
            let whole = whole.unwrap_or_default();
            *from += u64::try_from(whole.len()).unwrap_or(u64::MAX);
            let rows = whole.lines().filter(|line| wanted(line));
            rows.filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|row| at_of(row) >= since_ms)
                .for_each(|row| take(&row));
        }
    }
}

fn text_from(path: &Path, from: u64) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(from))?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// When a row's request started.
#[must_use]
pub fn at_of(row: &Value) -> u64 {
    row.get("at").and_then(Value::as_u64).unwrap_or(0)
}

/// The rows since `since_ms`, oldest day first. Only a line that is `wanted` is parsed.
#[must_use]
pub fn since(home: &Path, since_ms: u64, wanted: impl Fn(&str) -> bool) -> Vec<Value> {
    Follower::default().rows(home, since_ms, wanted)
}

/// Weighted tokens of a row: input 1, cache read 0.1, cache write 1.25 for five minutes and 2 for
/// an hour, output 5.
#[must_use]
pub fn weighted(row: &Value) -> u64 {
    let n = |key: &str| {
        let count = row.get("usage").and_then(|usage| usage.get(key));
        count.and_then(Value::as_u64).unwrap_or(0)
    };
    let hour = n("cacheHour");
    let short = n("cacheCreation").saturating_sub(hour);
    n("input") + n("cacheRead") / 10 + short * 5 / 4 + hour * 2 + n("output") * 5
}

/// The session a row's request came from.
#[must_use]
pub fn team_of(row: &Value) -> Option<&str> {
    row.get("team").and_then(Value::as_str)
}

/// What these sessions used since then, in weighted tokens.
#[must_use]
pub fn used(home: &Path, since_ms: u64, teams: &BTreeSet<&str>) -> u64 {
    since(home, since_ms, |line| line.contains("\"team\""))
        .iter()
        .filter(|row| team_of(row).is_some_and(|team| teams.contains(team)))
        .map(weighted)
        .sum()
}

/// Every kept row, the last written first, read from the end as far as it is asked for.
pub fn newest_first(home: &Path) -> impl Iterator<Item = Value> {
    days(home)
        .into_iter()
        .rev()
        .flat_map(|day| Backwards::of(&day))
        .filter_map(|line| serde_json::from_slice(&line).ok())
}

/// The lines of a file, the last first.
struct Backwards {
    file: Option<File>,
    /// Bytes before the ones that were read.
    left: u64,
    /// The start of what was read: the end of a line whose beginning was not.
    cut: Vec<u8>,
    lines: Vec<Vec<u8>>,
}

impl Backwards {
    fn of(path: &Path) -> Self {
        let file = File::open(path).ok();
        let size = file.as_ref().and_then(|file| file.metadata().ok());
        Self {
            file,
            left: size.map_or(0, |of| of.len()),
            cut: Vec::new(),
            lines: Vec::new(),
        }
    }

    /// Read the piece before; `None` when there is none.
    fn step(&mut self) -> Option<()> {
        let take = self.left.min(CHUNK);
        if take == 0 {
            return None;
        }
        self.left -= take;
        let file = self.file.as_mut()?;
        file.seek(SeekFrom::Start(self.left)).ok()?;
        let mut piece = Vec::new();
        file.take(take).read_to_end(&mut piece).ok()?;
        piece.append(&mut self.cut);
        let mut lines: Vec<Vec<u8>> = piece.split(|b| *b == b'\n').map(<[u8]>::to_vec).collect();
        if self.left > 0 && !lines.is_empty() {
            self.cut = lines.remove(0);
        }
        self.lines = lines;
        Some(())
    }
}

impl Iterator for Backwards {
    type Item = Vec<u8>;
    fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            match self.lines.pop() {
                Some(line) if line.is_empty() => {}
                Some(line) => return Some(line),
                None => self.step()?,
            }
        }
    }
}

#[cfg(unix)]
pub(crate) fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    match std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
    {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

#[cfg(not(unix))]
pub(crate) fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
pub(crate) fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
pub(crate) fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOON: u64 = 1_798_200_000_000;

    fn row(at: u64) -> Row {
        Row {
            at,
            ..Row::default()
        }
    }

    fn ats(rows: impl IntoIterator<Item = Value>) -> Vec<u64> {
        rows.into_iter().map(|row| at_of(&row)).collect()
    }

    #[test]
    fn a_day_has_its_file_and_goes_after_ninety() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        for day in [0, 1, 1, 89] {
            append(home, &row(NOON + day * DAY_MS));
        }
        assert_eq!(days(home).len(), 3);
        append(home, &row(NOON + 91 * DAY_MS));
        assert_eq!(
            ats(since(home, 0, |_| true)),
            [1, 1, 89, 91].map(|day| NOON + day * DAY_MS),
        );
    }

    #[test]
    fn a_follower_reads_each_row_once_and_leaves_a_line_that_is_being_written() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut follower = Follower::default();
        append(home, &row(NOON - DAY_MS));
        append(home, &row(NOON));
        assert_eq!(ats(follower.rows(home, NOON, |_| true)), [NOON]);
        assert_eq!(ats(follower.rows(home, NOON, |_| true)), [0; 0]);
        let path = path_of(home, NOON);
        let half = |text: &str| {
            let mut file = open_append(&path).unwrap();
            file.write_all(text.as_bytes()).unwrap();
        };
        append(home, &row(NOON));
        half(&format!("{{\"at\":{}", NOON + 1));
        assert_eq!(ats(follower.rows(home, NOON, |_| true)), [NOON]);
        assert_eq!(ats(follower.rows(home, NOON, |_| true)), [0; 0]);
        half(",\"moved\":true}\ntorn\n");
        append(home, &row(NOON + 2));
        let marked = follower.rows(home, NOON, |line| line.contains("moved"));
        assert_eq!(ats(marked), [NOON + 1]);
    }

    #[test]
    fn what_a_session_used_is_weighted_and_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        for (at, team) in [(5, "a"), (15, "a"), (15, "other")] {
            let usage = Usage {
                input: 1000,
                output: 200,
                cache_read: 10_000,
                cache_creation: 800,
                cache_hour: 400,
            };
            let (usage, team) = (Some(usage), Some(team.to_owned()));
            let at = NOON + at;
            append(
                home,
                &Row {
                    usage,
                    team,
                    ..row(at)
                },
            );
        }
        append(home, &row(NOON + 20));
        let used = |since, teams: &[&str]| used(home, since, &teams.iter().copied().collect());
        assert_eq!(used(NOON + 10, &["a"]), 4300);
        assert_eq!(used(0, &["a", "other"]), 12_900);
    }

    #[test]
    fn the_newest_come_first_over_days_and_pieces() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert_eq!(newest_first(home).count(), 0);
        let long = "x".repeat(700);
        let all: Vec<u64> = (0..2000).map(|n| NOON + n * DAY_MS / 1000).collect();
        for at in &all {
            let error = Some(long.clone());
            append(home, &Row { error, ..row(*at) });
        }
        assert!(std::fs::metadata(&days(home)[1]).unwrap().len() > 2 * CHUNK);
        let back: Vec<u64> = all.iter().rev().copied().collect();
        assert_eq!(ats(newest_first(home)), back);
    }

    #[test]
    fn a_subagents_row_carries_its_type_and_role_and_a_main_row_stays_nodes() {
        let main = Row {
            at: 1,
            tier: "T2".into(),
            status: 200,
            ..Row::default()
        };
        let line = main.line();
        assert!(!line.contains("\"role\"") && !line.contains("\"agent\""));
        let sub = Row {
            agent: Some("Explore".into()),
            role: Some("researcher".into()),
            ..main
        };
        let value = sub.to_value();
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(keys[keys.len() - 2..], ["agent", "role"]);
        assert_eq!(value["role"], "researcher");
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), &sub);
        assert_eq!(newest_first(dir.path()).next().unwrap()["agent"], "Explore");
    }
}
