//! What the sessions of this machine say to the person, read from their logs. How far each log
//! was read stands beside it, so a daemon that starts again leaves nothing out; and since a post
//! is named after what it stands for, reading a stretch twice adds nothing.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use crate::harness::seen::Seen;
use crate::house;
use crate::inbox::chat::Chat;
use crate::inbox::post::{Post, PostId};
use crate::inbox::scribe::Scribe;
use crate::link::Links;
use crate::link::inbox::files::shares;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool;
use crate::router::server::Router;
use crate::router::sessions::shelf::whole;
use crate::router::sessions::{Given, Sessions};
use crate::session::event::{Author, Body, Event, Opened};
use crate::session::ids::{OrderId, PileId, SessionId};
use crate::session::journal::still;
use crate::session::log::{self, LogError, Tail};
use crate::session::order::What;
use crate::session::pile::Piles;
use crate::session::posted::{At, Posted};

/// A session whose log is being read.
struct Reading {
    scribe: Scribe,
    seen: Seen,
    dir: PathBuf,
    posted: Posted,
    /// How far it was read by this daemon.
    at: At,
}

/// What the lead of a child calls it.
fn child_name(home: &Home, opened: &Opened) -> Option<String> {
    let lead = log::dir_of(home, opened.parent.as_ref()?).ok()?;
    let name = whole(home, &lead, |glance, _| {
        let child = glance.children().get(&opened.id);
        child.map(|child| child.name.clone())
    });
    name.ok().flatten()
}

/// The log was read to `at`, behind an event that says `body`.
const fn passes(posted: &mut Posted, body: &Body, at: At) {
    if matches!(body, Body::Ended { .. } | Body::Rewound { .. }) {
        posted.turn = at;
    }
}

impl Reading {
    /// `None`: nothing of it is for the inbox.
    fn of(home: &Home, env: &Env, id: &SessionId) -> Result<Option<Self>, LogError> {
        let dir = log::dir_of(home, id)?;
        let opened = log::ends(&dir, 0)?.0;
        if opened.harness == house::HARNESS {
            return Ok(None);
        }
        let posted = Posted::of(&dir);
        // The first words of a session that was there before give it its name.
        let title = whole(home, &dir, |glance, _| glance.title().to_owned())?;
        Ok(Some(Self {
            scribe: Scribe::of(opened.clone(), child_name(home, &opened), title),
            seen: Seen::of(opened, home.clone(), env.clone()),
            at: posted.turn,
            dir,
            posted,
        }))
    }

    /// Read on to the end of the log; itself, as long as its turn goes on.
    fn reads_on(mut self, chat: &Chat) -> Result<Option<Self>, LogError> {
        let before = self.posted;
        let mut tail = Tail::from(&self.dir.join(log::LOG), self.at.0, self.at.1)?;
        let mut events = std::iter::from_fn(|| {
            let event = tail.event().transpose()?;
            Some(event.map(|event| (event, (tail.seq(), tail.at()))))
        });
        events.try_for_each(|one| one.and_then(|(event, at)| self.reads(event, at, chat)))?;
        self.leaves_off(before)?;
        Ok(self.is_under_way().then_some(self))
    }

    fn is_under_way(&self) -> bool {
        self.posted.turn != self.at
    }

    /// Keep how far it came, where that is further than `before`.
    fn leaves_off(&mut self, before: Posted) -> Result<(), LogError> {
        self.posted.upto = self.posted.upto.max(self.at);
        if self.posted != before {
            self.posted.keep(&self.dir)?;
        }
        Ok(())
    }

    /// What the posts name lies with the chat before anybody hears of them. An output that has
    /// gone by now is missing there as it is in the session.
    fn shares_files(&self, posts: &[Post], chat: &Chat) {
        let named: Vec<PileId> = posts.iter().flat_map(Post::piles).collect();
        shares(&Piles::of(&self.dir), &chat.piles(), &named);
    }

    fn reads(&mut self, event: Event, at: At, chat: &Chat) -> Result<(), LogError> {
        let event = self.seen.event(event);
        let posts = self.scribe.take(&event, chat);
        let is_new = event.seq > self.posted.upto.0 && event.at_ms >= chat.since();
        let posts = if is_new { posts } else { Vec::new() };
        self.shares_files(&posts, chat);
        chat.post(posts)?;
        self.at = at;
        passes(&mut self.posted, &event.body, self.at);
        Ok(())
    }
}

