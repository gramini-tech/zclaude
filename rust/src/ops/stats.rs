//! `GET stats`: what was used, what it went on and who waited, as blocks. Every number is worked
//! out here and now from the router's ledger and the sessions' logs; none is stored.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};

use crate::model::api::{ApiError, Call, Reply};
use crate::model::paths::Home;
use crate::native::opinion::tally::Report;
use crate::router::ledger::{self, at_of, team_of, weighted};
use crate::router::placing;
use crate::session::block::{Better, Block, Cell, Column, Ref, Unit};
use crate::session::event::{Author, Body, Event};
use crate::session::ids::{AskId, SessionId};
use crate::session::log;
use crate::session::reading::Reading;

mod among;
mod passed;
mod worked;

use among::among;
use passed::passed;
use worked::Worked;

const DAY_MS: u64 = 24 * 3600 * 1000;
/// Looked at when nobody says how far back.
const DAYS: u64 = 7;
/// Rows of a table that can grow without end.
const MOST: usize = 12;
/// A prefix below this costs nothing worth a word when it is read again.
const SMALL: u64 = 4096;
/// Providers keep a prefix this long, or an hour where that was asked for.
const SHORT_KEPT: u64 = 5 * 60 * 1000;
/// A question or a finished turn that waited longer than this made somebody's work stand still.
const LONG_WAIT: u64 = 10 * 60 * 1000;

/// `days` back, and `session` for one session with its children and the sessions that it started
/// here alone, which is as far back as there
/// is a record where nobody says how far.
pub fn get(home: &Home, call: &Call) -> Reply {
    let only = call.query("session").map(SessionId::from);
    let days = match call.query("days") {
        None if only.is_some() => ledger::DAYS_KEPT,
        None => DAYS,
        Some(said) => said
            .parse()
            .ok()
            .filter(|n| (1..=ledger::DAYS_KEPT).contains(n))
            .ok_or_else(|| {
                let most = ledger::DAYS_KEPT;
                ApiError::invalid(format!("`days` is a number from 1 to {most}."))
            })?,
    };
    let now = crate::model::time::now_ms().unsigned_abs();
    let since = now.saturating_sub(days * DAY_MS);
    if let Some(id) = &only {
        log::read(home, id, 0)?;
    }
    let worked = Worked::read(home, since, only.as_ref());
    let mut rows = ledger::since(home.root(), since, |_| true);
    rows.sort_by_key(at_of);
    if only.is_some() {
        rows.retain(|row| team_of(row).is_some_and(|id| worked.teams.contains_key(id)));
    }
    let mut blocks = blocks(&rows, &worked);
    blocks.extend(passed(&placing::outcomes(home)));
    Ok(json!({ "since_ms": since, "blocks": blocks }))
}

/// Tokens and requests added up.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Sum {
    requests: u64,
    failed: u64,
    /// Sent and not from a cache, whether it was then kept in one or not.
    new: u64,
    read: u64,
    output: u64,
    weighted: u64,
}

impl Sum {
    fn add(&mut self, row: &Value) {
        let [input, read, written, output] = usage_of(row);
        self.requests += 1;
        self.failed += u64::from(!is_ok(row));
        self.new += input + written;
        self.read += read;
        self.output += output;
        self.weighted += weighted(row);
    }
}

/// Input, read from the cache, written to it, output.
fn usage_of(row: &Value) -> [u64; 4] {
    ["input", "cacheRead", "cacheCreation", "output"].map(|key| {
        let count = row.get("usage").and_then(|usage| usage.get(key));
        count.and_then(Value::as_u64).unwrap_or(0)
    })
}

fn is_ok(row: &Value) -> bool {
    let status = row.get("status").and_then(Value::as_u64);
    status.is_some_and(|status| status < 300) && row.get("error").is_none_or(Value::is_null)
}

fn word<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key)?.as_str().filter(|word| !word.is_empty())
}

/// Whoever answered.
fn by(row: &Value) -> &str {
    word(row, "via")
        .or_else(|| word(row, "target"))
        .unwrap_or("nobody")
}

