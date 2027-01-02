//! Rolling the window. When the next request would not fit, the conversation is folded up: what
//! the person said stays word for word, the last stretch stays as it was, and a summary stands
//! for the rest, beside the model's own words and what it did. The log keeps everything.

use std::ops::ControlFlow;

use super::cancel::Cancel;
use super::drive::{Drive, Request};
use super::model::NoReply;
use std::collections::BTreeSet;

use course::course;

use super::window::{Message, Role, Window, carried_out, fact, weight, words};
use crate::native::team::Brief;
use crate::session::event::{Body, Event, calls};
use crate::session::handoff::{numbered, said_until};
use crate::session::list::{How, Item};
use crate::session::reading::Glance;

mod course;

/// What stays as it was at the end, in tokens.
const TAIL: usize = 20_000;
/// The last exchange stays even when it is larger, up to this.
const TAIL_MAX: usize = 60_000;
/// Bytes a token has, at the least: an estimate must not come out too small.
pub const TOKEN: usize = 3;

/// About how many tokens a text of so many bytes is.
#[must_use]
pub const fn tokens(bytes: usize) -> u64 {
    (bytes / TOKEN) as u64
}
/// Files named at most.
const FILES: usize = 60;

/// Asks for the summary. The request is the normal one with this after it, so that all of it but
/// this is read from the cache.
const ASK: &str = "This conversation is about to be folded up to make room: you will go on with your summary, the user's own messages word for word, what you wrote between your calls with a line for each command and edit, and the last few exchanges. Write that summary now, as text and without calling a tool. Say what whoever goes on cannot find out from the files: what was decided and why; what was tried and ruled out, and what showed it; the state of the work, file by file where it matters; what is running; what was being done just now, the next step, and what is left after it. Give exact names, paths, commands and values. Leave out what no longer matters.";

/// Asks for the summary, with what the person and their hooks want it to hold.
#[must_use]
pub fn asked(besides: &[String]) -> String {
    if besides.is_empty() {
        return ASK.to_owned();
    }
    format!(
        "{ASK}\n\nThe user wants this of it too:\n{}",
        besides.join("\n")
    )
}

const INTRO: &str = "The conversation so far was folded up to make room. All of it is still in the session's log; this is what you go on with.";

/// What stands for the conversation that was folded up.
#[derive(Debug, PartialEq, Eq)]
pub enum Summary {
    /// The model's.
    Own(String),
    /// That of the session's lead, which may be empty.
    Leads(String),
    /// The model had none to give.
    None,
}

impl Summary {
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Own(text) | Self::Leads(text) => Some(&**text).filter(|text| !text.is_empty()),
            Self::None => None,
        }
    }

    const fn head(&self) -> &'static str {
        match self {
            Self::Own(_) => "Your own summary of the work until then:",
            Self::Leads(text) if text.is_empty() => {
                "The session that leads you had it folded up and gave no summary. Find out how things stand from the files, git and your list before you go on."
            }
            Self::Leads(_) => {
                "The session that leads you had it folded up. What it says of the work until then:"
            }
            Self::None => {
                "No summary could be made. Find out how things stand from the files, git and the session's list before you go on."
            }
        }
    }
}

/// The messages that the next window opens with. `events` are those that still count;
/// `messages` is the window up to now. Without a summary it says so.
#[must_use]
pub fn carried(events: &[&Event], messages: &[Message], summary: &Summary) -> String {
    let tail = tail_of(messages);
    // A reply knows how far its request read: what was said up to there is not in the tail.
    let upto = tail.first().map_or(u64::MAX, |m| m.upto);
    let mut blocks = vec![fact(INTRO)];
    let said = numbered(&said_until(events, upto));
    if !said.is_empty() {
        blocks.push(fact("What the user said until then, word for word:"));
        blocks.push(words(&said));
    }
    blocks.push(fact(summary.head()));
    blocks.extend(summary.text().map(|summary| words(summary.trim())));
    let own = course(events, upto);
    if !own.is_empty() {
        blocks.push(fact(
            "What you wrote and did until then, in order, without what you read. It was so when you wrote it: look before you build on it. A number such as #12 opens that output with `look`.",
        ));
        blocks.push(words(&own));
    }
    let rest = standing(events);
    if !rest.is_empty() {
        blocks.push(fact(&rest));
    }
    if tail.is_empty() {
        blocks.push(fact("Go on with the work."));
    }
    let mut all = vec![Message {
        role: Role::User,
        blocks,
        upto: 0,
        kept: None,
    }];
    all.extend(tail.iter().cloned());
    carried_out(&all)
}

