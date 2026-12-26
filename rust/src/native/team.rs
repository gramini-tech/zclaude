//! A session and the children it starts. A child is a session like any other, with a log and a
//! worker of its own; the daemon opens it, and says its answer to the parent once its turn has
//! ended. Which children are at work is read from the parent's log, so nothing has to follow them.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::opinion::claims;
use super::opinion::{command_of, is_scratch};
use super::tools::{resolve, shown_path};
use crate::harness::Models;
use crate::session::ask::{Ask, FieldKind, Stops, Want};
use crate::session::block::{Block, say_all};
use crate::session::event::{Body, Event, Opened, Part, RunEnd, TurnEnd, calls};
use crate::session::ids::{AskId, ItemId, OrderId, SessionId};
use crate::session::journal::Journal;
use crate::session::log::{self, LogError};
use crate::session::pile::Piles;
use crate::session::reading::{CHILD, Glance, Reading as _, live};

/// The fact in a child's log that says what it was started for.
pub const BRIEF: &str = "brief";
/// The role of a child that judges a batch and changes nothing.
pub const READER: &str = "reader";
/// That of a child without one, as hooks know it.
pub const PLAIN: &str = "general-purpose";
/// The kind that a child without a role is, where it changes nothing.
const LOOKER: &str = "Explore";
/// Alive at once, of one session.
pub const MOST: usize = 8;
/// How long the daemon may take: it lets the first of several children go ahead.
const LIMIT: Duration = Duration::from_secs(60);
/// Commands and files named in an answer.
const NAMED: usize = 30;

/// What a child was started for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    pub outcome: String,
    pub evidence: String,
    /// What it may change, from the session's folder.
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

impl Brief {
    /// Of a child's log; `None` for a session that a person started.
    #[must_use]
    pub fn of<'a>(events: impl IntoIterator<Item = &'a Event>) -> Option<Self> {
        events.into_iter().find_map(|event| match &event.body {
            Body::Told { key, value, .. } if key == BRIEF => {
                serde_json::from_value(value.clone()).ok()
            }
            _ => None,
        })
    }

    /// Whether it may change `path`. Drafts are no part of the work.
    #[must_use]
    pub fn covers(&self, path: &Path, cwd: &Path) -> bool {
        let shown = shown_path(cwd, path);
        let is_inside = |own: &String| path.starts_with(super::gate::act::real(&resolve(cwd, own)));
        is_scratch(&shown) || self.paths.iter().any(is_inside)
    }

    /// The kind of session it makes, as roles.json names kinds: that says whose account it works on.
    #[must_use]
    pub fn kind(&self) -> &str {
        let plain = if self.paths.is_empty() { LOOKER } else { PLAIN };
        self.role.as_deref().unwrap_or(plain)
    }

    /// The first thing its model is told.
    #[must_use]
    pub fn told(&self) -> Body {
        let paths = if self.paths.is_empty() {
            "You change no file.".to_owned()
        } else {
            format!(
                "You may change only {}; drafts go into tmp/.",
                self.paths.join(", ")
            )
        };
        Body::Told {
            key: BRIEF.to_owned(),
            value: json!(self),
            text: format!(
                "Another session has started you for one piece of its work and speaks to you as the user does. {paths} Git is its own to write: you commit nothing. You start no children. What you cannot decide yourself you ask with `ask`: the session that started you is told, and so is the user. Your last message is your answer to it, and it sees nothing else of what you did: say what you found or changed, what you ran and how that ended, and what you did not verify."
            ),
            quoted: None,
        }
    }
}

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

