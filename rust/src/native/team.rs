//! A session and the children it starts. A child is a session like any other, with a log and a
//! worker of its own; the daemon opens it, and says its answer to the parent once its turn has
//! ended. Which children are at work is read from the parent's log, so nothing has to follow them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use self::asks::undecided;
pub use self::asks::{for_starter, is_for_a_session, leave_in, questions};
use self::brief::checked;
pub use self::brief::{
    BRIEF, Brief, CHECKED, PLAIN, at_work, in_the_way, is_built_in, is_looker, settled, tries,
};
pub use self::orders::Coming;
pub use self::way::Team;
use super::gate::act::real;
use super::opinion::{claims, is_scratch, steps};
use super::tools::resolve;
use crate::model::kinds::Kind;
use crate::model::paths::Home;
use crate::session::account::Account;
use crate::session::block::Block;
use crate::session::event::{Body, Event, Opened, RunEnd, TurnEnd};
use crate::session::ids::{ItemId, SessionId};
use crate::session::journal::Journal;
use crate::session::list::{Added, List, Owner, Stage};
use crate::session::log::{self, LogError};
use crate::session::pile::Piles;
use crate::session::reading::{CHILD, Glance, live};

mod asks;
mod brief;
mod orders;
pub mod peer;
pub mod places;
mod way;

/// Alive at once, of one session.
pub const MOST: usize = 8;
/// Commands and files named in an answer.
const NAMED: usize = 30;
/// Before what it says itself.
const WORDS: &str = "Its answer, word for word:";
/// In place of the words of a child that has ended without any.
const SILENT: &str =
    "It said nothing about its work: look at what it changed before you count on it.";

/// The key of the fact about a child in its parent's log.
#[must_use]
pub fn key(child: &SessionId) -> String {
    format!("{CHILD}{child}")
}

/// What a child's last turn came to, as its parent is told.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    /// Made from the turn's end, so that it is said once.
    pub id: ItemId,
    pub content: Vec<Block>,
}

/// A turn that is over.
struct Turn<'a> {
    /// The event that ended it.
    seq: u64,
    events: &'a [&'a Event],
    how: &'a TurnEnd,
}

impl<'a> Turn<'a> {
    /// The last one of `events`, where nothing was said since.
    fn last(glance: &Glance, events: &'a [&'a Event]) -> Option<Self> {
        if !glance.unanswered().is_empty() {
            return None;
        }
        let is_end = |event: &&Event| matches!(event.body, Body::Ended { .. });
        let last = events.iter().rposition(is_end)?;
        let (before, rest) = events.split_at(last);
        let end = rest.first()?;
        let Body::Ended { how, .. } = &end.body else {
            return None;
        };
        let from = before.iter().rposition(is_end).map_or(0, |at| at + 1);
        Some(Self {
            seq: end.seq,
            events: before.get(from..).unwrap_or_default(),
            how,
        })
    }
}

/// The answer of a child whose events are `events`, those that a rewind took back left out.
/// `None` while it is at work, and before it was.
#[must_use]
pub fn answer(
    opened: &Opened,
    name: &str,
    events: &[&Event],
    others: &[PathBuf],
) -> Option<Answer> {
    let glance = Glance::of(events.iter().copied());
    let Turn {
        seq,
        events: turn,
        how,
    } = Turn::last(&glance, events)?;
    let (id, cwd) = (&opened.id, &opened.cwd);
    let brief = Brief::of(events.iter().copied());
    let words = words(turn, how, brief.as_ref(), cwd);
    let called = brief
        .as_ref()
        .map_or_else(|| name.to_owned(), |brief| called(name, brief));
    let shown = format!(
        "{} {}{}",
        ended(&format!("The child {called}"), how),
        did(turn, brief.as_ref(), glance.list(), others, cwd),
        climbed(&tries(events))
    );
    let content = [Some(shown), words, undecided(&glance)];
    Some(Answer {
        id: ItemId(format!("{id}#{seq}")),
        content: content.into_iter().flatten().map(Block::text).collect(),
    })
}

