//! What the person writes in the inbox goes to the session that it is for, by the machine that
//! has that session, whichever one it was written on. A post that a session has not in its log is
//! given to it again when the daemon starts; its id makes a second time harmless.

use std::sync::Arc;

use futures_util::future::OptionFuture;
use tokio::sync::broadcast::error::RecvError;

use crate::agui::event::Role;
use crate::inbox::chat::Chat;
use crate::inbox::handed::{self, Handed, telling};
use crate::inbox::post::{By, Post, PostId, What};
use crate::inbox::scribe::message;
use crate::link::Links;
use crate::link::enclosed::laid_beside;
use crate::link::inbox::is_open;
use crate::model::pool;
use crate::model::time::now_ms;
use crate::router::server::Router;
use crate::router::sessions::{Given, Sessions};
use crate::session::block::Block;
use crate::session::event::Author;
use crate::session::ids::{OrderId, SessionId};
use crate::session::log;
use crate::session::order::{Refused, What as Ordered};

/// An order with an id that a second one like it would have as well.
fn order(id: String, what: Ordered) -> Given {
    Given {
        id: OrderId(id),
        at: String::new(),
        what,
    }
}

impl Links {
    /// Whether the session is one of this machine's.
    pub(super) fn has_here(&self, session: &SessionId) -> bool {
        log::dir_of(&self.home, session).is_ok_and(|dir| dir.join(log::LOG).is_file())
    }

    /// Hand on what is written in the inbox, as long as the daemon runs.
    pub(super) async fn hands_on(self: Arc<Self>, router: Arc<Router>) {
        let Some(sessions) = router.sessions.clone() else {
            return;
        };
        let mut inbox = self.inbox.subscribe();
        loop {
            let chat = is_open(&mut inbox).await;
            let mut new = chat.new_ones();
            let mut left = chat.waiting();
            let mut moved = self.moved.subscribe();
            // Some wait for a file that no machine has which is up.
            let mut some_wait = false;
            loop {
                for id in left {
                    some_wait |= !self.hand_on(&sessions, &chat, id).await;
                }
                tokio::select! {
                    post = new.recv() => left = match post {
                        Ok(post) => self.heard_of(&post),
                        Err(RecvError::Lagged(_)) => chat.waiting(),
                        Err(RecvError::Closed) => break,
                    },
                    _ = moved.changed(), if some_wait => {
                        some_wait = false;
                        left = chat.waiting();
                    }
                    _ = inbox.changed() => break,
                }
            }
        }
    }

    /// What of a new post is to be handed on. The person's words to a session here are also a sign
    /// that they are at a screen.
    fn heard_of(&self, post: &Post) -> Vec<PostId> {
        if let By::You { at } = &post.by
            && self.has_here(&SessionId(post.room.0.clone()))
        {
            self.sees_you(at, i64::try_from(post.at_ms).unwrap_or_default());
        }
        let is_to_hand_on = handed::is_to_hand_on(post);
        is_to_hand_on.then(|| post.id.clone()).into_iter().collect()
    }

    /// Whether every session here has got its part of it.
    async fn hand_on(&self, sessions: &Arc<Sessions>, chat: &Arc<Chat>, id: PostId) -> bool {
        let of = Arc::clone(chat);
        let read = pool::blocking(move || handed::of(&of, &id)).await;
        let (post, all) = match read {
            Ok(Some(read)) => read,
            Ok(None) => return true,
            Err(error) => {
                tracing::error!(%error, "a post was not read, and nobody has got it");
                return true;
            }
        };
        let mut is_done = true;
        for one in all {
            if !self.has_here(one.session()) {
                continue;
            }
            if !self.gives_files(chat, one.session(), one.content()).await {
                is_done = false;
                continue;
            }
            hand(sessions, chat, &post, self.beside(one).await).await;
        }
        is_done
    }

    /// Words with files: each as one that the session can open and change, under the name that the
    /// person's has.
    async fn beside(&self, one: Handed) -> Handed {
        let Handed::Words {
            session,
            order: id,
            content,
        } = one
        else {
            return one;
        };
        let has_files = content.iter().any(|one| matches!(one, Block::File { .. }));
        let dir = log::dir_of(&self.home, &session).ok().filter(|_| has_files);
        let laid = OptionFuture::from(dir.map(|dir| laid_beside(dir, &id, content.clone()))).await;
        let laid = laid.transpose().unwrap_or_else(|error| {
            tracing::error!(%error, "the files of a message are only in its pile");
            None
        });
        Handed::Words {
            session,
            order: id,
            content: laid.unwrap_or(content),
        }
    }
}

async fn hand(sessions: &Arc<Sessions>, chat: &Arc<Chat>, post: &Post, one: Handed) {
    let By::You { at } = &post.by else { return };
    let by = Author::Owner { at: at.clone() };
    match one {
        Handed::Words {
            session,
            order: id,
            content,
        } => {
            let says = order(id, Ordered::Say { content });
            sessions.leaves(&session, by, says).await;
        }
        Handed::Aside {
            session,
            order: id,
            text,
        } => {
            let note = order(id, Ordered::Note { text });
            sessions.lets_know(&session, by, note).await;
        }
        Handed::Answer {
            session,
            ask,
            value,
            otherwise,
        } => {
            let answers = Answers {
                sessions: Arc::clone(sessions),
                chat: Arc::clone(chat),
                post: post.id.clone(),
                session,
                by,
            };
            // It may take a while until its worker is there; others do not wait for that.
            tokio::spawn(answers.go(Ordered::Answer { ask, value }, otherwise));
        }
    }
}

/// An answer on its way to the session that asked.
struct Answers {
    sessions: Arc<Sessions>,
    chat: Arc<Chat>,
    post: PostId,
    session: SessionId,
    by: Author,
}

impl Answers {
    async fn go(self, answer: Ordered, otherwise: Vec<Block>) {
        let answer = order(self.post.0.clone(), answer);
        let taken = self.sessions.order(&self.session, self.by.clone(), answer);
        match taken.await {
            // Somebody was faster: it is told what the person would have chosen.
            Ok(Some(Err(Refused::Answered(_) | Refused::NoAsk(_)))) => {
                let words = order(telling(&self.post), Ordered::Say { content: otherwise });
                self.sessions.leaves(&self.session, self.by, words).await;
            }
            Ok(Some(Err(why))) => says_no(&self.chat, &self.post, &why.to_string()).await,
            Err(why) => says_no(&self.chat, &self.post, &why.message).await,
            Ok(_) => {}
        }
    }
}

/// An answer that the session does not take: said under it, for the person.
async fn says_no(chat: &Arc<Chat>, of: &PostId, why: &str) {
    let Some(room) = chat.room_of(of) else {
        return;
    };
    let id = PostId(format!("{of}-refused"));
    let text = format!("Your answer was not taken: {why}.");
    let message = message(&id, Role::System, &[Block::text(text)]);
    let now = now_ms().unsigned_abs();
    let post = Post::new(id, room, now, By::Harness, What::Message { message });
    let chat = Arc::clone(chat);
    if let Err(error) = pool::blocking(move || chat.post(vec![post])).await {
        tracing::error!(%error, "nobody could be told that an answer was not taken");
    }
}
