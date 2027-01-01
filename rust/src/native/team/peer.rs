//! What a session says at the end of its work to the main agents that asked it.

use super::asks::undecided;
use super::{Turn, did, ended, words};
use crate::native::recover::in_background;
use crate::session::block::Block;
use crate::session::event::{Author, Body, Event, Later, Opened, TurnEnd};
use crate::session::fleet::Peer;
use crate::session::reading::Glance;

/// The last words of a session, for whoever waits for them.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// The event that ended the turn.
    pub seq: u64,
    /// How the turn ended, and what the log shows of it.
    pub ended: String,
    pub content: Vec<Block>,
    /// Nothing of it goes on, so nobody waits for more.
    pub is_last: bool,
    /// Who asked, and in which event.
    pub to: Vec<(u64, Peer)>,
}

/// The main agents that asked after event `after`, each once.
fn askers(events: &[&Event], after: u64) -> Vec<(u64, Peer)> {
    let mut all: Vec<(u64, Peer)> = Vec::new();
    for event in events.iter().filter(|event| event.seq > after) {
        if let Body::Said {
            by: Author::Peer(peer),
            ..
        } = &event.body
            && peer.reply
        {
            all.retain(|(_, one)| (&one.machine, &one.session) != (&peer.machine, &peer.session));
            all.push((event.seq, peer.clone()));
        }
    }
    all
}

/// Whether more is to come by itself: a child of it is at work, or a wake that comes once.
fn goes_on(glance: &Glance) -> bool {
    let is_once = |later: &Later| later.every_ms.is_none() && later.again.is_none();
    glance.children().values().any(|child| child.at_work) || glance.laters().values().any(is_once)
}

const fn is_over(how: &TurnEnd, runs: usize) -> bool {
    matches!(how, TurnEnd::Done) && runs == 0
}

fn still(runs: usize) -> String {
    match runs {
        0 => String::new(),
        1 => " A command of it still runs.".to_owned(),
        n => format!(" {n} commands of it still run."),
    }
}

/// The answer of a session to those that asked after event `after`. `None` while it is at work, a
/// child of it is, or it is to be woken once more. What it did is told beside its words where its
/// log holds that.
#[must_use]
pub fn reply(opened: &Opened, events: &[&Event], after: u64, logs_its_work: bool) -> Option<Reply> {
    let to = Some(askers(events, after)).filter(|to| !to.is_empty())?;
    let glance = Some(Glance::of(events.iter().copied())).filter(|glance| !goes_on(glance))?;
    let Turn {
        seq,
        events: turn,
        how,
    } = Turn::last(&glance, events)?;
    let runs = in_background(events).len();
    let still = still(runs);
    let did = logs_its_work.then(|| did(turn, None, glance.list(), &[], &opened.cwd));
    let shown = [Some(ended("It", how)), did];
    let shown: Vec<String> = shown.into_iter().flatten().collect();
    let said = words(turn, how, None, &opened.cwd);
    let left = undecided(&glance);
    Some(Reply {
        seq,
        ended: format!("{}{still}", shown.join(" ")),
        content: said.into_iter().chain(left).map(Block::text).collect(),
        is_last: is_over(how, runs),
        to,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::native::opinion::testkit::Log;
    use crate::session::event::RunEnd;

    fn peer(session: &str, reply: bool) -> Author {
        Author::Peer(Peer {
            machine: "m".into(),
            session: session.into(),
            name: format!("den/{session}"),
            reply,
        })
    }

    fn asks(log: &mut Log, by: Author) {
        let content = vec![Block::text("Count them.")];
        log.push(Body::Said {
            id: format!("s{}", log.events.len()).as_str().into(),
            by,
            content,
        });
    }

    fn ends(log: &mut Log, how: TurnEnd) {
        let said = Glance::of(&log.events).unanswered().to_vec();
        log.push(Body::Ended { said, how });
    }

    #[test]
    fn who_asked_hears_the_end_of_the_work_once_nothing_is_open() {
        let opened = Opened::here("k".into(), "native", "/work".into());
        let mut log = Log::new();
        let read = |log: &Log, after| {
            let events: Vec<&Event> = log.events.iter().collect();
            reply(&opened, &events, after, true)
        };
        asks(&mut log, peer("a", false));
        asks(&mut log, peer("a", true));
        asks(&mut log, peer("b", true));
        asks(&mut log, peer("a", true));
        assert_eq!(read(&log, 0), None, "it is at work");
        let call = log.asked("shell", json!({ "run": "./count" }));
        log.ran(&call, RunEnd::Ok, "7", vec![]);
        ends(
            &mut log,
            TurnEnd::Failed(crate::session::event::Fault::new("no room")),
        );
        let first = read(&log, 0).unwrap();
        let named = |reply: &Reply| -> Vec<String> {
            reply.to.iter().map(|(_, peer)| peer.name.clone()).collect()
        };
        assert_eq!(named(&first), ["den/b", "den/a"]);
        assert!(
            first.ended.starts_with("It could not go on: no room."),
            "{}",
            first.ended
        );
        assert!(first.ended.contains("`./count`") && !first.is_last);
        ends(&mut log, TurnEnd::Done);
        let last = read(&log, 0).unwrap();
        assert!(last.is_last && last.seq > first.seq);
        let upto = last.to.iter().map(|(at, _)| *at).max().unwrap();
        assert_eq!(read(&log, upto), None, "everybody has been answered");
        // A person's question is nobody else's.
        log.said("And now?");
        ends(&mut log, TurnEnd::Done);
        assert_eq!(read(&log, upto), None);
    }

    #[test]
    fn a_wake_to_come_is_waited_for_unless_it_comes_again_and_again() {
        let opened = Opened::here("k".into(), "native", "/work".into());
        for (every_ms, is_told) in [(None, false), (Some(60_000), true)] {
            let mut log = Log::new();
            asks(&mut log, peer("a", true));
            log.push(Body::Later(Later {
                id: "w".into(),
                due_ms: 9,
                prompt: "Look again".into(),
                check: None,
                every_ms,
                again: None,
            }));
            ends(&mut log, TurnEnd::Done);
            let events: Vec<&Event> = log.events.iter().collect();
            assert_eq!(reply(&opened, &events, 0, true).is_some(), is_told);
        }
    }
}
