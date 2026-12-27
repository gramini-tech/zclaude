//! What every session of this machine is doing, for lists of them. A log is read once and from
//! then on only where it grew; what was read is kept in memory alone, and can be thrown away. A
//! long log that was never read is shown by its end until it has been.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::{Value, json};

use super::now_of;
use crate::harness::seen::Seen;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::router::ledger::{self, Follower};
use crate::session::event::{Body, Event};
use crate::session::log::{self, LogError, Tail};
use crate::session::options::Chosen;
use crate::session::reading::{Glance, Reading as _, live};

/// The most of a log that is read while somebody waits for the list; also the end of a longer one
/// that is shown meanwhile.
const AT_ONCE: u64 = 256 * 1024;

/// A session as far as its log was read.
#[derive(Default)]
struct Kept {
    glance: Glance,
    chosen: Chosen,
    /// Events read, and the bytes they take.
    seq: u64,
    at: u64,
}

/// What was read so far, by the session's folder.
static SHELF: LazyLock<Mutex<HashMap<PathBuf, Kept>>> = LazyLock::new(Mutex::default);
/// A thread reads the long ones.
static CATCHING_UP: AtomicBool = AtomicBool::new(false);

/// Read on where `kept` stopped. A rewind takes back what was read, so all of it is read again.
fn read_on(home: &Home, dir: &Path, kept: &mut Kept) -> Result<(), LogError> {
    let mut tail = Tail::from(&dir.join(log::LOG), kept.seq, kept.at)?;
    let mut new = Vec::new();
    while let Some(event) = tail.event()? {
        new.push(event);
    }
    if new.is_empty() {
        return Ok(());
    }
    if new
        .iter()
        .any(|event| matches!(event.body, Body::Rewound { .. }))
        && kept.seq > 0
    {
        *kept = Kept::default();
        return read_on(home, dir, kept);
    }
    let opened = kept.glance.opened().cloned().or_else(|| {
        new.first().and_then(|event| match &event.body {
            Body::Opened(opened) => Some(opened.clone()),
            _ => None,
        })
    });
    if let Some(opened) = opened {
        let mut seen = Seen::of(opened, home.clone(), Env::process());
        new = new.into_iter().map(|event| seen.event(event)).collect();
    }
    for event in live(&new) {
        kept.glance.take(event);
        kept.chosen.take(event);
    }
    (kept.seq, kept.at) = (tail.seq(), tail.at());
    Ok(())
}

/// What is kept of `dir`, whose log has `size` bytes by now, read to its end; `None` when more has
/// come than is read while others wait.
fn at_hand<'a>(
    home: &Home,
    dir: &Path,
    size: u64,
    shelf: &'a mut HashMap<PathBuf, Kept>,
) -> Option<&'a Kept> {
    let known = shelf.get(dir).map_or(0, |kept| kept.at);
    if size.saturating_sub(known) > AT_ONCE {
        return None;
    }
    let kept = shelf.entry(dir.to_owned()).or_default();
    if kept.at > size {
        // Another session of the same name.
        *kept = Kept::default();
    }
    if kept.at < size
        && let Err(error) = read_on(home, dir, kept)
    {
        tracing::warn!(%error, "a session's log could not be read");
    }
    Some(kept)
}

/// What `say` makes of one session, its log read to the end however long it is.
pub fn whole<T>(
    home: &Home,
    dir: &Path,
    say: impl FnOnce(&Glance, &Chosen) -> T,
) -> Result<T, LogError> {
    let size = std::fs::metadata(dir.join(log::LOG))?.len();
    let mut shelf = SHELF.lock().unwrap_or_else(PoisonError::into_inner);
    if at_hand(home, dir, size, &mut shelf).is_none() {
        // A long one is read with the shelf open to others.
        drop(shelf);
        let mut kept = Kept::default();
        read_on(home, dir, &mut kept)?;
        shelf = SHELF.lock().unwrap_or_else(PoisonError::into_inner);
        shelf.insert(dir.to_owned(), kept);
    }
    let kept = shelf.entry(dir.to_owned()).or_default();
    Ok(say(&kept.glance, &kept.chosen))
}

/// A session's row, and whether its log is still to be read.
fn row(home: &Home, dir: &Path, accounts: &HashMap<String, String>) -> Option<(u64, Value, bool)> {
    let size = std::fs::metadata(dir.join(log::LOG)).ok()?.len();
    let mut shelf = SHELF.lock().unwrap_or_else(PoisonError::into_inner);
    let short;
    let (glance, is_part) = if let Some(kept) = at_hand(home, dir, size, &mut shelf) {
        (&kept.glance, false)
    } else {
        let (opened, tail) = log::ends(dir, AT_ONCE).ok()?;
        let first = Event {
            seq: 1,
            at_ms: 0,
            ms: None,
            body: Body::Opened(opened),
        };
        short = Glance::of(std::iter::once(&first).chain(live(&tail)));
        (&short, true)
    };
    let opened = glance.opened()?;
    // The house works for the teams and is none.
    if opened.harness == crate::house::HARNESS {
        return None;
    }
    let is_live = log::is_live(dir);
    let now = now_of(glance, dir, is_live);
    let place = log::place_of(dir);
    let account = accounts.get(opened.id.as_str());
    let row = json!({
        "opened": opened, "now": now, "live": is_live, "place": place, "account": account,
    });
    Some((now.at_ms, row, is_part))
}

