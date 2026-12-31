//! The books of the inbox between two machines. Each asks the other on its line for what it lacks
//! and gets each new post as it is written. What a third machine wrote is asked of that machine
//! itself, as long as there is a line to it.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{self, Stream};
use tokio::sync::{mpsc, watch};
use tonic::{Status, Streaming};

use crate::inbox::chat::Chat;
use crate::inbox::room::Writer;
use crate::link::Links;
use crate::link::inbox::{Inbox, is_open};
use crate::link::line::Line;
use crate::model::pool;
use crate::wire::made::Posts;
use crate::wire::made::fleet_client::FleetClient;
use crate::wire::over::{MOST, Over};

/// The wait before a machine is asked again that broke off while its line stands.
const AGAIN: Duration = Duration::from_secs(1);

/// What another machine wants to have, and how far it has it.
struct Telling {
    chat: Arc<Chat>,
    inbox: Inbox,
    asks: Streaming<Posts>,
    grew: watch::Receiver<()>,
    have: BTreeMap<Writer, u64>,
    /// Machines whose books it gets from themselves.
    but: Vec<String>,
}

impl Telling {
    /// The next message; `None` when the other side has gone.
    async fn next(mut self) -> Option<(Result<Posts, Status>, Self)> {
        loop {
            self.grew.borrow_and_update();
            let told = self.more().await;
            if told.as_ref().map_or(true, |told| !told.posts.is_empty()) {
                return Some((told, self));
            }
            tokio::select! {
                asked = self.asks.message() => self.wants(asked.ok()??),
                grew = self.grew.changed() => grew.ok()?,
                // This machine reads its inbox anew, and is asked anew.
                _ = self.inbox.changed() => return None,
            }
        }
    }

    /// What it lacks by now, as much as fits a message.
    async fn more(&mut self) -> Result<Posts, Status> {
        let (chat, but) = (Arc::clone(&self.chat), self.but.clone());
        let mut have = std::mem::take(&mut self.have);
        let read = pool::blocking(move || (chat.beyond(&mut have, &but), have)).await;
        self.have = read.1;
        let posts = read
            .0
            .map_err(|error| Status::internal(error.to_string()))?;
        Ok(Posts {
            posts,
            ..Posts::default()
        })
    }

    fn wants(&mut self, asked: Posts) {
        let have = asked.have.into_iter().map(|seen| {
            let writer = Writer {
                machine: seen.machine,
                born: seen.born,
            };
            (writer, seen.n)
        });
        self.have = have.collect();
        self.but = asked.but;
    }
}

/// Keep what another machine told; whether there is more to come.
async fn keeps(chat: &Arc<Chat>, told: Result<Option<Posts>, Status>) -> bool {
    let Ok(Some(Posts { posts, .. })) = told else {
        return false;
    };
    let chat = Arc::clone(chat);
    let taken = pool::blocking(move || chat.take(posts)).await;
    if let Err(error) = &taken {
        tracing::warn!(%error, "posts of another machine were not kept");
    }
    taken.is_ok()
}

impl Links {
    /// Tell another machine what it lacks, as long as it asks.
    pub(in crate::link) async fn passes_on(
        &self,
        mut asks: Streaming<Posts>,
    ) -> Result<impl Stream<Item = Result<Posts, Status>> + Send + use<>, Status> {
        let mut inbox = self.inbox.subscribe();
        let chat = inbox.borrow_and_update().clone();
        let chat = chat.ok_or_else(|| Status::unavailable("the inbox is still being read"))?;
        let first = asks.message().await?;
        let mut telling = Telling {
            grew: chat.grew(),
            chat,
            inbox,
            asks,
            have: BTreeMap::new(),
            but: Vec::new(),
        };
        telling.wants(first.unwrap_or_default());
        Ok(stream::unfold(telling, Telling::next))
    }

    /// Get from the machine of `line` what is new there, as long as line `n` is the one.
    pub(in crate::link) async fn gets_posts(&self, line: &Line, n: u64, over: Over) {
        let client = FleetClient::new(over);
        let mut client = client.max_decoding_message_size(MOST);
        let mut inbox = self.inbox.subscribe();
        while line.is_the(n) {
            let chat = is_open(&mut inbox).await;
            let (ask, asks) = mpsc::channel(1);
            let asks = stream::unfold(asks, |mut asks| async { Some((asks.recv().await?, asks)) });
            let mut moved = self.moved.subscribe();
            // There is room for one: nobody has taken it yet.
            let _ = ask.try_send(self.lacks(&chat, line));
            match client.chat(asks).await {
                Ok(told) => {
                    let mut told = told.into_inner();
                    loop {
                        let goes_on = tokio::select! {
                            posts = told.message() => keeps(&chat, posts).await,
                            _ = inbox.changed() => false,
                            _ = moved.changed() => ask.send(self.lacks(&chat, line)).await.is_ok(),
                        };
                        if !goes_on {
                            break;
                        }
                    }
                }
                Err(why) => tracing::debug!(%why, "a machine passed no posts on"),
            }
            tokio::time::sleep(AGAIN).await;
        }
    }

    /// What is asked of the machine of `line`.
    fn lacks(&self, chat: &Chat, line: &Line) -> Posts {
        let from = line.peer().machine;
        let mut but = self.up();
        but.retain(|machine| *machine != from);
        Posts {
            have: chat.have(),
            but,
            ..Posts::default()
        }
    }
}
