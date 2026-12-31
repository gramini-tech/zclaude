//! The inbox as a person and the sessions fill it: what of a log is said in it, what a
//! conversation comes to from there, and what goes back to a session.

mod chats;
mod handing;
mod saying;

use serde_json::{Value, json};

use super::chat::Chat;
use super::post::{By, Post, PostId, RoomId, What};
use super::room::looks::{About, Look};
use super::scribe::{Scribe, message};
use crate::agui::event::Role;
use crate::session::ask::{Ask, Stops, Want};
use crate::session::block::Block;
use crate::session::event::{Author, Body, Event, Fault, Opened, Part, Stop, TurnEnd};
use crate::session::ids::ItemId;
use crate::session::log::testkit::opened;

/// So late that no test's clock is before it.
const NOW: u64 = 9_000_000;

fn owner() -> Author {
    Author::Owner {
        at: "terminal".into(),
    }
}

fn you() -> By {
    By::You {
        at: "console".into(),
    }
}

/// One session that is written about in the inbox of the machine `den`.
struct Told {
    _dir: tempfile::TempDir,
    chat: Chat,
    scribe: Scribe,
    seq: u64,
}

impl Told {
    fn new() -> Self {
        Self::of(opened("s1"), None)
    }

    fn of(opened: Opened, child: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let chat = Chat::open(dir.path().join("inbox"), "den", "home").unwrap();
        let child = child.map(ToOwned::to_owned);
        Self {
            _dir: dir,
            chat,
            scribe: Scribe::of(opened, child, String::new()),
            seq: 1,
        }
    }

    /// The log goes on with `body`; what that posts.
    fn logs(&mut self, body: Body) -> Vec<Post> {
        self.seq += 1;
        let event = Event {
            seq: self.seq,
            at_ms: self.seq * 1000,
            ms: None,
            body,
        };
        let posts = self.scribe.take(&event, &self.chat);
        self.chat.post(posts.clone()).unwrap();
        posts
    }

    fn says(&mut self, id: &str, words: &str) {
        self.logs(Body::Said {
            id: id.into(),
            by: owner(),
            content: vec![Block::text(words)],
        });
    }

    fn replies(&mut self, words: &str) -> Vec<Post> {
        self.logs(Body::Replied {
            id: ItemId::fresh(),
            upto: 0,
            parts: vec![Part::Text { text: words.into() }],
            stop: Stop::Done,
            request: None,
            kept: None,
        })
    }

    fn ends(&mut self, said: &[&str], how: TurnEnd) -> Vec<Post> {
        self.logs(Body::Ended {
            said: said.iter().map(|id| ItemId::from(*id)).collect(),
            how,
        })
    }

    fn asks(&mut self, id: &str) {
        self.logs(Body::Asked(asks(id)));
    }

    /// The person writes `what` as the post `id`.
    fn writes(&self, id: &str, what: What) -> PostId {
        let post = written(id, what);
        let id = post.id.clone();
        assert_eq!(self.chat.post(vec![post]).unwrap(), 1);
        id
    }

    fn about(&self, id: &str) -> About {
        let about = |room: &super::room::Room| room.about(&id.into(), NOW);
        self.chat.room(&"s1".into(), about).unwrap()
    }

    fn is(&self, id: &str, look: Look) -> bool {
        self.about(id).is.contains(&look)
    }

    /// The conversation as a list shows it.
    fn head(&self) -> Value {
        head(&self.chat, "s1")
    }

    /// The words of all that is to be seen in it.
    fn seen(&self) -> Vec<String> {
        let shown = self.chat.shown(&"s1".into(), 0, NOW).unwrap();
        shown.iter().map(|one| one.post.say()).collect()
    }
}

fn head(chat: &Chat, room: &str) -> Value {
    json!(chat.room(&room.into(), |room| room.head(NOW)).unwrap())
}

fn asks(id: &str) -> Ask {
    Ask {
        id: id.into(),
        from: "s1".into(),
        about: None,
        title: "Which port?".into(),
        why: Vec::new(),
        want: Want::Text,
        recommended: Some(json!("8080")),
        undoable: false,
        stops: Stops::All,
        until_ms: None,
    }
}

/// What the person writes, late in the day.
fn written(id: &str, what: What) -> Post {
    let room: RoomId = "s1".into();
    let at_ms = NOW - 1000 + id.len() as u64;
    Post::new(id.into(), room, at_ms, you(), what)
}

fn words(id: &str, words: &str) -> What {
    What::Message {
        message: message(&id.into(), Role::User, &[Block::text(words)]),
    }
}