/// That it went on with stronger models, where it did.
fn climbed(tries: &[(String, bool)]) -> String {
    let tiers: Vec<&str> = tries.iter().map(|(tier, _)| tier.as_str()).collect();
    match tiers.as_slice() {
        [] | [_] => String::new(),
        tiers => format!(
            " Its check failed with the model it began on, so it went on with a stronger one ({}).",
            tiers.join(", then ")
        ),
    }
}

/// A child by its letter, and by its role where it has one.
#[must_use]
pub fn called(name: &str, brief: &Brief) -> String {
    let role = brief.role.as_deref();
    role.map_or_else(|| name.to_owned(), |role| format!("{name}, your {role},"))
}

fn ended(who: &str, how: &TurnEnd) -> String {
    match how {
        TurnEnd::Done => format!("{who} has answered."),
        TurnEnd::Stopped => format!("{who} was stopped before it was done."),
        TurnEnd::Refused => format!("{who} did not go on: its model refused."),
        TurnEnd::Failed(fault) => {
            let why = fault.to_string();
            format!("{who} could not go on: {}.", why.trim_end_matches('.'))
        }
    }
}

/// Its own words at the end, or that there are none where it says that it is done.
fn words(turn: &[&Event], how: &TurnEnd, brief: Option<&Brief>, cwd: &Path) -> Option<String> {
    let said = Account::of(turn.iter().copied()).text();
    if said.is_empty() {
        return (*how == TurnEnd::Done).then(|| SILENT.to_owned());
    }
    let is_reader = brief.is_some_and(|brief| brief.kind == Some(Kind::Review));
    let said = if is_reader {
        findings(&said, cwd)
    } else {
        format!("{WORDS}\n\n{said}")
    };
    Some(said)
}

/// Whether a child does what an answer to its own question set off: that is its parent's work, also
/// where the answer came after the child had ended, and from the user.
#[must_use]
pub fn follows_an_answer(events: &[&Event]) -> bool {
    let last = events.iter().rev().find_map(|event| match &event.body {
        Body::Said { id, .. } => Some(id),
        _ => None,
    });
    last.is_some_and(ItemId::is_answer)
}

/// What a reader found, without what it could not quote.
fn findings(said: &str, cwd: &Path) -> String {
    match claims::findings_in(said, cwd) {
        None => format!("It gave no list of findings. What it said:\n{said}"),
        Some(found) if found.is_empty() => "It found nothing that it could quote.".to_owned(),
        Some(found) => {
            let line = |f: &claims::Finding| {
                format!(
                    "- {} {}:{}: `{}` {}",
                    f.rule, f.file, f.line, f.quote, f.why
                )
            };
            let lines: Vec<String> = found.iter().map(line).collect();
            format!(
                "Fix or answer each. Every quote stands where it says:\n{}",
                lines.join("\n")
            )
        }
    }
}

/// What the other children that `list` knows may change.
#[must_use]
pub fn of_others(list: &List, child: &SessionId, cwd: &Path) -> Vec<PathBuf> {
    let children = list.children().iter().filter(|(id, _)| *id != child);
    let started = children.flat_map(|(_, one)| &one.paths);
    let items = list
        .items()
        .iter()
        .filter(|item| matches!(&item.owner, Owner::Child(owner) if owner != child));
    let given = items.flat_map(|item| &item.add.paths);
    let all = started.chain(given);
    all.map(|path| real(&resolve(cwd, path))).collect()
}

/// What a child was to change.
struct Bounds<'a> {
    brief: Option<&'a Brief>,
    /// The paths of the items that it got later.
    more: Vec<PathBuf>,
    /// What the other children may change.
    others: &'a [PathBuf],
    cwd: &'a Path,
}

impl<'a> Bounds<'a> {
    fn of(brief: Option<&'a Brief>, list: &List, others: &'a [PathBuf], cwd: &'a Path) -> Self {
        let later = list.items().iter().flat_map(|item| &item.add.paths);
        Self {
            brief,
            more: later.map(|own| real(&resolve(cwd, own))).collect(),
            others,
            cwd,
        }
    }

    fn is_outside(&self, file: &str) -> bool {
        let path = real(&self.cwd.join(file));
        let is_later = self.more.iter().any(|own| path.starts_with(own));
        !is_later
            && self
                .brief
                .is_some_and(|brief| !brief.covers(&path, self.cwd))
    }

