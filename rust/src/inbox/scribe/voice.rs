//! How a session speaks in the inbox: its conversation, its name, and the posts under both.

use serde_json::{Value, json};

use crate::agui::OURS;
use crate::agui::event::{Content, Message, Object, Role};
use crate::agui::tell::interrupt;
use crate::inbox::handed::told_by;
use crate::inbox::post::{By, Post, PostId, RoomId, Stands, What};
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Event, Opened};
use crate::session::ids::{AskId, ItemId};
use crate::session::journal::NOTE;

use super::known::Known;

/// Asks beside the work, and is answered beside it.
const ASIDE: &str = "/btw ";

/// Who speaks.
#[derive(Debug)]
pub(super) struct Voice {
    pub opened: Opened,
    /// What its lead calls it, where it is a child.
    pub child: Option<String>,
}

/// The conversation of a session: that of the one whose work it goes on with.
#[must_use]
pub fn room_of(opened: &Opened) -> RoomId {
    let room = opened.room.clone();
    RoomId(room.unwrap_or_else(|| opened.root.0.clone()))
}

/// `content` as a message of AG-UI: words, and the blocks beside them where they say more.
#[must_use]
pub fn message(id: &PostId, role: Role, content: &[Block]) -> Message {
    let is_plain = |block: &Block| matches!(block, Block::Text { .. });
    let more = (!content.iter().all(is_plain)).then(|| json!({ "blocks": content }));
    Message {
        id: id.0.clone(),
        role,
        content: Some(Content::Words(say_all(content))),
        metadata: more.map(|more| Object::from_iter([(OURS.to_owned(), more)])),
        ..Message::default()
    }
}

impl Voice {
    pub fn agent(&self) -> By {
        let is_child = self.opened.parent.is_some();
        By::Agent {
            session: self.opened.root.clone(),
            child: self.child.clone().filter(|_| is_child),
        }
    }

    pub fn by(&self, author: &Author, is_assumed: bool) -> By {
        match author {
            Author::Owner { at } => By::You { at: at.clone() },
            Author::Session { session } => By::Agent {
                session: session.clone(),
                child: None,
            },
            Author::Peer(peer) => By::Agent {
                session: peer.session.clone(),
                child: None,
            },
            Author::Harness if is_assumed => self.agent(),
            Author::Harness => By::Harness,
        }
    }

    /// A post of what `event` says, in the session's own conversation.
    pub fn post(&self, event: &Event, by: By, what: What) -> Post {
        let id = PostId::of_event(&self.opened.id, event.seq);
        self.post_as(id, event, by, what)
    }

    pub fn post_as(&self, id: PostId, event: &Event, by: By, what: What) -> Post {
        let stands = Stands {
            session: self.opened.id.clone(),
            seq: event.seq,
        };
        Post {
            stands: Some(stands),
            ..Post::new(id, room_of(&self.opened), event.at_ms, by, what)
        }
    }

    pub fn tells(&self, event: &Event, content: &[Block]) -> Post {
        let id = PostId::of_event(&self.opened.id, event.seq);
        let message = message(&id, Role::Assistant, content);
        self.post(event, self.agent(), What::Message { message })
    }

    /// What the person said, and that it is in the agent's context now.
    pub fn yours(
        &self,
        event: &Event,
        (id, by, content): (&PostId, By, &[Block]),
        known: &Known<'_>,
    ) -> [Post; 2] {
        let message = message(id, Role::User, content);
        [
            Post {
                stands: None,
                ..self.post_as(id.clone(), event, by, What::Message { message })
            },
            self.taken(event, id, known),
        ]
    }

    /// The session has `of` in its context. It stands in the conversation where that was written.
    pub fn taken(&self, event: &Event, of: &PostId, known: &Known<'_>) -> Post {
        let post = self.post(event, By::Harness, What::Taken { of: of.clone() });
        let room = known.place(of).map(|(room, _)| room);
        Post {
            room: room.unwrap_or(post.room),
            ..post
        }
    }

    /// The harness itself answered a line that began with `/`.
    pub fn shown(
        &self,
        event: &Event,
        (id, asked, blocks): (&ItemId, &str, &[Block]),
        known: &Known<'_>,
    ) -> Vec<Post> {
        let by = By::You { at: String::new() };
        let id = PostId(id.0.clone());
        let Some(asked_aside) = asked.strip_prefix(ASIDE) else {
            let say = asked.to_owned();
            return vec![self.post_as(id, event, by, What::Did { say })];
        };
        let [asked, _] = self.yours(event, (&id, by, &[Block::text(asked_aside)]), known);
        let answer = Post {
            thread: Some(id.clone()),
            answers: vec![id],
            ..self.tells(event, blocks)
        };
        vec![asked, answer]
    }

    /// What `event` asks the person, or the answer to that.
    pub fn asks(&self, event: &Event, known: &Known<'_>) -> Vec<Post> {
        match &event.body {
            Body::Asked(ask) => {
                let interrupt = interrupt(ask);
                let id = PostId::of_ask(ask.id.as_str());
                vec![self.post_as(id, event, self.agent(), What::Interrupt { interrupt })]
            }
            Body::Answered {
                ask,
                by,
                value,
                assumed,
            } => {
                // The harness answers for nobody: it says what it goes on with, or closes it.
                if *by == Author::Harness && !assumed {
                    let why = value.get("deny").and_then(Value::as_str);
                    return vec![self.withdrawn(event, ask.to_string(), why)];
                }
                let by = self.by(by, *assumed);
                vec![self.answered(event, (ask, value), by, *assumed, known)]
            }
            Body::Closed => {
                let why = Some("The session has ended.");
                let open = known.unanswered().into_iter().enumerate();
                open.map(|(n, id)| Post {
                    id: PostId::of_part(&self.opened.id, event.seq, n),
                    ..self.withdrawn(event, id, why)
                })
                .collect()
            }
            _ => Vec::new(),
        }
    }

    fn answered(
        &self,
        event: &Event,
        (id, value): (&AskId, &Value),
        by: By,
        assumed: bool,
        known: &Known<'_>,
    ) -> Post {
        let ask = known.ask(id);
        let say = ask.map_or_else(|| value.to_string(), |ask| ask.say(value));
        let what = What::Resume {
            interrupt_id: id.to_string(),
            payload: value.clone(),
            say,
            assumed,
        };
        self.post(event, by, what)
    }

    /// What is told to the person beside a conversation: that a note is known.
    pub fn tells_beside(&self, event: &Event) -> Vec<Post> {
        match &event.body {
            Body::Told { key, value, .. } if key == NOTE => {
                let of = value.as_str().and_then(told_by);
                let taken = of.map(|of| self.post(event, By::Harness, What::Taken { of }));
                taken.into_iter().collect()
            }
            _ => Vec::new(),
        }
    }
}
