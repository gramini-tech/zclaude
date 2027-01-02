//! A session made of calls and their results, with the files' states in real piles.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::Work;
use crate::session::block::Block;
use crate::session::event::{Author, Body, Call, Event, Part, RunEnd, Stop, Touched, TurnEnd, Was};
use crate::session::ids::{CallId, ItemId};
use crate::session::pile::Piles;

pub struct Log {
    pub dir: tempfile::TempDir,
    pub cwd: PathBuf,
    pub piles: Piles,
    pub events: Vec<Event>,
}

impl Log {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cwd = crate::model::spelling::real(dir.path())
            .unwrap()
            .join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let piles = Piles::of(&dir.path().join("session"));
        Self {
            dir,
            cwd,
            piles,
            events: vec![],
        }
    }

    pub fn work(&self) -> Work<'_> {
        Work::new(&self.events, &self.piles, &self.cwd)
    }

    pub fn push(&mut self, body: Body) {
        let seq = self.events.len() as u64 + 1;
        self.events.push(Event {
            seq,
            at_ms: seq * 1000,
            ms: None,
            body,
        });
    }

    /// What happened last took so long.
    pub fn took(&mut self, ms: u64) {
        self.events.last_mut().unwrap().ms = Some(ms);
    }

    pub fn said(&mut self, text: &str) {
        self.push(Body::Said {
            id: ItemId::fresh(),
            by: Author::Owner {
                at: "terminal".into(),
            },
            content: vec![Block::text(text)],
        });
    }

    pub fn replied(&mut self, text: &str) {
        self.push(Body::Replied {
            id: ItemId::fresh(),
            upto: 0,
            parts: vec![Part::Text { text: text.into() }],
            stop: Stop::Done,
            request: None,
            kept: None,
            used: None,
        });
    }

    pub fn ended(&mut self) {
        self.push(Body::Ended {
            said: vec![],
            how: TurnEnd::Done,
        });
    }

    pub fn asked(&mut self, name: &str, input: Value) -> CallId {
        let id = CallId(format!("call{}", self.events.len() + 1));
        self.push(Body::Replied {
            id: ItemId::fresh(),
            upto: 0,
            parts: vec![Part::Call(Call {
                id: id.clone(),
                name: name.into(),
                input,
            })],
            stop: Stop::Calls,
            request: None,
            kept: None,
            used: None,
        });
        id
    }

    pub fn ran(&mut self, call: &CallId, how: RunEnd, shown: &str, touched: Vec<Touched>) {
        self.push(Body::Ran {
            call: call.clone(),
            how,
            shown: vec![Block::text(shown)],
            full: None,
            touched,
        });
    }

    pub fn was(&self, text: Option<&str>) -> Was {
        text.map_or(Was::Absent, |t| {
            Was::Kept(self.piles.keep(t.as_bytes()).unwrap())
        })
    }

    pub fn touched(&self, path: &str, before: Option<&str>, after: Option<&str>) -> Touched {
        Touched {
            path: path.into(),
            before: self.was(before),
            after: self.was(after),
        }
    }

    /// A command that ended with `code`.
    pub fn shell(&mut self, run: &str, code: i32, shown: &str) -> CallId {
        let id = self.asked("shell", json!({ "run": run }));
        let how = if code == 0 {
            RunEnd::Ok
        } else {
            RunEnd::Failed { exit: Some(code) }
        };
        self.ran(&id, how, shown, vec![]);
        id
    }

    /// An edit that took a file from `before` to `after`.
    pub fn edit(&mut self, path: &str, before: Option<&str>, after: &str) -> CallId {
        let input = json!({ "changes": [{ "path": path, "create": after }] });
        let id = self.asked("edit", input);
        let touched = vec![self.touched(path, before, Some(after))];
        self.ran(&id, RunEnd::Ok, "", touched);
        id
    }
}