    /// Whether another child is at work there and this one is not.
    fn is_anothers(&self, file: &str) -> bool {
        let path = real(&self.cwd.join(file));
        self.others.iter().any(|own| path.starts_with(own)) && self.is_outside(file)
    }
}

/// What its log shows of a turn, which its own words need not say.
fn did(
    turn: &[&Event],
    brief: Option<&Brief>,
    list: &List,
    others: &[PathBuf],
    cwd: &Path,
) -> String {
    let bounds = Bounds::of(brief, list, others, cwd);
    let (mut files, ran) = done_in(turn);
    // What appeared where another child is at work, while a command ran here, is no work of this one.
    files.retain(|file| !bounds.is_anothers(file) || is_edited(turn, file));
    let mut outside = files.clone();
    outside.retain(|file| bounds.is_outside(file));
    let some = |before: &str, all: &[String]| {
        (!all.is_empty()).then(|| format!("{before} {}", listed(all)))
    };
    let changed = some("Its log shows changes to", &files);
    let out = [
        changed.or_else(|| Some("Its log shows no change to a file".to_owned())),
        some("outside what it was to change:", &outside),
        some("the commands", &ran).or_else(|| Some("no command".to_owned())),
        check_of(turn, list),
    ];
    let out: Vec<String> = out.into_iter().flatten().collect();
    format!("{}.", out.join("; "))
}

/// How the check of what it was started for went.
fn check_of(turn: &[&Event], list: &List) -> Option<String> {
    let first = list.items().iter().find(|item| item.owner == Owner::Here)?;
    let check = first.add.check()?.command()?;
    Some(checked(turn, check, first.stage == Stage::Verified))
}

/// Whether a tool changed `file` by name, and no command around which it changed.
fn is_edited(turn: &[&Event], file: &str) -> bool {
    let steps = steps(turn);
    let mut edits = steps.iter().filter(|step| step.command().is_none());
    edits.any(|step| step.touched.iter().any(|one| one.path == file))
}

/// The files that a turn changed, each once, and the commands that it ran with their ends.
fn done_in(turn: &[&Event]) -> (Vec<String>, Vec<String>) {
    let mut files: Vec<String> = Vec::new();
    let mut ran = Vec::new();
    for step in steps(turn) {
        for one in step.touched.iter().filter(|one| !is_scratch(&one.path)) {
            if !files.contains(&one.path) {
                files.push(one.path.clone());
            }
        }
        ran.extend(step.command().map(|command| said_of(command, step.how)));
    }
    (files, ran)
}

/// Whether a child has changed a file of the project; `false` where its log cannot be read here.
#[must_use]
pub fn has_changed(home: &Home, child: &SessionId) -> bool {
    let events = log::read(home, child, 0).unwrap_or_default();
    !done_in(&live(&events)).0.is_empty()
}

/// The last of them, and how many more there were.
fn listed(all: &[String]) -> String {
    let more = all.len().saturating_sub(NAMED);
    let last = all.get(more..).unwrap_or_default().join(", ");
    match more {
        0 => last,
        more => format!("{last} (and {more} more before)"),
    }
}

/// A command and how it ended, in a few words.
#[must_use]
pub fn said_of(command: &str, how: &RunEnd) -> String {
    let line: String = command
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(100)
        .collect();
    let how = match how {
        RunEnd::Ok => "ok".to_owned(),
        RunEnd::Failed { exit: Some(code) } => format!("exit {code}"),
        RunEnd::Failed { exit: None } => "failed".to_owned(),
        RunEnd::Denied(_) => "refused".to_owned(),
        RunEnd::Stopped => "stopped".to_owned(),
        RunEnd::TimedOut => "timed out".to_owned(),
        RunEnd::Unknown => "interrupted".to_owned(),
    };
    format!("`{line}` ({how})")
}

/// What opens a child.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Start {
    pub id: SessionId,
    /// As this session named it; the router places it, and by itself where none is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// What its harness is set to.
    pub set: serde_json::Map<String, Value>,
    pub brief: Brief,
    /// Its work, as the first item of its list.
    pub item: Added,
}