/// Sums by a key, the dearest first.
fn sums<K: Ord>(rows: &[Value], key: impl Fn(&Value) -> K) -> Vec<(K, Sum)> {
    let mut all: BTreeMap<K, Sum> = BTreeMap::new();
    for row in rows {
        all.entry(key(row)).or_default().add(row);
    }
    let mut all: Vec<(K, Sum)> = all.into_iter().collect();
    all.sort_by_key(|(_, sum)| std::cmp::Reverse((sum.weighted, sum.requests)));
    all
}

/// Why a prefix that a provider had was paid for again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Missed {
    Folded,
    Moved,
    Paused,
    Unknown,
}

impl Missed {
    const fn say(self) -> &'static str {
        match self {
            Self::Folded => "the conversation was folded up or taken back",
            Self::Moved => "another account or model answered",
            Self::Paused => "more than 5 minutes had passed",
            Self::Unknown => "not known",
        }
    }
}

/// The last request of a conversation: what the next one finds in the cache.
struct Before<'a> {
    whole: u64,
    ended_ms: u64,
    by: (&'a str, Option<&'a str>),
}

/// The prefixes that were read again, and how many tokens that was, by why.
fn misses(rows: &[Value]) -> BTreeMap<Missed, (u64, u64)> {
    let mut last: HashMap<&str, Before<'_>> = HashMap::new();
    let mut out: BTreeMap<Missed, (u64, u64)> = BTreeMap::new();
    for row in rows {
        // A side call has a prefix of its own.
        let is_aside = ["why", "agent", "commandCheck"]
            .iter()
            .any(|key| row.get(*key).is_some());
        let Some(team) = team_of(row).filter(|_| !is_aside && is_ok(row)) else {
            continue;
        };
        let [input, read, written, _] = usage_of(row);
        let whole = input + read + written;
        if whole == 0 {
            continue;
        }
        let at = at_of(row);
        let by = (by(row), word(row, "model"));
        if let Some(before) = last.get(team)
            && before.whole >= SMALL
            && read < before.whole / 10 * 9
        {
            let why = if whole < before.whole / 10 * 9 {
                Missed::Folded
            } else if before.by != by {
                Missed::Moved
            } else if at.saturating_sub(before.ended_ms) > SHORT_KEPT {
                Missed::Paused
            } else {
                Missed::Unknown
            };
            let (times, tokens) = out.entry(why).or_default();
            *times += 1;
            *tokens += before.whole.min(whole).saturating_sub(read);
        }
        let ms = row.get("ms").and_then(Value::as_u64).unwrap_or(0);
        let ended_ms = at + ms;
        last.insert(
            team,
            Before {
                whole,
                ended_ms,
                by,
            },
        );
    }
    out
}

/// How long questions and finished turns waited for a person.
#[derive(Debug, Default)]
struct Waits {
    asked: HashMap<AskId, u64>,
    ended: Option<u64>,
    out: Waited,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Waited {
    /// Milliseconds, one for each.
    asks: Vec<u64>,
    turns: Vec<u64>,
    assumed: u64,
    overturned: u64,
}

impl Reading for Waits {
    type Out = Waited;

    fn take(&mut self, event: &Event) {
        match &event.body {
            Body::Asked(ask) => {
                self.asked.insert(ask.id.clone(), event.at_ms);
            }
            Body::Answered { assumed: true, .. } => self.out.assumed += 1,
            Body::Answered {
                ask,
                by: Author::Owner { .. },
                ..
            } => match self.asked.remove(ask) {
                Some(at) => self.out.asks.push(event.at_ms.saturating_sub(at)),
                None => self.out.overturned += 1,
            },
            Body::Ended { .. } => self.ended = Some(event.at_ms),
            Body::Said { by, .. } => {
                let ended = self.ended.take();
                if let (Author::Owner { .. }, Some(at)) = (by, ended) {
                    self.out.turns.push(event.at_ms.saturating_sub(at));
                }
            }
            _ => {}
        }
    }

