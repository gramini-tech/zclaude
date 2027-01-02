//! What a session leaves to the one that goes on with its work on another harness or account:
//! what the person said, word for word, the open list, and how it went at the end. No model is
//! asked for it, since the one that was used may be out of reach, and that is often the reason.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::block::{Block, say_all};
use super::event::{Author, Body, Event, Later, Listed, Opened, RunEnd, TurnEnd, calls};
use super::ids::ItemId;
use super::list::{Added, Changed, ListChange};
use super::options::{Chosen, EFFORT, MODE};
use super::reading::{Glance, live, read};

/// The fact that holds what was said before; it outlives every window.
pub const SAID: &str = "moved.said";
/// The fact that holds the end of the work before.
const LAST: &str = "moved.last";
/// How much of the end goes along, in bytes: about 20,000 tokens.
const LAST_MAX: usize = 60_000;
/// How much of one step in it.
const STEP_MAX: usize = 6_000;

/// The events that a session starts with when it goes on with the work of `from`, whose log
/// holds `events` with nothing pointing elsewhere.
#[must_use]
pub fn left_by(from: &Opened, events: &[Event]) -> Vec<Body> {
    let chosen = read::<Chosen>(events);
    let events = live(events);
    let glance = Glance::of(events.iter().copied());
    let at_ms = events.last().map_or(0, |event| event.at_ms);
    let open = glance.list().at(at_ms).still_open().into_iter();
    let open = open.map(|(id, added)| Body::listed(id, ListChange::Add(added)));
    let mut out: Vec<Body> = open.collect();
    // A team that may only plan does not get to change things by moving. The tier is in what
    // opens the new session.
    let kept = [(MODE, chosen.mode), (EFFORT, chosen.effort)];
    let values: BTreeMap<String, Value> = kept
        .into_iter()
        .filter_map(|(key, word)| Some((key.to_owned(), json!(word?))))
        .collect();
    if !values.is_empty() {
        out.push(Body::Set { values });
    }
    let said = said_until(&events, u64::MAX);
    out.push(Body::Told {
        key: SAID.to_owned(),
        value: json!({ "title": glance.title(), "said": said }),
        text: "You go on with work that another agent began in this folder, in a session of its own. What the user said there, word for word; it holds here too:".to_owned(),
        quoted: Some(numbered(&said)),
    });
    let last = last_of(&events);
    if !last.is_empty() {
        out.push(Body::Told {
            key: LAST.to_owned(),
            value: Value::Null,
            text: format!(
                "How that went until now, as its log has it (session {}). What you see there of files may have changed: read a file before you change it, and look at git for what was done.",
                from.id
            ),
            quoted: Some(last),
        });
    }
    out
}

/// A wake of the old session's for the new one. Where that `can` not wake, what it was for stays
/// on the list.
#[must_use]
pub fn wake(later: Later, can: bool) -> Body {
    if can {
        return Body::Later(later);
    }
    let what = match later.check {
        None => String::new(),
        Some(check) => format!(" (once `{check}` succeeds)"),
    };
    let text = format!("Left for later{what}: {}", later.prompt);
    Body::listed(later.id, ListChange::Add(Added::new(text)))
}

/// Whether the work was broken off: whoever takes it over goes on without being told to.
#[must_use]
pub fn is_unfinished(events: &[Event]) -> bool {
    let events = live(events);
    let glance = Glance::of(events.iter().copied());
    let last = events.iter().rev().find_map(|event| match &event.body {
        Body::Ended { how, .. } => Some(how),
        _ => None,
    });
    !glance.unanswered().is_empty() || matches!(last, Some(TurnEnd::Failed(_) | TurnEnd::Refused))
}

/// Everything said by whoever leads this session (the person, or the session that started it) up
/// to event `upto`, with what was said before the work moved here.
#[must_use]
pub fn said_until(events: &[&Event], upto: u64) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut parent = None;
    for event in events.iter().filter(|event| event.seq <= upto) {
        match &event.body {
            Body::Opened(opened) => parent.clone_from(&opened.parent),
            Body::Told { key, value, .. } if key == SAID => {
                let before = value.get("said").and_then(Value::as_array);
                let before = before.into_iter().flatten().filter_map(Value::as_str);
                out.extend(before.map(str::to_owned));
            }
            Body::Said { by, content, .. } if by.leads(parent.as_ref()) => {
                out.push(say_all(content));
            }
            _ => {}
        }
    }
    out
}

/// The last of `texts` that fit into so many bytes together.
#[must_use]
pub fn last_within(texts: &[String], mut room: usize) -> &[String] {
    let fits = texts.iter().rev().take_while(|text| {
        let left = room.checked_sub(text.len());
        room = left.unwrap_or(0);
        left.is_some()
    });
    texts.get(texts.len() - fits.count()..).unwrap_or_default()
}

