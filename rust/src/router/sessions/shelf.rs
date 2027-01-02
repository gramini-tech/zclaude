//! What every session of this machine is doing, for lists of them. A log is read once and from
//! then on only where it grew; what was read is kept in memory alone, and can be thrown away. A
//! long log that was never read is shown by its end until it has been.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use serde_json::{Value, json};

use super::now_of;
use super::served::{self, Answered, Spent};
use crate::harness::seen::Seen;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::event::{Body, Event};
use crate::session::ground::project_of;
use crate::session::log::{self, LogError, Tail};
use crate::session::options::Chosen;
use crate::session::reading::{Glance, Missed, Reading as _, live};

/// The most of a log that is read while somebody waits for the list; also the end of a longer one
/// that is shown meanwhile.
const AT_ONCE: u64 = 256 * 1024;

/// A session as far as its log was read.
#[derive(Default)]
struct Kept {
    glance: Glance,
    chosen: Chosen,
    missed: Missed,
    /// Events read, and the bytes they take.
    seq: u64,
    at: u64,
}

impl Kept {
    fn take(&mut self, home: &Home, mut new: Vec<Event>) {
        let first = || match &new.first()?.body {
            Body::Opened(opened) => Some(opened.clone()),
            _ => None,
        };
        if let Some(opened) = self.glance.opened().cloned().or_else(first) {
            let mut seen = Seen::of(opened, home.clone(), Env::process());
            new = new.into_iter().map(|event| seen.event(event)).collect();
        }
        for event in live(&new) {
            self.glance.take(event);
            self.chosen.take(event);
            self.missed.take(event);
        }
    }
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
    kept.take(home, new);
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
fn row(home: &Home, dir: &Path, served: &HashMap<String, Answered>) -> Option<(u64, Value, bool)> {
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
    let answered = served.get(opened.id.as_str());
    let row = json!({
        "opened": opened, "now": now, "live": is_live, "place": place,
        "project": project_of(&opened.cwd),
        "account": answered.and_then(|answered| answered.account.as_ref()),
        "takes": answered.and_then(|answered| answered.takes(home)),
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

/// The sessions that went on as one of `all`.
#[must_use]
pub fn moved<'a>(all: impl IntoIterator<Item = &'a Value>) -> BTreeSet<String> {
    let from = all
        .into_iter()
        .filter_map(|row| row.pointer("/opened/moved_from")?.as_str());
    from.map(str::to_owned).collect()
}

/// Whether the session of `row` is among the `moved`, and nothing happens in it any more.
#[must_use]
pub fn went_on(row: &Value, moved: &BTreeSet<String>) -> bool {
    let id = row.pointer("/opened/id").and_then(Value::as_str);
    id.is_some_and(|id| moved.contains(id)) && !is_at_work(row)
}

/// Whether something happens in the session of `row`, or waits for the person.
#[must_use]
pub fn is_at_work(row: &Value) -> bool {
    let state = row.pointer("/now/state").and_then(Value::as_str);
    matches!(state, Some("working" | "waiting"))
}

/// Without those that went on as another.
fn without_moved(mut all: Vec<Value>) -> Vec<Value> {
    let moved = moved(&all);
    all.retain(|row| !went_on(row, &moved));
    all
}

/// The programs that commands of the sessions here did not find since `from_ms`, each with how many
/// sessions missed it. What a container does not have says nothing of its machine.
#[must_use]
pub fn missed(home: &Home, from_ms: u64) -> BTreeMap<String, usize> {
    let shelf = SHELF.lock().unwrap_or_else(PoisonError::into_inner);
    let here = shelf.iter().filter(|(dir, kept)| {
        let works_in = kept
            .glance
            .opened()
            .and_then(|opened| opened.image.as_ref());
        dir.parent() == Some(&home.sessions()) && works_in.is_none()
    });
    let mut all = BTreeMap::new();
    for name in here.flat_map(|(_, kept)| kept.missed.since(from_ms)) {
        *all.entry(name.to_owned()).or_default() += 1;
    }
    all
}

/// Write down what each of `all` has cost, a main agent with those that it started here.
fn with_costs(home: &Home, all: &mut [Value], served: &HashMap<String, Answered>) {
    let word = |row: &Value, at: &str| row.pointer(at).and_then(Value::as_str).map(str::to_owned);
    let mut costs: HashMap<String, Spent> = HashMap::new();
    for row in all.iter() {
        let id = word(row, "/opened/id").unwrap_or_default();
        let root = word(row, "/opened/root").filter(|root| *root != id);
        let spent = served.get(&id).and_then(|answered| answered.spent(home));
        for of in spent.iter().flat_map(|_| [Some(id.clone()), root.clone()]) {
            let of = of.into_iter().zip(spent);
            of.for_each(|(of, spent)| *costs.entry(of).or_default() += spent);
        }
    }
    for row in all {
        let id = word(row, "/opened/id").unwrap_or_default();
        row["spent"] = json!(costs.get(&id));
    }
}

/// Every session of this machine, the ones active last first.
#[must_use]
pub fn list(home: &Home) -> Vec<Value> {
    let Ok(dirs) = std::fs::read_dir(home.sessions()) else {
        return Vec::new();
    };
    let dirs: Vec<PathBuf> = dirs.flatten().map(|dir| dir.path()).collect();
    let served = served::all(home);
    let mut long = Vec::new();
    let mut all = Vec::new();
    for dir in &dirs {
        if let Some((at_ms, row, is_part)) = row(home, dir, &served) {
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
    let mut all: Vec<Value> = all.into_iter().map(|(_, row)| row).collect();
    with_costs(home, &mut all, &served);
    without_moved(all)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::model::testkit::{Answer, http_server};
    use crate::providers::keyed::models;
    use crate::router::ledger;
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
    fn a_session_is_shown_with_what_it_and_its_children_cost() {
        let dir = tempfile::tempdir().unwrap();
        let (home, _writer) = opened(dir.path());
        let child: Opened = serde_json::from_value(json!({
            "format": 1, "version": "1", "id": "k", "root": "s", "parent": "s", "machine": "here",
            "cwd": "/work", "harness": "native",
        }))
        .unwrap();
        let _child = Writer::open(&home, child).unwrap();
        let prices = r#"{"groq":{"id":"groq","models":{"parrot":{
            "modalities":{"input":["text","image"]},
            "cost":{"input":1,"output":10,"cache_read":0.5}}}}}"#;
        let (base, _) = http_server(move |_| Answer::status(200, prices));
        models::refresh(&home, &format!("{base}/api.json"), 1_000.0).unwrap();
        let asked = |team: &str, model: &str| {
            let row = ledger::Row {
                at: crate::model::time::now_ms().unsigned_abs(),
                via: Some("side".into()),
                kind: Some("groq".into()),
                model: Some(model.into()),
                team: Some(team.into()),
                status: 200,
                usage: Some(ledger::Usage {
                    input: 1_000_000,
                    cache_read: 2_000_000,
                    output: 100_000,
                    ..ledger::Usage::default()
                }),
                ..ledger::Row::default()
            };
            ledger::append(home.root(), &row);
        };
        let of = |id: &str, field: &str| {
            let rows = list(&home);
            let row = rows.iter().find(|row| row["opened"]["id"] == id).unwrap();
            row[field].clone()
        };
        assert_eq!(of("s", "spent"), Value::Null, "it has asked for nothing");
        asked("k", "parrot");
        assert_eq!(of("s", "spent"), json!({"usd": 3.0, "more": false}));
        asked("s", "parrot");
        asked("s", "unheard-of");
        assert_eq!(of("s", "spent"), json!({"usd": 6.0, "more": true}));
        assert_eq!(of("k", "spent"), json!({"usd": 3.0, "more": false}));
        assert_eq!(
            (of("k", "takes"), of("s", "takes")),
            (json!(["image"]), Value::Null)
        );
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
        assert_eq!(served::account(&home, "s").as_deref(), Some("own"));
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