/// What the next attempt at `item` starts from: `again`, which says what is wrong and how to go about
/// it, the request, the item with what its check printed last, and which files were changed. The
/// conversation of the attempt before stays out, since a model that has it repeats what it says.
#[must_use]
pub fn afresh(events: &[&Event], item: &Item, again: &str, printed: &str) -> String {
    let mut blocks = vec![
        fact(again),
        fact("The conversation of the attempt before is in the session's log and not here."),
    ];
    let said = numbered(&said_until(events, u64::MAX));
    if !said.is_empty() {
        blocks.push(fact("What you were asked, word for word:"));
        blocks.push(words(&said));
    }
    if let Some(Body::Told { text, .. }) =
        Brief::of(events.iter().copied()).map(|brief| brief.told(&item.add))
    {
        blocks.push(fact(&text));
    }
    blocks.push(fact(&known(item)));
    if !printed.trim().is_empty() {
        blocks.push(fact("What the check printed last:"));
        blocks.push(words(printed.trim()));
    }
    let rest = standing(events);
    if !rest.is_empty() {
        blocks.push(fact(&rest));
    }
    carried_out(&[Message {
        role: Role::User,
        blocks,
        upto: 0,
        kept: None,
    }])
}

/// What is to be done, how that is found out, and what was said of it so far.
fn known(item: &Item) -> String {
    let check = item.add.check().and_then(How::command);
    let check = check.map(|check| format!(" Its check is `{check}`."));
    let said = item
        .status
        .iter()
        .map(|status| format!(" The last that was said of how far it is: {}.", status.text));
    let tried = item.add.tried.iter();
    let tried = tried.map(|tried| format!(" Tried before that: {tried}."));
    let all = check.into_iter().chain(said).chain(tried);
    let all: String = all.collect();
    format!("What is to be done: {} {}.{all}", item.id, item.text())
}

/// The last messages that fit, from a reply on, so that every call in them has its result.
fn tail_of(messages: &[Message]) -> &[Message] {
    let mut size = 0;
    let mut from = messages.len();
    for (at, message) in messages.iter().enumerate().rev() {
        size += message.blocks.iter().map(|b| weight(b)).sum::<usize>() / TOKEN;
        let is_first = from == messages.len();
        if size > if is_first { TAIL_MAX } else { TAIL } {
            break;
        }
        if message.role == Role::Assistant {
            from = at;
        }
    }
    messages.get(from..).unwrap_or_default()
}

/// The files that were changed, the last ones last, and the skills that were opened.
fn used<'a>(events: &[&'a Event]) -> (Vec<&'a str>, BTreeSet<&'a str>) {
    let mut files: Vec<&str> = Vec::new();
    let mut skills = BTreeSet::new();
    for event in events {
        match &event.body {
            Body::Ran { touched, .. } => {
                for one in touched {
                    files.retain(|path| *path != one.path);
                    files.push(&one.path);
                }
            }
            Body::Replied { parts, .. } => skills.extend(
                calls(parts)
                    .filter(|call| call.name == "more")
                    .filter_map(|call| call.input.get("skill")?.as_str()),
            ),
            _ => {}
        }
    }
    (files, skills)
}

/// What is open, changed and in use, from the events.
fn standing(events: &[&Event]) -> String {
    let glance = Glance::of(events.iter().copied());
    let (files, skills) = used(events);
    let parts = [
        open(&glance, events),
        settled(&glance, events),
        at_work(&glance),
        wakes(&glance),
        changed(files),
        opened(&skills.into_iter().collect::<Vec<_>>()),
    ];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    parts.join("\n\n")
}

/// `title` over `lines`; nothing where there are none.
fn under(title: &str, lines: &[String]) -> Option<String> {
    (!lines.is_empty()).then(|| format!("{title}:\n{}", lines.join("\n")))
}

fn open(glance: &Glance, events: &[&Event]) -> Option<String> {
    let now_ms = events.last().map_or(0, |event| event.at_ms);
    let lines = glance.list().at(now_ms).open_lines();
    under("Open on the session's list, by urgency", &lines)
}

/// A child reads it in its brief.
fn settled(glance: &Glance, events: &[&Event]) -> Option<String> {
    let frame = glance.list().frame();
    let frame = frame.filter(|_| Brief::of(events.iter().copied()).is_none())?;
    Some(format!(
        "What product settled for what you work on:\n{frame}"
    ))
}

fn at_work(glance: &Glance) -> Option<String> {
    let children = glance.children().iter();
    let at_work: Vec<String> = children
        .filter(|(_, child)| child.at_work)
        .map(|(id, child)| format!("- {} ({id}): {}", child.name, child.outcome))
        .collect();
    under("Children at work", &at_work)
}

fn wakes(glance: &Glance) -> Option<String> {
    let laters = glance.laters().values();
    let wakes: Vec<String> = laters
        .map(|later| match &later.again {
            Some(again) => format!(
                "- {}, every {}: {}",
                later.series(),
                again.every,
                later.prompt
            ),
            None => format!("- {}: {}", later.id, later.prompt),
        })
        .collect();
    under("Wakes that you have set", &wakes)
}