/// The parent waits for `child` no more. In the log before the child is stopped, so that its
/// answer is not taken for one that somebody waits for.
pub fn call_off(journal: &Journal, child: &SessionId, why: &str) -> Result<(), LogError> {
    let text = if why.is_empty() {
        String::new()
    } else {
        format!("The child {child} was stopped: {why}")
    };
    let told = super::facts::tell(&key(child), json!(false), text, None);
    journal.append(told).map(|_| ())
}

/// The children that were being started, or told something, when the worker before this one ended:
/// the model never learned of it, so they are called off.
pub fn cut_short(journal: &Journal) -> Result<Vec<SessionId>, LogError> {
    let events = journal.events()?;
    let mut open: Vec<SessionId> = Vec::new();
    for event in live(&events) {
        match &event.body {
            Body::Told { key, value, .. } if value.get("outcome").is_some() => {
                open.extend(key.strip_prefix(CHILD).map(SessionId::from));
            }
            Body::Ran { .. } | Body::Replied { .. } => open.clear(),
            _ => {}
        }
    }
    for child in &open {
        call_off(
            journal,
            child,
            "the session ended while it was given its work",
        )?;
    }
    Ok(open)
}

/// What the children did after they were started or told something in a stretch of the log.
#[derive(Debug, Default)]
pub struct Theirs {
    pub logs: Vec<(Vec<Event>, Piles)>,
    /// Those whose log cannot be read here, a line each.
    pub unread: Vec<String>,
}

#[must_use]
pub fn logs_since(journal: &Journal, stretch: &[Event]) -> Theirs {
    let mut since: BTreeMap<SessionId, u64> = BTreeMap::new();
    for event in stretch {
        if let Body::Told { key, value, .. } = &event.body
            && value.get("outcome").is_some()
            && let Some(id) = key.strip_prefix(CHILD)
        {
            since.entry(id.into()).or_insert(event.at_ms);
        }
    }
    let mut theirs = Theirs::default();
    for (id, from) in since {
        let read = log::dir_of(journal.home(), &id)
            .and_then(|dir| Ok((log::read(journal.home(), &id, 0)?, Piles::of(&dir))));
        match read {
            Ok((mut events, piles)) => {
                events.retain(|event| event.at_ms >= from);
                theirs.logs.push((events, piles));
            }
            Err(error) => theirs
                .unread
                .push(format!("what the child {id} changed: {error}")),
        }
    }
    theirs
}

#[cfg(test)]
mod tests {
    use super::super::opinion::testkit::Log;
    use super::*;
    use crate::session::ask::{Ask, FieldKind, Stops, Want};
    use crate::session::event::Fault;
    use crate::session::list::{How, ListChange};

    fn child(brief: &Brief, check: Option<&str>) -> (Opened, Log) {
        let mut log = Log::new();
        let mut opened = log::testkit::opened("k");
        opened.cwd.clone_from(&log.cwd);
        opened.parent = Some("p".into());
        log.push(Body::Opened(opened.clone()));
        let item = Added {
            check: check.and_then(How::parse),
            kind: brief.kind,
            ..Added::new(brief.outcome.clone())
        };
        log.push(brief.told(&item));
        log.push(Body::listed("i1", ListChange::Add(item)));
        log.said("Outcome: x");
        (opened, log)
    }

    fn brief(kind: Kind) -> Brief {
        Brief {
            outcome: "x".into(),
            evidence: "y".into(),
            paths: vec!["src".into()],
            kind: Some(kind),
            role: None,
            notes: None,
            up_to: None,
        }
    }

    fn words(opened: &Opened, log: &Log) -> Option<(String, Vec<String>)> {
        let others = [real(&log.cwd.join("docs"))];
        let answer = answer(opened, "a", &log.events.iter().collect::<Vec<_>>(), &others)?;
        let words = answer.content.iter().map(Block::say).collect();
        Some((answer.id.0, words))
    }

    fn end(log: &mut Log, how: TurnEnd) {
        let said = Glance::of(&log.events).unanswered().to_vec();
        log.push(Body::Ended { said, how });
    }