#[must_use]
pub fn numbered(said: &[String]) -> String {
    let said = said.iter().enumerate();
    let said: Vec<String> = said.map(|(at, s)| format!("{}. {s}", at + 1)).collect();
    said.join("\n\n")
}

/// What a harness has to be told of a session that began elsewhere, where it has no way of its
/// own for facts.
#[must_use]
pub fn facts(events: &[Event]) -> Vec<Block> {
    told(live(events).into_iter().map(|event| &event.body))
}

/// A session's work so far, in words, for an agent that has lost its own record of it or never
/// had one. `None` where nothing was said or done yet.
#[must_use]
pub fn retold(opened: &Opened, events: &[Event]) -> Option<String> {
    let bodies = left_by(opened, events);
    let began = live(events).into_iter().any(|event| match &event.body {
        Body::Said { .. } | Body::Replied { .. } => true,
        Body::Told { key, .. } => key == SAID,
        _ => false,
    });
    began.then(|| {
        let words = told(bodies.iter());
        words
            .iter()
            .map(Block::say)
            .collect::<Vec<_>>()
            .join("\n\n")
    })
}

/// The facts among `bodies`, and what the list still holds.
fn told<'a>(bodies: impl Iterator<Item = &'a Body>) -> Vec<Block> {
    let mut out = Vec::new();
    let mut open: Vec<(&ItemId, &str)> = Vec::new();
    for body in bodies {
        match body {
            Body::Told { text, quoted, .. } if !text.is_empty() => {
                out.push(Block::text(text));
                out.extend(quoted.as_deref().map(Block::text));
            }
            Body::Listed(Listed { item, change, .. }) => match change {
                ListChange::Add(added) => open.push((item, &added.text)),
                ListChange::Set(Changed {
                    text: Some(text), ..
                }) => {
                    for (_, was) in open.iter_mut().filter(|(id, _)| *id == item) {
                        *was = text;
                    }
                }
                ListChange::Start | ListChange::Set(_) | ListChange::Noticed(_) => {}
                _ => open.retain(|(id, _)| *id != item),
            },
            _ => {}
        }
    }
    if !open.is_empty() {
        let open: Vec<String> = open.iter().map(|(_, text)| format!("- {text}")).collect();
        out.push(Block::text(format!("Still open:\n{}", open.join("\n"))));
    }
    out
}

/// The end of the talk, as text, as much of it as fits.
fn last_of(events: &[&Event]) -> String {
    let mut steps: Vec<String> = Vec::new();
    let mut size = 0;
    for event in events.iter().rev() {
        // What it went on with itself is cut from its front only.
        let (step, may) = match &event.body {
            Body::Told {
                key,
                quoted: Some(quoted),
                ..
            } if key == LAST => (quoted.clone(), LAST_MAX - size),
            Body::Folded { summary } => (
                format!("Its own summary of what came before:\n{summary}"),
                LAST_MAX - size,
            ),
            body => (step(body), STEP_MAX),
        };
        if step.is_empty() {
            continue;
        }
        let step = middle_cut(&step, may);
        size += step.len();
        if size > LAST_MAX {
            break;
        }
        steps.push(step);
        // A summary stands for all that came before it.
        if matches!(event.body, Body::Folded { .. }) {
            break;
        }
    }
    steps.reverse();
    steps.join("\n\n")
}

/// What happened, in words.
fn step(body: &Body) -> String {
    match body {
        Body::Said { by, content, .. } => {
            let who = match by {
                Author::Owner { .. } => "The user",
                Author::Session { .. } | Author::Peer(_) => "Another session",
                Author::Harness => "The program",
            };
            format!("{who} said:\n{}", say_all(content))
        }
        Body::Replied { parts, .. } => {
            let mut out: Vec<String> = Vec::new();
            for part in parts {
                if let super::event::Part::Text { text } = part
                    && !text.trim().is_empty()
                {
                    out.push(format!("It replied:\n{}", text.trim()));
                }
            }
            out.extend(calls(parts).map(|call| format!("It called {}: {}", call.name, call.input)));
            out.join("\n\n")
        }
        Body::Ran { how, shown, .. } => {
            let how = match how {
                RunEnd::Ok => "That gave:".to_owned(),
                RunEnd::Failed { exit: Some(exit) } => {
                    format!("That failed with exit code {exit}:")
                }
                RunEnd::Failed { exit: None } => "That failed:".to_owned(),
                RunEnd::Denied(why) => format!("That was refused: {why}"),
                RunEnd::Stopped => "That was stopped:".to_owned(),
                RunEnd::TimedOut => "That took too long and was stopped:".to_owned(),
                RunEnd::Unknown => "That was interrupted, and its effect is not known:".to_owned(),
            };
            format!("{how}\n{}", say_all(shown))
        }
        Body::Asked(ask) => format!("It asked: {}", ask.title),
        Body::Answered { value, .. } => format!("The answer: {value}"),
        Body::Ended {
            how: TurnEnd::Failed(fault),
            ..
        } => format!("Its turn ended with a fault: {fault}"),
        Body::Ended {
            how: TurnEnd::Refused,
            ..
        } => "The model it had refused to go on.".to_owned(),
        Body::Ended {
            how: TurnEnd::Stopped,
            ..
        } => "It was stopped there.".to_owned(),
        _ => String::new(),
    }
}