/// Read the long ones to their end, one after another, off the way of whoever asks.
/// A program that asks once has no use for it, and nowhere to have it done.
fn catch_up(home: &Home, dirs: Vec<PathBuf>) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    if dirs.is_empty() || CATCHING_UP.swap(true, Ordering::SeqCst) {
        return;
    }
    let home = home.clone();
    crate::model::pool::beside(move || {
        for dir in dirs {
            let mut kept = Kept::default();
            if read_on(&home, &dir, &mut kept).is_ok() {
                SHELF
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(dir, kept);
            }
        }
        CATCHING_UP.store(false, Ordering::SeqCst);
    });
}

/// Without those that went on as another, unless something still happens in them.
fn without_moved(all: Vec<Value>) -> Vec<Value> {
    let moved: HashSet<String> = all
        .iter()
        .filter_map(|row| row.pointer("/opened/moved_from")?.as_str())
        .map(str::to_owned)
        .collect();
    let is_over = |row: &Value| {
        let id = row.pointer("/opened/id").and_then(Value::as_str);
        let state = row.pointer("/now/state").and_then(Value::as_str);
        id.is_some_and(|id| moved.contains(id)) && !matches!(state, Some("working" | "waiting"))
    };
    all.into_iter().filter(|row| !is_over(row)).collect()
}

/// Whose requests the ledger was asked for last: how far it was read, and the account of each
/// session's last answer.
#[derive(Default)]
struct Served {
    ledger: Follower,
    by: HashMap<String, String>,
}

static SERVED: LazyLock<Mutex<HashMap<PathBuf, Served>>> = LazyLock::new(Mutex::default);
/// How far back the ledger is read for it.
const LATELY_MS: u64 = 2 * 24 * 60 * 60 * 1000;

/// The account that answered each session's last request, as far as the ledger tells. The account that
/// a session was started on is no more than where the router looks first.
fn accounts(home: &Home) -> HashMap<String, String> {
    let mut all = SERVED.lock().unwrap_or_else(PoisonError::into_inner);
    let served = all.entry(home.root().to_owned()).or_default();
    let since = crate::model::time::now_ms().unsigned_abs();
    let since = since.saturating_sub(LATELY_MS);
    let rows = served
        .ledger
        .rows(home.root(), since, |line| line.contains("\"team\""));
    for row in rows {
        let word = |key: &str| row.get(key).and_then(Value::as_str);
        let is_turn =
            row.get("status").and_then(Value::as_u64) == Some(200) && word("why").is_none();
        let account = match word("via") {
            Some(ledger::OWN_LOGIN) => word("session"),
            via => via,
        };
        if let (true, Some(team), Some(account)) = (is_turn, ledger::team_of(&row), account) {
            served.by.insert(team.to_owned(), account.to_owned());
        }
    }
    served.by.clone()
}

/// The account that answered this session's last request.
#[must_use]
pub fn account(home: &Home, id: &str) -> Option<String> {
    accounts(home).remove(id)
}