    #[test]
    fn an_answer_says_what_the_log_shows_beside_what_the_child_says() {
        let (opened, mut log) = child(&brief(Kind::Development), Some("make fast"));
        assert_eq!(words(&opened, &log), None, "it is at work");
        log.edit("src/a.rs", Some("a"), "b");
        log.edit("docs/b.md", None, "b");
        log.edit("tmp/draft.md", None, "b");
        log.shell("cargo test parse", 101, "1 failed");
        log.replied("All green.");
        end(&mut log, TurnEnd::Done);
        let (id, said) = words(&opened, &log).unwrap();
        assert_eq!(id, format!("k#{}", log.events.len()));
        assert_eq!(
            said,
            [
                "The child a has answered. Its log shows changes to src/a.rs, docs/b.md; outside what it was to change: docs/b.md; the commands `cargo test parse` (exit 101); its check `make fast` was not run.",
                "Its answer, word for word:\n\nAll green."
            ]
        );
        let of_a_role = Brief {
            role: Some("counter".into()),
            ..brief(Kind::Data)
        };
        let called = called("a", &of_a_role);
        assert_eq!(
            ended(&format!("The child {called}"), &TurnEnd::Done),
            "The child a, your counter, has answered."
        );
        // The next turn is another answer, of what was done in it.
        let checked = json!({ "ran": "make fast", "ok": false });
        log.said("once more");
        log.push(super::super::facts::tell(
            CHECKED,
            checked,
            String::new(),
            None,
        ));
        assert_eq!(words(&opened, &log), None);
        end(&mut log, TurnEnd::Failed(Fault::new("no account has room")));
        let (id, said) = words(&opened, &log).unwrap();
        assert_eq!(id, format!("k#{}", log.events.len()));
        assert_eq!(
            said,
            [
                "The child a could not go on: no account has room. Its log shows no change to a file; no command; its check `make fast` failed at the end, so it is not done."
            ]
        );
    }

    #[test]
    fn what_appears_where_another_child_works_is_not_put_down_to_a_command() {
        let (opened, mut log) = child(&brief(Kind::Development), None);
        let call = log.asked("shell", json!({ "run": "make all" }));
        let touched =
            ["src/a.rs", "docs/b.md", "lib/c.rs"].map(|path| log.touched(path, None, Some("b")));
        log.ran(&call, RunEnd::Ok, "", touched.into());
        end(&mut log, TurnEnd::Done);
        let (_, said) = words(&opened, &log).unwrap();
        assert!(
            said[0].contains(
                "changes to src/a.rs, lib/c.rs; outside what it was to change: lib/c.rs;"
            ),
            "{said:?}"
        );
    }

    #[test]
    fn the_paths_of_the_others_are_those_they_were_started_with_and_given() {
        let child = |name: &str| SessionId(name.to_owned());
        let mut log = Log::new();
        for (id, path) in [("k", "one"), ("l", "two")] {
            let value = json!({ "outcome": "x", "paths": [path] });
            log.push(super::super::facts::tell(
                &key(&child(id)),
                value,
                String::new(),
                None,
            ));
        }
        let glance = Glance::of(&log.events);
        let of = |id: &str| of_others(glance.list(), &child(id), &log.cwd);
        assert_eq!(of("k"), [real(&log.cwd.join("two"))]);
        assert_eq!(of("l"), [real(&log.cwd.join("one"))]);
    }

    fn ask(id: &str, undoable: bool, stops: Stops, is: FieldKind) -> Ask {
        let field = crate::session::ask::Field {
            key: "answer".into(),
            label: "Keep the table?".into(),
            is,
            required: true,
            now: None,
            help: String::new(),
        };
        Ask {
            id: id.into(),
            why: vec![Block::text("The report reads it.")],
            recommended: Some(json!({ "answer": "Keep" })),
            undoable,
            stops,
            ..Ask::new(
                "k".into(),
                "Keep the table?",
                Want::Form {
                    fields: vec![field],
                },
            )
        }
    }

    fn keep_or_drop() -> FieldKind {
        let option = |label: &str, help: &str| crate::session::ask::Choice {
            value: label.into(),
            label: label.into(),
            help: help.into(),
            preview: String::new(),
        };
        FieldKind::Choice {
            options: vec![option("Keep", "A view."), option("Drop", "")],
            many: false,
            free: true,
        }
    }