/// The answer of a child whose events are `events`, those that a rewind took back left out.
/// `None` while it is at work, and before it was.
#[must_use]
pub fn answer(opened: &Opened, events: &[&Event]) -> Option<Answer> {
    let glance = Glance::of(events.iter().copied());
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
    let turn = before.get(from..).unwrap_or_default();
    let id = &opened.id;
    let how = match how {
        TurnEnd::Done => format!("The child {id} has answered."),
        TurnEnd::Stopped => format!("The child {id} was stopped before it was done."),
        TurnEnd::Refused => format!("The model of the child {id} refused to go on."),
        TurnEnd::Failed(fault) => format!("The child {id} could not go on: {fault}."),
    };
    let brief = Brief::of(events.iter().copied());
    let mut content = vec![Block::text(format!(
        "{how} {}",
        did(turn, brief.as_ref(), &opened.cwd)
    ))];
    let said = last_words(turn);
    let is_reader = brief.is_some_and(|brief| brief.role.as_deref() == Some(READER));
    if !said.is_empty() {
        content.push(Block::text(if is_reader {
            findings(&said, &opened.cwd)
        } else {
            said
        }));
    }
    content.extend(undecided(&glance).map(Block::text));
    Some(Answer {
        id: ItemId(format!("{id}#{}", end.seq)),
        content,
    })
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

/// What it chose without being told to, and what it still asks: its own words may leave that out.
fn undecided(glance: &Glance) -> Option<String> {
    let now = glance.out();
    let chose = now.assumed.iter().map(|one| {
        format!(
            "- It asked \"{}\" and went on with: {}.",
            one.ask.title,
            one.ask.say(&one.value)
        )
    });
    let open = now
        .asks
        .iter()
        .map(|open| format!("- It still asks: {}", open.ask.title));
    let lines: Vec<String> = chose.chain(open).collect();
    (!lines.is_empty()).then(|| format!("What it left to others:\n{}", lines.join("\n")))
}

/// What a child asks that another session may decide, each once: a permission is the user's to give,
/// and with what can be undone it has gone on.
#[must_use]
pub fn questions(child: &SessionId, events: &[&Event]) -> Vec<Answer> {
    let now = Glance::of(events.iter().copied()).out();
    let asks = now.asks.into_iter().map(|open| open.ask);
    asks.filter(|ask| is_for_a_session(ask) && !ask.undoable)
        .map(|ask| Answer {
            id: ItemId::of_question(child, &ask.id),
            content: vec![Block::text(question(child, &ask))],
        })
        .collect()
}

/// Whether a session may answer this. Nothing secret goes through a model.
#[must_use]
pub fn is_for_a_session(ask: &Ask) -> bool {
    match &ask.want {
        Want::Form { fields } => fields.iter().all(|f| !matches!(f.is, FieldKind::Secret)),
        Want::Text => true,
        Want::Permit { .. } | Want::Other(_) => false,
    }
}

fn question(child: &SessionId, ask: &Ask) -> String {
    let meanwhile = if ask.stops == Stops::All {
        "waits for the answer"
    } else {
        "goes on with its other work"
    };
    let mut lines = vec![format!(
        "The child {child} asks, and {meanwhile}: {}",
        ask.title
    )];
    lines.extend(Some(say_all(&ask.why)).filter(|why| !why.is_empty()));
    let options = match &ask.want {
        Want::Form { fields } => fields.as_slice(),
        _ => &[],
    };
    for field in options {
        if let FieldKind::Choice { options, .. } = &field.is {
            lines.extend(options.iter().map(|o| match o.help.as_str() {
                "" => format!("- {}", o.label),
                help => format!("- {}: {help}", o.label),
            }));
        }
    }
    let own = ask.recommended.as_ref().map(|value| ask.say(value));
    lines.extend(own.map(|own| format!("It would choose: {own}")));
    let name = ItemId::of_question(child, &ask.id);
    lines.push(format!("The user sees this question too, and the first answer counts. If their words to you or the work settle it, give the answer with `task` {{\"answer\": {{\"question\": \"{name}\", \"text\": ...}}}}. If only they can decide, leave it to them."));
    lines.join("\n")
}

fn last_words(turn: &[&Event]) -> String {
    let words = turn.iter().rev().find_map(|event| match &event.body {
        Body::Replied { parts, .. } => {
            let texts = parts.iter().filter_map(|part| match part {
                Part::Text { text } => Some(text.trim()),
                _ => None,
            });
            let text = texts.collect::<Vec<_>>().join("\n");
            (!text.is_empty()).then_some(text)
        }
        _ => None,
    });
    words.unwrap_or_default()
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

/// What its log shows of a turn, which its own words need not say.
fn did(turn: &[&Event], brief: Option<&Brief>, cwd: &Path) -> String {
    let mut files: Vec<&str> = Vec::new();
    let mut asked = Vec::new();
    let mut ran: Vec<String> = Vec::new();
    for event in turn {
        match &event.body {
            Body::Replied { parts, .. } => asked.extend(calls(parts)),
            Body::Ran {
                call, how, touched, ..
            } => {
                for one in touched.iter().filter(|one| !is_scratch(&one.path)) {
                    if !files.contains(&one.path.as_str()) {
                        files.push(&one.path);
                    }
                }
                let of = asked.iter().find(|asked| asked.id == *call);
                let command = of.and_then(|call| command_of(&call.name, &call.input));
                ran.extend(command.map(|command| said_of(command, how)));
            }
            _ => {}
        }
    }
    let outside: Vec<&str> = files
        .iter()
        .filter(|file| {
            brief.is_some_and(|b| !b.covers(&super::gate::act::real(&cwd.join(file)), cwd))
        })
        .copied()
        .collect();
    let listed = |all: &[String]| {
        let more = all.len().saturating_sub(NAMED);
        let from = all.len() - all.len().min(NAMED);
        let last = all.get(from..).unwrap_or_default().join(", ");
        if more == 0 {
            last
        } else {
            format!("{last} (and {more} more before)")
        }
    };
    let names: Vec<String> = files.iter().map(|&f| f.to_owned()).collect();
    let mut out = vec![match names.as_slice() {
        [] => "Its log shows no change to a file".to_owned(),
        names => format!("Its log shows changes to {}", listed(names)),
    }];
    if !outside.is_empty() {
        out.push(format!(
            "outside what it was to change: {}",
            outside.join(", ")
        ));
    }
    out.push(match ran.as_slice() {
        [] => "no command".to_owned(),
        ran => format!("the commands {}", listed(ran)),
    });
    format!("{}.", out.join("; "))
}

fn said_of(command: &str, how: &RunEnd) -> String {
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

/// The way to the children, through the daemon.
#[derive(Debug, Default)]
pub struct Team {
    client: OnceLock<reqwest::Client>,
    models: Models,
}

/// What opens a child.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Start {
    pub id: SessionId,
    pub tier: String,
    /// What its harness is set to.
    pub set: serde_json::Map<String, Value>,
    pub brief: Brief,
}

impl Team {
    #[must_use]
    pub fn new(models: Models) -> Self {
        Self {
            client: OnceLock::new(),
            models,
        }
    }

    async fn post(&self, parent: &SessionId, path: &str, body: &Value) -> Result<(), String> {
        let url = format!(
            "{}/__cdeck/api/sessions/{parent}/children{path}",
            self.models.base
        );
        let client = self.client.get_or_init(|| self.models.client());
        let sent = client
            .post(url)
            .bearer_auth(&self.models.ticket)
            .json(body)
            .timeout(LIMIT)
            .send()
            .await
            .map_err(|_| "the cdeck daemon does not answer".to_owned())?;
        if sent.status().is_success() {
            return Ok(());
        }
        let said: Value = sent.json().await.unwrap_or_default();
        let why = said.pointer("/error").and_then(Value::as_str);
        Err(why.unwrap_or("the daemon refused it").to_owned())
    }

    /// Open a child and give it its first words.
    pub async fn start(
        &self,
        parent: &SessionId,
        start: &Start,
        words: &str,
    ) -> Result<(), String> {
        self.post(parent, "", &json!(start)).await?;
        self.say(parent, &start.id, words).await
    }

    pub async fn say(
        &self,
        parent: &SessionId,
        child: &SessionId,
        words: &str,
    ) -> Result<(), String> {
        let what = json!({ "do": "say", "content": [Block::text(words)] });
        self.order(parent, child, what).await
    }

    /// Stop children that nobody waits for any more, without waiting for that either.
    pub fn dismiss(self: &Arc<Self>, journal: &Journal, children: Vec<SessionId>) {
        for child in children {
            let (team, me) = (Arc::clone(self), journal.opened().id.clone());
            tokio::spawn(async move {
                if let Err(why) = team.stop(&me, &child).await {
                    tracing::warn!(%child, why, "a child was not stopped");
                }
            });
        }
    }

    pub async fn stop(&self, parent: &SessionId, child: &SessionId) -> Result<(), String> {
        self.order(parent, child, json!({ "do": "stop" })).await
    }

    /// Answer what a child asked, in words.
    pub async fn answer(
        &self,
        parent: &SessionId,
        child: &SessionId,
        ask: &AskId,
        words: &str,
    ) -> Result<(), String> {
        let what = json!({ "do": "answer", "ask": ask, "value": words });
        self.order(parent, child, what).await
    }

    async fn order(
        &self,
        parent: &SessionId,
        child: &SessionId,
        mut what: Value,
    ) -> Result<(), String> {
        if let Some(what) = what.as_object_mut() {
            what.insert("id".to_owned(), json!(OrderId::fresh()));
        }
        self.post(parent, &format!("/{child}"), &what).await
    }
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
    use crate::session::event::Fault;

    fn child(brief: &Brief) -> (Opened, Log) {
        let mut log = Log::new();
        let mut opened = log::testkit::opened("k");
        opened.cwd.clone_from(&log.cwd);
        opened.parent = Some("p".into());
        log.push(Body::Opened(opened.clone()));
        log.push(brief.told());
        log.said("Outcome: x");
        (opened, log)
    }

    fn brief(role: Option<&str>) -> Brief {
        Brief {
            outcome: "x".into(),
            evidence: "y".into(),
            paths: vec!["src".into()],
            role: role.map(str::to_owned),
        }
    }

    fn words(opened: &Opened, log: &Log) -> Option<(String, Vec<String>)> {
        let answer = answer(opened, &log.events.iter().collect::<Vec<_>>())?;
        let words = answer.content.iter().map(Block::say).collect();
        Some((answer.id.0, words))
    }

    fn end(log: &mut Log, how: TurnEnd) {
        let said = Glance::of(&log.events).unanswered().to_vec();
        log.push(Body::Ended { said, how });
    }

    #[test]
    fn an_answer_says_what_the_log_shows_beside_what_the_child_says() {
        let (opened, mut log) = child(&brief(None));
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
                "The child k has answered. Its log shows changes to src/a.rs, docs/b.md; outside what it was to change: docs/b.md; the commands `cargo test parse` (exit 101).",
                "All green."
            ]
        );
        // The next turn is another answer, of what was done in it.
        log.said("once more");
        assert_eq!(words(&opened, &log), None);
        end(&mut log, TurnEnd::Failed(Fault::new("no account has room")));
        let (id, said) = words(&opened, &log).unwrap();
        assert_eq!(id, format!("k#{}", log.events.len()));
        assert_eq!(
            said,
            [
                "The child k could not go on: no account has room. Its log shows no change to a file; no command."
            ]
        );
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
            from: "k".into(),
            about: None,
            title: "Keep the table?".into(),
            why: vec![Block::text("The report reads it.")],
            want: Want::Form {
                fields: vec![field],
            },
            recommended: Some(json!({ "answer": "Keep" })),
            undoable,
            stops,
            until_ms: None,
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
        let (opened, mut log) = child(&brief(None));
        let id = SessionId::from("k");
        let asked = |log: &Log| questions(&id, &log.events.iter().collect::<Vec<_>>());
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
                "The child k asks, and waits for the answer: Keep the table?\nThe report reads it.\n- Keep: A view.\n- Drop\nIt would choose: Keep\n"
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
                "Done.",
                "What it left to others:\n- It asked \"Keep the table?\" and went on with: Keep.\n- It still asks: Keep the table?"
            ]
        );
    }

    #[test]
    fn a_child_is_the_kind_that_its_role_or_its_paths_make_it() {
        let mut one = brief(Some("documentation"));
        assert_eq!(one.kind(), "documentation");
        one.role = None;
        assert_eq!(one.kind(), PLAIN);
        one.paths.clear();
        assert_eq!(one.kind(), LOOKER);
    }

    #[test]
    fn a_reader_is_heard_for_what_it_can_quote() {
        let (opened, mut log) = child(&brief(Some(READER)));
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
