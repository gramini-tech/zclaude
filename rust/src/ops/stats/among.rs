//! What the main agents of the fleet wrote to the sessions here, and what became of the work that
//! they handed to them. Each machine counts what its own sessions heard and did.

use std::collections::BTreeMap;

use super::{column, group, number};
use crate::model::paths::Home;
use crate::native::compact::tokens;
use crate::session::block::{Block, Cell, Unit, say_all};
use crate::session::event::{Author, Body, Event, TurnEnd};
use crate::session::ids::SessionId;
use crate::session::log;
use crate::session::reading::Reading;

/// What one session heard from others, or all of them together.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Heard {
    pub letters: u64,
    tokens: u64,
    /// Whoever wrote waits for an answer.
    wants: u64,
}

impl std::ops::AddAssign for Heard {
    fn add_assign(&mut self, other: Self) {
        self.letters += other.letters;
        self.tokens += other.tokens;
        self.wants += other.wants;
    }
}

/// How the work of a session stands that another one started, in words.
pub type Work = &'static str;
const GOING: Work = "at work";

const fn stands(how: &TurnEnd) -> Work {
    match how {
        TurnEnd::Done => "done",
        TurnEnd::Stopped => "stopped",
        TurnEnd::Refused | TurnEnd::Failed(_) => "failed",
    }
}

/// Reads both out of one log.
#[derive(Debug, Default)]
pub struct Among {
    heard: Heard,
    work: Option<Work>,
}

impl Reading for Among {
    type Out = (Heard, Option<Work>);

    fn take(&mut self, event: &Event) {
        match &event.body {
            Body::Opened(opened) => self.work = opened.begun.as_ref().map(|_| GOING),
            Body::Said { by, content, .. } => {
                self.work = self.work.map(|_| GOING);
                if let Author::Peer(peer) = by {
                    self.heard += Heard {
                        letters: 1,
                        tokens: tokens(say_all(content).len()),
                        wants: u64::from(peer.reply),
                    };
                }
            }
            Body::Ended { how, .. } => self.work = self.work.map(|_| stands(how)),
            _ => {}
        }
    }

    fn out(&self) -> Self::Out {
        (self.heard, self.work)
    }
}

/// The sessions on this machine by the one that started them.
pub fn started_here(home: &Home) -> BTreeMap<SessionId, Vec<SessionId>> {
    let mut all: BTreeMap<SessionId, Vec<SessionId>> = BTreeMap::new();
    let dirs = std::fs::read_dir(home.sessions());
    for dir in dirs.into_iter().flatten().flatten() {
        let Ok((opened, _)) = log::ends(&dir.path(), 0) else {
            continue;
        };
        let begun = opened.begun.map(|begun| begun.by.session);
        let ours = begun.into_iter().map(|by| (by, opened.id.clone()));
        for (by, id) in ours {
            all.entry(by).or_default().push(id);
        }
    }
    all
}

pub(super) fn among(heard: Heard, works: &BTreeMap<Work, u64>) -> Option<Block> {
    let is_quiet = heard.letters == 0 && works.is_empty();
    let row = |what: &str, times: u64, tokens: Cell| {
        vec![Cell::Words(what.to_owned()), number(times), tokens]
    };
    let mut rows = vec![
        row("messages heard", heard.letters, number(heard.tokens)),
        row("of them with an answer due", heard.wants, Cell::Empty(())),
    ];
    let started = works.iter().map(|(work, count)| {
        let what = format!("sessions that one started here: {work}");
        row(&what, *count, Cell::Empty(()))
    });
    rows.extend(started);
    let table = Block::Table {
        columns: vec![
            column("what", None),
            column("times", None),
            column("about", Some(Unit::Tokens)),
        ],
        rows,
    };
    (!is_quiet).then(|| group("Main agents among themselves", vec![table]))
}