    #[test]
    fn what_a_child_cannot_decide_reaches_its_parent_and_what_it_chose_alone_is_told_at_the_end() {
        let (opened, mut log) = child(&brief(Kind::Development), Some("make fast"));
        let id = SessionId::from("k");
        let asked = |log: &Log| questions(&id, "a", &log.events.iter().collect::<Vec<_>>());
        let secret = ask("a0", false, Stops::All, FieldKind::Secret);
        let mut permit = ask("a1", false, Stops::All, FieldKind::Switch);
        permit.want = Want::Permit { grants: vec![] };
        log.push(Body::Asked(secret));
        log.push(Body::Asked(permit));
        assert_eq!(asked(&log), [], "a person's alone");
        log.push(Body::Asked(ask("a2", false, Stops::All, keep_or_drop())));
        let [one] = &*asked(&log) else {
            panic!("one question")
        };
        assert_eq!(one.id.question_of(&id), Some("a2".into()));
        let said = one.content[0].say();
        assert!(
            said.starts_with(
                "The child a asks, and waits for the answer: Keep the table?\nThe report reads it.\n- Keep: A view.\n- Drop\nIt would choose: Keep\n"
            ),
            "{said}"
        );
        assert!(said.contains(r#""question": "k?a2""#), "{said}");
        for id in ["a0", "a1", "a2"] {
            log.push(Body::Answered {
                ask: id.into(),
                by: crate::session::event::Author::Owner { at: "deck".into() },
                value: json!({ "answer": "Drop" }),
                assumed: false,
            });
        }
        assert_eq!(asked(&log), [], "answered");
        log.push(Body::Asked(ask("a3", true, Stops::Nothing, keep_or_drop())));
        log.push(Body::Answered {
            ask: "a3".into(),
            by: crate::session::event::Author::Harness,
            value: json!({ "answer": "Keep" }),
            assumed: true,
        });
        let item = Stops::Item("i".into());
        log.push(Body::Asked(ask("a4", false, item, keep_or_drop())));
        assert_eq!(asked(&log).len(), 1, "it goes on with its other work");
        log.replied("Done.");
        end(&mut log, TurnEnd::Done);
        let (_, said) = words(&opened, &log).unwrap();
        assert_eq!(
            said[1..],
            [
                "Its answer, word for word:\n\nDone.",
                "What it left to others:\n- It asked \"Keep the table?\" and went on with: Keep.\n- It still asks: Keep the table?"
            ]
        );
    }

    #[test]
    fn a_child_is_known_by_its_kind_and_to_hooks_by_whether_it_changes_files() {
        let mut one = brief(Kind::Documentation);
        assert_eq!((one.agent(), one.plain()), ("documentation", PLAIN));
        one.kind = None;
        assert_eq!(one.agent(), PLAIN, "from an older log");
        one.paths.clear();
        assert_eq!((one.agent(), one.plain()), ("Explore", "Explore"));
        one.role = Some("tester".into());
        assert_eq!((one.agent(), one.plain()), ("tester", "tester"));
    }

    #[test]
    fn a_reader_is_heard_for_what_it_can_quote() {
        let (opened, mut log) = child(&brief(Kind::Review), None);
        std::fs::write(log.cwd.join("a.rs"), "fn a() {\n    retry();\n}\n").unwrap();
        log.replied(r#"[{"rule":"02.18","file":"a.rs","line":2,"quote":"retry();","why":"It hides the fault."},{"rule":"02.2","file":"a.rs","line":1,"quote":"fn b()","why":"No."}]"#);
        end(&mut log, TurnEnd::Done);
        let (_, said) = words(&opened, &log).unwrap();
        assert!(
            said[1].ends_with("- 02.18 a.rs:2: `retry();` It hides the fault."),
            "{said:?}"
        );
        assert!(!said[1].contains("02.2 "));
        log.said("again");
        log.replied("[]");
        end(&mut log, TurnEnd::Done);
        let (_, said) = words(&opened, &log).unwrap();
        assert_eq!(said[1], "It found nothing that it could quote.");
    }
}