/// Where the logs are, where what they say goes, and the sessions whose turn is under way.
struct Desk {
    home: Home,
    env: Env,
    chat: Arc<Chat>,
    open: HashMap<SessionId, Reading>,
    /// What the person has said to a session that passes over it.
    passed: Vec<(SessionId, PostId)>,
}

impl Desk {
    /// Read on in the logs of `ids`, or in all that are behind.
    async fn reads(self, ids: Option<Vec<SessionId>>) -> Self {
        pool::blocking(move || {
            let ids = ids.unwrap_or_else(|| behind(&self.home, &self.chat));
            ids.iter().fold(self, Self::read)
        })
        .await
    }

    fn read(mut self, id: &SessionId) -> Self {
        match self.try_read(id) {
            Ok(()) => {}
            Err(error) => {
                tracing::warn!(session = %id, %error, "what it says is not in the inbox yet");
            }
        }
        self
    }

    /// One that could not be read is read again from the disk the next time.
    fn try_read(&mut self, id: &SessionId) -> Result<(), LogError> {
        let held = self.open.remove(id).map(Ok);
        let reading = held.or_else(|| Reading::of(&self.home, &self.env, id).transpose());
        let left = reading.transpose()?;
        let left = left
            .map(|reading| reading.reads_on(&self.chat))
            .transpose()?;
        if let Some(mut left) = left.flatten() {
            let passed = left.scribe.passes_over(&self.chat);
            self.passed.extend(passed.map(|post| (id.clone(), post)));
            self.open.insert(id.clone(), left);
        }
        Ok(())
    }
}

/// What an agent is told of the person's words `said`, which it has passed over.
fn waits_still(said: &str) -> String {
    let line = said.lines().map(str::trim).find(|line| !line.is_empty());
    let line: String = line.unwrap_or_default().chars().take(160).collect();
    format!(
        "The user still waits for an answer to what they wrote while you were at work: \"{line}\" Say it in a few words beside your next call, and go on."
    )
}

impl Desk {
    /// Tell the agents, once for each, what they have passed over.
    async fn reminds(&mut self, sessions: &Arc<Sessions>) {
        for (session, post) in std::mem::take(&mut self.passed) {
            let (chat, of) = (Arc::clone(&self.chat), post.clone());
            let said = pool::blocking(move || chat.one(&of)).await;
            let Ok(Some(said)) = said else { continue };
            let note = Given {
                id: OrderId(still(&post.0)),
                at: String::new(),
                what: What::Note {
                    text: waits_still(&said.say()),
                },
            };
            sessions.lets_know(&session, Author::Harness, note).await;
        }
    }
}

/// The sessions here in whose logs something may stand that the inbox has not got.
fn behind(home: &Home, chat: &Chat) -> Vec<SessionId> {
    let since = std::time::Duration::from_millis(chat.since());
    let dirs = std::fs::read_dir(home.sessions()).into_iter().flatten();
    let is_behind = |dir: &std::fs::DirEntry| {
        let log = std::fs::metadata(dir.path().join(log::LOG)).ok()?;
        let written = log.modified().ok()?;
        let written = written.duration_since(std::time::UNIX_EPOCH).ok()?;
        let is_new = written >= since && log.len() > Posted::of(&dir.path()).upto.1;
        is_new.then_some(())
    };
    let behind = dirs.flatten().filter(|dir| is_behind(dir).is_some());
    let names = behind.filter_map(|dir| dir.file_name().into_string().ok());
    names.map(SessionId).collect()
}

impl Links {
    /// Post what the sessions here say, as long as the daemon runs.
    pub(super) async fn scribes(self: Arc<Self>, router: Arc<Router>) {
        let Some(sessions) = router.sessions.clone() else {
            return;
        };
        let mut inbox = self.inbox.subscribe();
        inbox.mark_changed();
        let mut desk = None;
        loop {
            tokio::select! {
                _ = inbox.changed() => desk = self.desk().await,
                ids = sessions.written(), if desk.is_some() => {
                    desk = reads(desk, ids).await;
                }
            }
            if let Some(desk) = &mut desk {
                desk.reminds(&sessions).await;
            }
        }
    }

    async fn desk(&self) -> Option<Desk> {
        let desk = Desk {
            home: self.home.clone(),
            env: self.env.clone(),
            chat: self.inbox()?,
            open: HashMap::new(),
            passed: Vec::new(),
        };
        Some(desk.reads(None).await)
    }
}

async fn reads(desk: Option<Desk>, ids: Vec<SessionId>) -> Option<Desk> {
    Some(desk?.reads(Some(ids)).await)
}