    fn out(&self) -> Waited {
        self.out.clone()
    }
}

#[allow(clippy::cast_precision_loss)] // counts are far below 2^53
fn number(value: u64) -> Cell {
    Cell::Number(value as f64)
}

fn column(label: &str, unit: Option<Unit>) -> Column {
    Column {
        label: label.to_owned(),
        unit,
    }
}

/// A table of sums under a title; `names` are the columns before the numbers.
fn table(title: &str, names: &[&str], rows: Vec<(Vec<Cell>, Sum)>) -> Option<Block> {
    if rows.is_empty() {
        return None;
    }
    let has_failed = rows.iter().any(|(_, sum)| sum.failed > 0);
    let left = rows.len().saturating_sub(MOST);
    let mut columns: Vec<Column> = names.iter().map(|name| column(name, None)).collect();
    columns.push(column("requests", None));
    let tokens = ["new", "from cache", "out", "weighted"];
    columns.extend(tokens.map(|name| column(name, Some(Unit::Tokens))));
    if has_failed {
        columns.push(column("failed", None));
    }
    let rows = rows.into_iter().take(MOST).map(|(mut cells, sum)| {
        let numbers = [sum.requests, sum.new, sum.read, sum.output, sum.weighted];
        cells.extend(numbers.map(number));
        if has_failed {
            cells.push(number(sum.failed));
        }
        cells
    });
    let table = Block::Table {
        columns,
        rows: rows.collect(),
    };
    let more = (left > 0).then(|| Block::text(format!("and {left} more")));
    Some(group(title, std::iter::once(table).chain(more).collect()))
}

fn group(title: &str, blocks: Vec<Block>) -> Block {
    Block::Group {
        title: title.to_owned(),
        blocks,
        folded: false,
    }
}

fn blocks(rows: &[Value], worked: &Worked) -> Vec<Block> {
    if rows.is_empty() && worked.teams.is_empty() {
        return vec![Block::text("Nothing was asked of a model in this time.")];
    }
    let words = |text: &str| Cell::Words(text.to_owned());
    let mut out = vec![used(rows)];
    out.extend(table(
        "By account and model",
        &["account", "model"],
        sums(rows, |row| {
            let model = word(row, "model").unwrap_or("not said");
            (by(row).to_owned(), model.to_owned())
        })
        .into_iter()
        .map(|((by, model), sum)| (vec![words(&by), words(&model)], sum))
        .collect(),
    ));
    out.extend(table(
        "What for",
        &["what for"],
        sums(rows, |row| worked.purpose(row))
            .into_iter()
            .map(|(what, sum)| (vec![words(&what)], sum))
            .collect(),
    ));
    out.extend(table(
        "By session",
        &["session", "project"],
        sums(rows, |row| team_of(row).map(str::to_owned))
            .into_iter()
            .map(|(id, sum)| (named(id.as_deref(), worked), sum))
            .collect(),
    ));
    out.extend(read_again(&misses(rows)));
    out.extend(waited(&worked.waited));
    out.extend(among(worked.heard, &worked.works()));
    out.extend(rules(&worked.rules));
    out
}

/// A session's title, which opens it, and its folder's name.
fn named(id: Option<&str>, worked: &Worked) -> Vec<Cell> {
    let Some(id) = id else {
        return vec![Cell::Words("not recorded".to_owned()), Cell::Empty(())];
    };
    let short: String = id.chars().take(8).collect();
    let Some(team) = worked.teams.get(id) else {
        let is_house = id.starts_with("house-");
        let name = if is_house { "the house" } else { &short };
        return vec![Cell::Words(name.to_owned()), Cell::Empty(())];
    };
    let title = if team.title.is_empty() {
        short
    } else {
        format!("{short} {}", team.title)
    };
    let link = Ref::Session { session: id.into() };
    vec![
        Cell::Link { text: title, link },
        Cell::Words(team.folder.clone()),
    ]
}

/// All of it, and how it went by day.
#[allow(clippy::cast_precision_loss)]
fn used(rows: &[Value]) -> Block {
    let mut all = Sum::default();
    let mut days: BTreeMap<u64, u64> = BTreeMap::new();
    for row in rows {
        all.add(row);
        *days.entry(at_of(row) / DAY_MS * DAY_MS).or_default() += weighted(row);
    }
    let measure =
        |label: &str, value: f64, unit: Unit, of: Option<f64>, good: Better| Block::Measure {
            label: label.to_owned(),
            value,
            unit,
            of,
            marks: vec![],
            good,
        };
    let mut blocks = vec![
        measure(
            "requests",
            all.requests as f64,
            Unit::Count,
            None,
            Better::Neither,
        ),
        measure(
            "weighted (new 1, from cache 0.1, kept 1.25, for an hour 2, out 5)",
            all.weighted as f64,
            Unit::Tokens,
            None,
            Better::Low,
        ),
    ];
    let sent = all.new + all.read;
    if let Some(part) = (all.read * 100).checked_div(sent) {
        blocks.push(measure(
            "read from cache",
            part as f64,
            Unit::Percent,
            Some(100.0),
            Better::High,
        ));
    }
    if days.len() > 1 {
        blocks.push(Block::Series {
            label: "weighted by day".to_owned(),
            unit: Unit::Tokens,
            points: days.into_iter().map(|(at, sum)| (at, sum as f64)).collect(),
        });
    }
    group("Used", blocks)
}

fn read_again(misses: &BTreeMap<Missed, (u64, u64)>) -> Option<Block> {
    if misses.is_empty() {
        return None;
    }
    let mut rows: Vec<(&Missed, &(u64, u64))> = misses.iter().collect();
    rows.sort_by_key(|(_, (_, tokens))| std::cmp::Reverse(*tokens));
    let row = |(why, (times, tokens)): (&Missed, &(u64, u64))| {
        let why = Cell::Words(why.say().to_owned());
        vec![why, number(*times), number(*tokens)]
    };
    let table = Block::Table {
        columns: vec![
            column("because", None),
            column("times", None),
            column("sent again", Some(Unit::Tokens)),
        ],
        rows: rows.into_iter().map(row).collect(),
    };
    Some(group("Read again, though it was in the cache", vec![table]))
}

fn waited(waited: &Waited) -> Option<Block> {
    let row = |what: &str, all: &[u64]| {
        let mut all = all.to_vec();
        all.sort_unstable();
        let at = |part: usize| all.get(all.len() * part / 10).copied();
        let long = all.iter().filter(|ms| **ms > LONG_WAIT).count();
        Some(vec![
            Cell::Words(what.to_owned()),
            number(u64::try_from(all.len()).ok()?),
            number(at(5)?),
            number(at(9)?),
            number(*all.last()?),
            number(u64::try_from(long).ok()?),
        ])
    };
    let rows: Vec<Vec<Cell>> = [
        row("questions", &waited.asks),
        row("finished turns", &waited.turns),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut blocks = Vec::new();
    if !rows.is_empty() {
        let of = |name| column(name, Some(Unit::Ms));
        blocks.push(Block::Table {
            columns: vec![
                column("what", None),
                column("times", None),
                of("half within"),
                of("nine in ten within"),
                of("longest"),
                column("over 10 minutes", None),
            ],
            rows,
        });
    }
    if waited.assumed > 0 {
        blocks.push(Block::text(format!(
            "{} made without you; you changed {}.",
            if waited.assumed == 1 {
                "1 choice was".to_owned()
            } else {
                format!("{} choices were", waited.assumed)
            },
            waited.overturned
        )));
    }
    (!blocks.is_empty()).then(|| group("Waited for you", blocks))
}

fn rules(report: &Report) -> Option<Block> {
    let mut fired: Vec<_> = report
        .rows
        .iter()
        .filter(|(_, row)| row.fired > 0)
        .collect();
    if fired.is_empty() {
        return None;
    }
    fired.sort_by_key(|(_, row)| std::cmp::Reverse(row.fired));
    let rows = fired.into_iter().take(MOST).map(|(id, row)| {
        let counts = [row.fired, row.followed, row.overruled];
        let counts = counts.map(|count| Cell::Number(f64::from(count)));
        std::iter::once(Cell::Words(id.clone()))
            .chain(counts)
            .collect()
    });
    let names = ["rule", "fired", "followed", "overruled"];
    let table = Block::Table {
        columns: names.map(|name| column(name, None)).into(),
        rows: rows.collect(),
    };
    Some(group("Rules that spoke up", vec![table]))
}

#[cfg(test)]
mod tests {
    use super::among::Heard;
    use super::*;
    use crate::router::ledger::{Row, Usage};
    use crate::session::ask::Ask;
    use crate::session::event::{Opened, TurnEnd};
    use crate::session::fleet::{Begun, Needs, Peer};
    use crate::session::log::{Writer, testkit::opened};

    const MINUTE: u64 = 60_000;

    /// A request of a session: when, what came new, from the cache and went into it.
    fn asked(team: &str, at: u64, [input, cache_read, cache_creation]: [u64; 3]) -> Row {
        Row {
            at,
            tier: "T2".into(),
            via: Some("work".into()),
            model: Some("m".into()),
            status: 200,
            ms: 1000,
            team: Some(team.into()),
            usage: Some(Usage {
                input,
                output: 10,
                cache_read,
                cache_creation,
                cache_hour: 0,
            }),
            ..Row::default()
        }
    }

    fn values(rows: &[Row]) -> Vec<Value> {
        rows.iter().map(Row::to_value).collect()
    }

    #[test]
    fn a_prefix_that_is_read_again_says_why_and_side_calls_have_their_own() {
        let mut other = asked("a", 3 * MINUTE, [0, 0, 14_000]);
        other.via = Some("side".into());
        let mut summary = asked("a", 2 * MINUTE, [9000, 0, 0]);
        summary.why = Some("summary".into());
        let rows = values(&[
            asked("a", 0, [10, 0, 10_000]),
            asked("b", MINUTE, [10, 0, 20_000]),
            asked("a", MINUTE, [500, 10_000, 1000]),
            summary,
            other,
            asked("a", 4 * MINUTE, [0, 0, 15_000]),
            asked("a", 5 * MINUTE, [16_000, 1000, 0]),
            asked("a", 20 * MINUTE, [0, 0, 18_000]),
            asked("a", 21 * MINUTE, [0, 5000, 1000]),
            asked("b", 22 * MINUTE, [10, 20_000, 100]),
        ]);
        let expected = BTreeMap::from([
            (Missed::Folded, (1, 1000)),
            (Missed::Moved, (2, 11_500 + 14_000)),
            (Missed::Paused, (1, 17_000)),
            (Missed::Unknown, (1, 14_000)),
        ]);
        assert_eq!(misses(&rows), expected);
    }

    fn said(by: Author) -> Body {
        Body::Said {
            id: "p".into(),
            by,
            content: vec![Block::text("Fix the form.")],
        }
    }

    #[test]
    fn what_waits_for_a_person_is_counted_and_what_does_not_is_left_out() {
        let owner = || Author::Owner { at: "test".into() };
        let answered = |ask: &str, by: Author, assumed: bool| Body::Answered {
            ask: ask.into(),
            by,
            value: json!("x"),
            assumed,
        };
        let ask = |id: &str| Ask {
            id: id.into(),
            ..crate::native::opinion::gates::is_it_production(&"s".into())
        };
        let ended = || Body::Ended {
            said: vec!["p".into()],
            how: TurnEnd::Done,
        };
        let story = [
            (0, said(owner())),
            (1, Body::Asked(ask("one"))),
            (4, answered("one", owner(), false)),
            (5, Body::Asked(ask("two"))),
            (5, answered("two", Author::Harness, true)),
            (6, ended()),
            (9, said(Author::Harness)),
            (10, ended()),
            (30, said(owner())),
            (31, Body::Asked(ask("open"))),
        ];
        let mut waits = Waits::default();
        for (seq, (minute, body)) in (1..).zip(story) {
            waits.take(&Event {
                seq,
                at_ms: minute * MINUTE,
                ms: None,
                body,
            });
        }
        let expected = Waited {
            asks: vec![3 * MINUTE],
            turns: vec![20 * MINUTE],
            assumed: 1,
            overturned: 0,
        };
        assert_eq!(waits.out(), expected);
    }

    #[test]
    fn the_answer_names_accounts_purposes_and_sessions_and_can_be_of_one() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let session = |id: &str, parent: Option<&str>| {
            let of = Opened {
                cwd: "/work/shop".into(),
                parent: parent.map(Into::into),
                root: parent.unwrap_or(id).into(),
                ..opened(id)
            };
            let mut writer = Writer::open(&home, of).unwrap();
            writer
                .append(said(Author::Owner { at: "test".into() }))
                .unwrap();
        };
        session("aaaaaaaaaa", None);
        session("child", Some("aaaaaaaaaa"));
        let now = crate::model::time::now_ms().unsigned_abs();
        let mut check = asked("aaaaaaaaaa", now, [100, 0, 0]);
        check.why = Some("claim check".into());
        for row in [
            asked("aaaaaaaaaa", now - 9 * DAY_MS, [77_000, 0, 0]),
            asked("aaaaaaaaaa", now, [1000, 9000, 0]),
            asked("child", now, [2000, 0, 0]),
            asked("elsewhere", now, [3000, 0, 0]),
            check,
        ] {
            ledger::append(home.root(), &row);
        }
        let get = |path: &str| get(&home, &Call::at("GET", path, Value::Null));
        let text = |path: &str| {
            let blocks: Vec<Block> =
                serde_json::from_value(get(path).unwrap()["blocks"].clone()).unwrap();
            crate::session::block::say_all(&blocks)
        };
        let all = text("stats");
        for part in [
            "requests: 4",
            "work",
            "claim check",
            "children",
            "turns",
            "aaaaaaaa Fix the form.",
            "shop",
            "elsewher",
        ] {
            assert!(all.contains(part), "{part} in\n{all}");
        }
        let one = text("stats?session=aaaaaaaaaa");
        assert!(
            one.contains("requests: 3") && !one.contains("elsewher"),
            "{one}"
        );
        assert!(text("stats?days=30").contains("requests: 5"));
        assert_eq!(get("stats?days=0").unwrap_err().kind.status(), 400);
        assert_eq!(get("stats?session=none").unwrap_err().kind.status(), 404);
    }

    #[test]
    fn what_main_agents_write_and_how_the_work_they_gave_ended_is_counted_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let begins = |id: &str, by: Option<&str>, how: Option<TurnEnd>| {
            let peer = |session: &str| Peer {
                machine: "m".into(),
                session: session.into(),
                name: "den/x".into(),
                reply: true,
            };
            let begun = by.map(|by| Begun {
                by: peer(by),
                needs: Needs::default(),
            });
            let of = Opened {
                begun,
                ..opened(id)
            };
            let mut log = Writer::open(&home, of).unwrap();
            let by = by.map_or(Author::Harness, |by| Author::Peer(peer(by)));
            log.append(said(by)).unwrap();
            if let Some(how) = how {
                let said = vec!["p".into()];
                log.append(Body::Ended { said, how }).unwrap();
            }
        };
        begins("first", None, Some(TurnEnd::Done));
        begins("second", Some("first"), Some(TurnEnd::Done));
        begins("third", Some("second"), Some(TurnEnd::Refused));
        begins("fourth", Some("first"), None);
        begins("other", Some("elsewhere"), None);
        let of = |only: Option<&str>| Worked::read(&home, 0, only.map(SessionId::from).as_ref());
        let all = of(Some("first"));
        let works = [("done", 1), ("failed", 1), ("at work", 1)];
        assert_eq!((all.teams.len(), all.works()), (4, works.into()));
        assert_eq!(all.heard.letters, 3);
        assert_eq!(of(Some("second")).teams.len(), 2);
        assert_eq!(of(None).works()["at work"], 2);
        let shown = among(all.heard, &all.works()).unwrap().say();
        assert!(shown.contains("messages heard | 3"), "{shown}");
        assert_eq!(among(Heard::default(), &BTreeMap::new()), None);
    }

    #[test]
    fn a_copy_of_a_session_has_not_used_what_the_children_of_the_first_one_did() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let child = || Body::Told {
            key: "child.k".into(),
            value: json!({ "outcome": "x" }),
            text: String::new(),
            quoted: None,
        };
        for id in ["first", "copy"] {
            let mut log = Writer::open(&home, opened(id)).unwrap();
            log.append(child()).unwrap();
        }
        let mut of_first = opened("k");
        of_first.parent = Some("first".into());
        drop(Writer::open(&home, of_first).unwrap());
        let teams = |id: &str| Worked::read(&home, 0, Some(&id.into())).teams.len();
        assert_eq!((teams("first"), teams("copy")), (2, 1));
    }
}