fn changed(mut files: Vec<&str>) -> Option<String> {
    let last = files.split_off(files.len().saturating_sub(FILES));
    (!last.is_empty()).then(|| format!(
        "Files changed in this session, the last ones last: {}. What you knew of their content is gone: read a file again before you change it.",
        last.join(", ")
    ))
}

fn opened(skills: &[&str]) -> Option<String> {
    (!skills.is_empty()).then(|| {
        format!(
            "Skills in use: {}. Open each again with `more` before you go on with what it is for.",
            skills.join(", ")
        )
    })
}

/// Ask for a summary, once more when nothing came. None when the model has none to give; a break
/// when it was stopped.
pub async fn summary<'a>(
    drive: &mut Drive,
    window: &mut Window,
    request: impl Fn() -> Request<'a>,
    cancel: &Cancel,
) -> ControlFlow<(), Option<String>> {
    for _ in 0..2 {
        match drive.quietly(window, &request(), cancel).await {
            Ok(Some(summary)) => return ControlFlow::Continue(Some(summary)),
            Ok(None) => {}
            Err(NoReply::Cancelled(_)) => return ControlFlow::Break(()),
            Err(NoReply::TooLong | NoReply::Program(_)) => break,
            Err(NoReply::Failed(fault)) => {
                tracing::warn!(%fault, "no summary of the conversation");
            }
        }
    }
    ControlFlow::Continue(None)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::session::block::Block;
    use crate::session::event::{Author, Call, Part, RunEnd, Stop, Touched, Was};
    use crate::session::list::{Added, ListChange};

    fn event(seq: u64, body: Body) -> Event {
        Event {
            seq,
            at_ms: seq,
            ms: None,
            body,
        }
    }

    fn said(seq: u64, text: &str) -> Event {
        event(
            seq,
            Body::Said {
                id: format!("s{seq}").as_str().into(),
                by: Author::Owner { at: "t".into() },
                content: vec![Block::text(text)],
            },
        )
    }

    fn message(role: Role, text: &str, upto: u64) -> Message {
        Message {
            role,
            blocks: vec![words(text)],
            upto,
            kept: None,
        }
    }

    #[test]
    fn every_word_of_the_person_stays_once_with_what_is_open_and_in_use() {
        let skill = Part::Call(Call {
            id: "c".into(),
            name: "more".into(),
            input: json!({"skill": "plan"}),
        });
        let events = [
            said(1, "Never touch the vault."),
            event(
                2,
                Body::Replied {
                    id: "r".into(),
                    upto: 1,
                    parts: vec![skill],
                    stop: Stop::Calls,
                    request: None,
                    kept: None,
                    used: None,
                },
            ),
            event(
                3,
                Body::Ran {
                    call: "c".into(),
                    how: RunEnd::Ok,
                    shown: vec![],
                    full: None,
                    touched: vec![Touched {
                        path: "a.rs".into(),
                        before: Was::Absent,
                        after: Was::Absent,
                    }],
                },
            ),
            event(
                4,
                Body::listed("i1", ListChange::Add(Added::new("Fix the login"))),
            ),
            said(5, "And this."),
        ];
        let events: Vec<&Event> = events.iter().collect();
        let long = "x".repeat(TAIL * TOKEN);
        let messages = [
            message(Role::User, "Never touch the vault.", 1),
            message(Role::Assistant, &long, 1),
            message(Role::User, "result", 4),
            message(Role::Assistant, "ok", 4),
            message(Role::User, "And this.", 5),
        ];
        let text = carried(&events, &messages, &Summary::Own("We are half way.".into()));
        assert_eq!(text.matches("Never touch the vault.").count(), 1);
        assert_eq!(text.matches("And this.").count(), 1);
        for part in [
            "We are half way.",
            "i1 (5) Fix the login: new",
            "a.rs",
            "Skills in use: plan",
        ] {
            assert!(text.contains(part), "{part}");
        }
        assert!(text.starts_with(r#"[["user",["#));
        assert_eq!(text.matches(r#"["assistant",["#).count(), 1);
        assert!(!text.contains(&long));
        assert!(carried(&events, &messages, &Summary::None).contains("No summary could be made"));
    }

    #[test]
    fn a_last_exchange_that_is_larger_than_the_rest_may_be_stays() {
        let large = "x".repeat(2 * TAIL * TOKEN);
        let messages = [
            message(Role::User, "go", 1),
            message(Role::Assistant, "look", 1),
            message(Role::User, &large, 3),
        ];
        assert_eq!(tail_of(&messages).len(), 2);
        let huge = "x".repeat(4 * TAIL * TOKEN);
        let messages = [
            message(Role::Assistant, "look", 1),
            message(Role::User, &huge, 3),
        ];
        assert!(tail_of(&messages).is_empty());
        let text = carried(&[], &messages, &Summary::None);
        assert!(text.contains("Go on with the work."));
    }
}