/// Every session of this machine, the ones active last first.
#[must_use]
pub fn list(home: &Home) -> Vec<Value> {
    let Ok(dirs) = std::fs::read_dir(home.sessions()) else {
        return Vec::new();
    };
    let dirs: Vec<PathBuf> = dirs.flatten().map(|dir| dir.path()).collect();
    let accounts = accounts(home);
    let mut long = Vec::new();
    let mut all = Vec::new();
    for dir in &dirs {
        if let Some((at_ms, row, is_part)) = row(home, dir, &accounts) {
            all.push((at_ms, row));
            if is_part {
                long.push(dir.clone());
            }
        }
    }
    SHELF
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|dir, _| dir.parent() != Some(&home.sessions()) || dirs.contains(dir));
    catch_up(home, long);
    all.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    let all = all.into_iter().map(|(_, row)| row).collect();
    without_moved(all)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::session::block::Block;
    use crate::session::event::{Author, Opened};
    use crate::session::log::Writer;

    fn said(id: &str, text: &str) -> Body {
        Body::Said {
            id: id.into(),
            by: Author::Owner {
                at: "terminal".into(),
            },
            content: vec![Block::text(text)],
        }
    }

    fn opened(dir: &Path) -> (Home, Writer) {
        let home = Home::at(dir);
        let opened: Opened = serde_json::from_value(json!({
            "format": 1, "version": "1", "id": "s", "root": "s", "machine": "here",
            "cwd": "/work", "harness": "native",
        }))
        .unwrap();
        let writer = Writer::open(&home, opened).unwrap();
        (home, writer)
    }

    fn title(home: &Home) -> String {
        let rows = list(home);
        assert_eq!(rows.len(), 1);
        rows[0]["now"]["title"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_session_is_shown_with_the_account_that_answered_it_last() {
        let dir = tempfile::tempdir().unwrap();
        let (home, _writer) = opened(dir.path());
        assert_eq!(list(&home)[0]["account"], Value::Null, "nobody has yet");
        let answered = |via: &str, status, why: Option<&str>| {
            let row = ledger::Row {
                at: crate::model::time::now_ms().unsigned_abs(),
                via: Some(via.into()),
                session: Some("own".into()),
                team: Some("s".into()),
                why: why.map(str::to_owned),
                status,
                ..ledger::Row::default()
            };
            ledger::append(home.root(), &row);
            list(&home)[0]["account"].clone()
        };
        assert_eq!(answered("side", 200, None), "side");
        assert_eq!(
            answered("full", 429, None),
            "side",
            "a refusal is no answer"
        );
        assert_eq!(answered("judge", 200, Some("claim check")), "side");
        assert_eq!(answered(ledger::OWN_LOGIN, 200, None), "own");
        assert_eq!(account(&home, "s").as_deref(), Some("own"));
    }

    #[test]
    fn a_log_is_read_on_where_it_grew_and_again_after_a_rewind() {
        let dir = tempfile::tempdir().unwrap();
        let (home, mut writer) = opened(dir.path());
        writer.append(said("a", "first")).unwrap();
        assert_eq!(title(&home), "first");
        writer.append(said("b", "second")).unwrap();
        assert_eq!(list(&home)[0]["now"]["seq"], 3);
        writer
            .append(Body::Rewound {
                to: 2,
                touched: vec![],
                left: vec![],
            })
            .unwrap();
        writer.append(said("c", "third")).unwrap();
        assert_eq!(title(&home), "third", "what was taken back is not shown");
    }

    #[tokio::test]
    async fn a_long_log_keeps_its_title_and_shows_its_end_until_it_was_read() {
        let dir = tempfile::tempdir().unwrap();
        let (home, mut writer) = opened(dir.path());
        writer.append(said("a", "the beginning")).unwrap();
        for n in 0..40 {
            writer
                .append(said(&format!("p{n}"), &"x".repeat(10_000)))
                .unwrap();
        }
        assert!(title(&home).starts_with("xxx"), "its end, at once");
        let until = Instant::now() + Duration::from_secs(10);
        while title(&home) != "the beginning" {
            assert!(Instant::now() < until, "it was never read");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn one_session_is_read_to_its_end_at_once_however_long_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let (home, mut writer) = opened(dir.path());
        writer.append(said("a", "the beginning")).unwrap();
        for n in 0..40 {
            writer
                .append(said(&format!("p{n}"), &"x".repeat(10_000)))
                .unwrap();
        }
        let set = |mode: &str| Body::Set {
            values: [("mode".to_owned(), json!(mode))].into(),
        };
        let read = || {
            whole(&home, &home.sessions().join("s"), |glance, chosen| {
                (glance.out().title, glance.out().seq, chosen.mode.clone())
            })
            .unwrap()
        };
        assert_eq!(read(), ("the beginning".to_owned(), 42, None));
        writer.append(set("auto")).unwrap();
        assert_eq!(
            read(),
            ("the beginning".to_owned(), 43, Some("auto".to_owned())),
            "what came since is read on"
        );
    }

    #[test]
    fn a_session_that_went_on_as_another_is_left_out_unless_it_works() {
        let row = |id: &str, from: Option<&str>, state: &str| json!({"opened": {"id": id, "moved_from": from}, "now": {"state": state}});
        let all = vec![
            row("new", Some("old"), "idle"),
            row("old", Some("older"), "idle"),
            row("older", None, "working"),
            row("other", None, "idle"),
        ];
        let left = without_moved(all);
        let ids: Vec<&str> = left
            .iter()
            .filter_map(|r| r["opened"]["id"].as_str())
            .collect();
        assert_eq!(ids, ["new", "older", "other"]);
    }

    #[test]
    fn a_session_that_is_gone_leaves_the_shelf() {
        let dir = tempfile::tempdir().unwrap();
        let (home, writer) = opened(dir.path());
        assert_eq!(list(&home).len(), 1);
        drop(writer);
        std::fs::remove_dir_all(home.sessions().join("s")).unwrap();
        assert_eq!(list(&home), Vec::<Value>::new());
        let shelf = SHELF.lock().unwrap();
        assert!(!shelf.contains_key(&home.sessions().join("s")));
    }
}