/// A text of at most about `max` bytes: its start and its end.
fn middle_cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let head = text.floor_char_boundary(max / 3);
    let tail = text.ceil_char_boundary(text.len() - (max - max / 3));
    format!(
        "{}\n[… {} bytes left out …]\n{}",
        text.get(..head).unwrap_or_default(),
        tail - head,
        text.get(tail..).unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::event::{Call, Fault, Part, Stop};
    use crate::session::log::testkit::opened;

    fn log(bodies: Vec<Body>) -> Vec<Event> {
        let all = std::iter::once(Body::Opened(opened("old"))).chain(bodies);
        (1..)
            .zip(all)
            .map(|(seq, body)| Event {
                seq,
                at_ms: seq,
                ms: None,
                body,
            })
            .collect()
    }

    fn said(id: &str, words: &str) -> Body {
        Body::Said {
            id: id.into(),
            by: Author::Owner { at: "deck".into() },
            content: vec![Block::text(words)],
        }
    }

    fn replied(id: &str, parts: Vec<Part>) -> Body {
        Body::Replied {
            id: id.into(),
            upto: 0,
            parts,
            stop: Stop::Done,
            request: None,
            kept: None,
            used: None,
        }
    }

    fn listed(item: &str, text: &str) -> Body {
        Body::listed(item, ListChange::Add(Added::new(text)))
    }

    #[test]
    fn your_words_and_the_open_list_go_along_through_any_number_of_moves() {
        let first = log(vec![
            said("a", "fix the test\nand never push"),
            listed("i1", "the test"),
            listed("i2", "the docs"),
            Body::listed(
                "i2",
                ListChange::Cancel {
                    why: "no docs".into(),
                },
            ),
            replied(
                "r",
                vec![
                    Part::Text {
                        text: "Looking.".into(),
                    },
                    Part::Call(Call {
                        id: "c".into(),
                        name: "look".into(),
                        input: json!({"path": "a.rs"}),
                    }),
                ],
            ),
            Body::Ran {
                call: "c".into(),
                how: RunEnd::Failed { exit: Some(2) },
                shown: vec![Block::text("no such file")],
                full: None,
                touched: vec![],
            },
            Body::Ended {
                said: vec!["a".into()],
                how: TurnEnd::Failed(Fault::new("The account is full.")),
            },
        ]);
        assert!(is_unfinished(&first));
        let mut second = left_by(&opened("old"), &first);
        assert_eq!(second[0], listed("i1", "the test"));
        second.push(said("b", "use the emulator"));
        let second = log(second);
        let third = log(left_by(&opened("new"), &second));
        let words = said_until(&live(&third), u64::MAX);
        assert_eq!(words, ["fix the test\nand never push", "use the emulator"]);
        let glance = Glance::of(&third);
        assert_eq!(glance.title(), "fix the test");
        assert_eq!(glance.list().items().len(), 1);
        let told = say_all(&facts(&third));
        for part in [
            "2. use the emulator",
            "It called look: {\"path\":\"a.rs\"}",
            "That failed with exit code 2:\nno such file",
            "The account is full.",
        ] {
            assert!(told.contains(part), "{part}: {told}");
        }
    }

    #[test]
    fn the_end_goes_along_and_a_summary_stands_for_what_came_before_it() {
        let text = |text: String| replied("r", vec![Part::Text { text }]);
        let mut all = vec![said("a", "go")];
        all.push(text("before the summary".into()));
        all.push(Body::Folded {
            summary: "it was folded".into(),
        });
        all.push(text("after it".into()));
        let last = last_of(&live(&log(all.clone())));
        assert!(last.starts_with("Its own summary") && last.ends_with("after it"));
        assert!(!last.contains("before the summary"));
        all.extend((0..40).map(|n| text(format!("{n} {}", "é".repeat(9_000)))));
        let last = last_of(&live(&log(all)));
        assert!(last.len() <= LAST_MAX + 100, "{}", last.len());
        assert!(last.contains("39 é") && !last.contains("it was folded"));
    }

    #[test]
    fn work_that_was_done_or_stopped_waits_for_a_word() {
        let ended = |how: TurnEnd| {
            log(vec![
                said("a", "go"),
                Body::Ended {
                    said: vec!["a".into()],
                    how,
                },
            ])
        };
        assert!(!is_unfinished(&ended(TurnEnd::Done)));
        assert!(!is_unfinished(&ended(TurnEnd::Stopped)));
        assert!(is_unfinished(&ended(TurnEnd::Refused)));
        assert!(is_unfinished(&log(vec![said("a", "go")])));
        assert!(!is_unfinished(&log(vec![])));
    }
}
