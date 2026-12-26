//! Sessions in the daemon. It keeps no session: each one's log is on the disk and its worker is
//! a process of its own. What is here is the way between them and whoever watches: orders go in,
//! events come out, and a worker is started when there is something for one to do.

mod children;
pub mod door;
pub mod http;
mod moving;
pub mod projects;
pub mod removal;
pub mod shelf;
#[cfg(test)]
pub mod testkit;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::stream::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, oneshot, watch};

use crate::harness::seen::Seen;
use crate::harness::{Delta, Place};
use crate::link::facts::Memory;
use crate::model::active::{AUTO_ACCOUNT, DEFAULT_ACCOUNT};
use crate::model::api::{ApiError, Reply};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::native::team::Brief;
use crate::native::tools::look::media_type;
use crate::session::container::{self, Room};
use crate::session::event::{Author, Body, FORMAT, Fault, Opened, TurnEnd};
use crate::session::ids::{AskId, ItemId, OrderId, PileId, SessionId};
use crate::session::journal::Journal;
use crate::session::log::{self, LogError, Tail, Writer};
use crate::session::options;
use crate::session::order::{Order, Refused, What};
use crate::session::pile::{INLINE_MAX, Piles};
use crate::session::reading::{Glance, Now, Reading as _, State, live};
use crate::session::worker::{self, Dial, Feed, HOLD, Orders, Queued, Settled, Work};
use projects::Origin;

/// How long whoever gives an order waits to hear that it was taken.
const TAKEN: Duration = Duration::from_secs(10);
/// How often it is looked whether a worker is there for an order that waits.
const LOOK: Duration = Duration::from_millis(250);
/// How often it is looked whether a worker of an earlier daemon is still there.
const LOOK_AFTER: Duration = Duration::from_secs(5);
/// A line that says the stream is alive.
const BEAT: Duration = Duration::from_secs(15);
/// Starts in a row that added nothing to the log before a session is given up.
const STARTS: u32 = 3;
/// A child has answered: it is kept a moment, for a word that corrects it.
const CHILD_IDLE_MS: u64 = 30_000;
/// After a restart, sessions that were at work this long ago still go on.
const GOES_ON: Duration = Duration::from_hours(7 * 24);

/// Starts a worker, and returns when it has ended.
pub type Spawn = dyn Fn(&SessionId, &Dial) -> io::Result<()> + Send + Sync;

pub struct Sessions {
    home: Home,
    /// The person's variables, as the daemon has them.
    env: Env,
    /// The router's own token; a worker's ticket is made from it, so none is stored.
    key: String,
    spawn: Box<Spawn>,
    live: Mutex<HashMap<SessionId, Arc<Line>>>,
    /// The children that went first on a model.
    first: Mutex<Vec<children::First>>,
    /// When old ones were last looked for.
    tidied: Mutex<Option<Instant>>,
    /// Told when a session changed, for lists of them.
    changed: Box<dyn Fn(Value) + Send + Sync>,
    /// What memory the machine has.
    memory: fn() -> Option<Memory>,
}

/// What is known of a session while somebody has to do with it.
struct Line {
    queue: Mutex<Queue>,
    has_orders: Notify,
    grew: watch::Sender<u64>,
    words: broadcast::Sender<Delta>,
    /// Whether a word of any reply has come.
    spoke: watch::Sender<bool>,
    starts: Mutex<Starts>,
    /// The state it was announced in, and the questions that were open then.
    told: Mutex<(String, Vec<AskId>)>,
}

struct Queue {
    /// Numbers go on from the clock, so that what a worker settles for the daemon before this
    /// one is never taken for an order of this one.
    last: u64,
    waiting: VecDeque<Waiting>,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            last: crate::model::time::now_ms().unsigned_abs(),
            waiting: VecDeque::new(),
        }
    }
}

struct Waiting {
    queued: Queued,
    taken: oneshot::Sender<Result<(), Refused>>,
}

#[derive(Default)]
struct Starts {
    /// A worker was started and has not ended.
    running: bool,
    /// The log's size at the last start, and how many starts in a row found it so.
    size: u64,
    in_a_row: u32,
    began: door::Began,
}

impl Default for Line {
    fn default() -> Self {
        Self {
            queue: Mutex::default(),
            has_orders: Notify::new(),
            grew: watch::Sender::new(0),
            words: broadcast::channel(1024).0,
            spoke: watch::Sender::new(false),
            starts: Mutex::default(),
            told: Mutex::default(),
        }
    }
}

impl Line {
    /// Put an order where the worker finds it, and hear what became of it.
    fn give(&self, by: Author, given: Given) -> oneshot::Receiver<Result<(), Refused>> {
        let (taken, answer) = oneshot::channel();
        let mut queue = locked(&self.queue);
        queue.last += 1;
        let n = queue.last;
        queue.waiting.push_back(Waiting {
            queued: Queued {
                n,
                order: Order {
                    id: given.id,
                    by,
                    what: given.what,
                },
            },
            taken,
        });
        drop(queue);
        self.has_orders.notify_one();
        answer
    }

    /// The same where nobody listens; `false`: it waits there already.
    fn leave(&self, by: Author, given: Given) -> bool {
        let is_it = |waiting: &Waiting| waiting.queued.order.id == given.id;
        if locked(&self.queue).waiting.iter().any(is_it) {
            return false;
        }
        drop(self.give(by, given));
        true
    }
}

/// What a harness is set to by the first facts of a log.
fn set_in(first: &[Body]) -> BTreeMap<String, Value> {
    let set = first.iter().find_map(|body| match body {
        Body::Set { values } => Some(values.clone()),
        _ => None,
    });
    set.unwrap_or_default()
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a surface sends to open a session.
#[derive(Debug, Deserialize)]
pub struct Open {
    /// Chosen by the sender: the same twice is one session.
    pub id: SessionId,
    /// `~/` in front is the person's folder on the machine that opens it.
    pub cwd: std::path::PathBuf,
    /// Where the project comes from, for a machine that does not have the folder.
    pub from: Option<Origin>,
    pub harness: Option<String>,
    pub profile: Option<String>,
    pub tier: Option<String>,
    /// The container image to work in, or `none`; without it, what the project says.
    pub image: Option<String>,
    /// The container of the session that this one comes from: its own is the same.
    #[serde(skip)]
    pub room: Option<Room>,
    /// What the harness is set to from the start, such as its `mode`.
    #[serde(default)]
    pub set: BTreeMap<String, Value>,
    /// The session that starts it, and what for: never a surface's to say.
    #[serde(skip)]
    pub born: Option<(SessionId, Brief)>,
}

/// What a surface sends to order something.
#[derive(Debug, Deserialize)]
pub struct Given {
    pub id: OrderId,
    /// The surface: `terminal`, `console`, `editor`.
    #[serde(default)]
    pub at: String,
    #[serde(flatten)]
    pub what: What,
}

impl From<LogError> for ApiError {
    fn from(error: LogError) -> Self {
        match error {
            LogError::Missing(_) => Self::not_found(error.to_string()),
            LogError::BadName(_) => Self::invalid(error.to_string()),
            LogError::Held { .. } => Self::conflict(error.to_string()),
            LogError::Broken { .. } | LogError::Io(_) => Self::internal(error.to_string()),
        }
    }
}

/// A test's machine cannot tell, so that nothing in it waits for the one it runs on.
fn memory() -> Option<Memory> {
    if cfg!(test) {
        None
    } else {
        crate::link::facts::read().memory
    }
}

impl Sessions {
    #[must_use]
    pub fn new(
        home: Home,
        env: Env,
        key: String,
        spawn: Box<Spawn>,
        changed: Box<dyn Fn(Value) + Send + Sync>,
    ) -> Self {
        Self {
            home,
            env,
            key,
            spawn,
            live: Mutex::default(),
            first: Mutex::default(),
            tidied: Mutex::default(),
            changed,
            memory,
        }
    }

    /// The ticket of a session's worker: good for model calls and for that session's `work` and
    /// `feed`, nothing else.
    #[must_use]
    pub fn ticket(&self, id: &SessionId) -> String {
        worker::ticket(&self.key, id)
    }

    /// The session whose worker holds `ticket`.
    #[must_use]
    pub fn holder(&self, ticket: &str) -> Option<SessionId> {
        let id = SessionId::from(worker::session_in(ticket)?);
        (id.is_safe() && super::control::same(&self.ticket(&id), ticket)).then_some(id)
    }

    fn line(&self, id: &SessionId) -> Arc<Line> {
        Arc::clone(locked(&self.live).entry(id.clone()).or_default())
    }

    /// Open a session: its log's first line is written, and that is all there is to it.
    pub fn open(&self, mut open: Open) -> Reply {
        let first = Self::first_facts(&mut open);
        let harness = open
            .harness
            .unwrap_or_else(|| crate::harness::DEFAULT.to_owned());
        let Some(known) = crate::harness::find(&harness) else {
            return Err(ApiError::invalid(format!(
                "There is no harness {harness:?}."
            )));
        };
        options::check_tier(open.tier.as_deref())
            .and_then(|()| options::check(&known.options(Place::Headless), &set_in(&first)))
            .map_err(ApiError::invalid)?;
        open.cwd = projects::whole(&self.env, &open.cwd);
        if let Some(from) = &open.from
            && open.cwd.is_absolute()
            && !open.cwd.exists()
        {
            projects::clone(from, &open.cwd, &self.env)?;
        }
        if !open.cwd.is_absolute() || !open.cwd.is_dir() {
            return Err(ApiError::invalid(format!(
                "{} is not a folder here.",
                open.cwd.display()
            )));
        }
        self.check_account(known.id(), open.profile.as_deref(), &open.cwd)?;
        let works_in = match open.room {
            Some(room) => Some(room),
            None => Room::of(&self.home, &self.env, &open.cwd, open.image.as_deref())
                .map_err(ApiError::invalid)?,
        };
        if let Some(why) = works_in
            .as_ref()
            .and_then(|room| container::refusal(&self.home, &self.env, room))
        {
            return Err(ApiError::invalid(why));
        }
        self.tidy();
        let parent = open.born.map(|(parent, _)| parent);
        // A child starts none, so this is all there is above it.
        let root = parent.clone().unwrap_or_else(|| open.id.clone());
        let opened = Opened {
            format: FORMAT,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            id: open.id.clone(),
            parent,
            root,
            moved_from: None,
            machine: crate::model::router_state::hostname(),
            cwd: open.cwd,
            harness: known.id().to_owned(),
            profile: open.profile,
            tier: open.tier,
            image: works_in.as_ref().map(|room| room.image.clone()),
        };
        match Writer::open(&self.home, opened) {
            // Only the first time: opened again, it is the same session, as it is by now.
            Ok(mut writer) if writer.last() == 1 => {
                if let Some(room) = &works_in {
                    room.keep(&self.home, &open.id)
                        .map_err(|error| ApiError::internal(error.to_string()))?;
                }
                for body in first {
                    writer.append(body)?;
                }
            }
            // Or it is at work.
            Ok(_) | Err(LogError::Held { .. }) => {}
            Err(error) => return Err(error.into()),
        }
        (self.changed)(json!({ "kind": "session", "id": open.id }));
        self.show(&open.id)
    }

    /// Whether `harness` can work on the account or login called `name`.
    fn check_account(
        &self,
        harness: &str,
        name: Option<&str>,
        cwd: &std::path::Path,
    ) -> Result<(), ApiError> {
        let Some(name) = name else { return Ok(()) };
        if crate::harness::find(harness).is_some_and(crate::harness::Harness::signs_in) {
            let machine = crate::model::router_state::hostname();
            let logins = crate::harness::agent::logins::read(&self.home, &machine);
            return if logins
                .iter()
                .any(|login| login.agent == harness && login.profile == name)
            {
                Ok(())
            } else {
                Err(ApiError::invalid(format!(
                    "{harness} has no login called \"{name}\" here."
                )))
            };
        }
        let (registry, _) = Registry::read(&self.home.registry(), cwd);
        if [AUTO_ACCOUNT, DEFAULT_ACCOUNT].contains(&name) || registry.get(name).is_some() {
            return Ok(());
        }
        Err(
            ApiError::invalid(format!("There is no account called \"{name}\"."))
                .with_hint("`cdeck account list` names them."),
        )
    }

    /// One session at a glance, with its options as they are set.
    pub fn show(&self, id: &SessionId) -> Reply {
        let dir = log::dir_of(&self.home, id)?;
        if !dir.join(log::LOG).is_file() {
            return Err(LogError::Missing(id.0.clone()).into());
        }
        let place = log::place_of(&dir);
        let is_live = log::is_live(&dir);
        let account = shelf::account(&self.home, id.as_str());
        shelf::whole(&self.home, &dir, |glance, chosen| {
            let opened = glance
                .opened()
                .ok_or_else(|| ApiError::internal("the log does not open the session"))?;
            let harness = crate::harness::find(&opened.harness);
            let can = harness.as_ref().map(|h| h.can(place));
            let options = harness.map(|h| h.options(place)).unwrap_or_default();
            let now = now_of(glance, &dir, is_live);
            Ok(json!({
                "opened": opened, "now": now, "live": is_live, "can": can,
                "options": chosen.told_in(options), "place": place, "account": account,
            }))
        })?
    }

    /// What a person can call up in a session as `/name`.
    pub fn commands(&self, id: &SessionId) -> Reply {
        let (opened, _) = log::ends(&log::dir_of(&self.home, id)?, 0)?;
        let harness = crate::harness::find(&opened.harness);
        let all = harness.map(|h| h.commands(&opened.cwd, &self.home, &self.env));
        Ok(json!({ "commands": all.unwrap_or_default() }))
    }

    /// Keep an image for what is said next.
    pub fn keep_image(&self, id: &SessionId, bytes: &[u8]) -> Reply {
        let dir = log::dir_of(&self.home, id)?;
        if !dir.is_dir() {
            return Err(LogError::Missing(id.0.clone()).into());
        }
        if media_type(bytes).is_none() {
            return Err(ApiError::invalid(
                "That is no image a model takes: PNG, JPEG, GIF or WebP.",
            ));
        }
        let pile = Piles::of(&dir)
            .keep(bytes)
            .map_err(|error| ApiError::internal(format!("The image was not kept: {error}")))?;
        Ok(json!({ "pile": pile }))
    }

    /// Give an order, and hear what became of it. `None`: nobody took it in time; it still waits.
    pub async fn order(
        self: &Arc<Self>,
        id: &SessionId,
        by: Author,
        send: Given,
    ) -> Result<Option<Result<(), Refused>>, ApiError> {
        // Before anything waits for a session that does not exist.
        let dir = log::dir_of(&self.home, id)?;
        if !dir.is_dir() {
            return Err(LogError::Missing(id.0.clone()).into());
        }
        let line = self.line(id);
        let mut answer = line.give(by, send);
        let until = Instant::now() + TAKEN;
        while Instant::now() < until {
            self.ensure_worker(id, &line);
            match tokio::time::timeout(LOOK, &mut answer).await {
                Ok(Ok(taken)) => return Ok(Some(taken)),
                Ok(Err(_)) => {
                    return Err(ApiError::internal(
                        "The session could not be started. `cdeck router status` names the log.",
                    ));
                }
                Err(_) => {}
            }
        }
        Ok(None)
    }

    /// Start a worker; one that got nowhere three times is given up.
    fn start(self: &Arc<Self>, id: &SessionId, line: &Arc<Line>, starts: &mut Starts, dir: &Path) {
        let size = std::fs::metadata(dir.join("log.jsonl")).map_or(0, |m| m.len());
        starts.in_a_row = if starts.size == size {
            starts.in_a_row + 1
        } else {
            1
        };
        starts.size = size;
        if starts.in_a_row > STARTS {
            self.give_up(id, line);
            return;
        }
        starts.running = true;
        starts.began = Some(Instant::now());
        locked(&line.told).0.clear();
        let (sessions, id, line) = (Arc::clone(self), id.clone(), Arc::clone(line));
        std::thread::spawn(move || sessions.mind(&id, &line));
    }

    /// Run a worker to its end, and again while the session has something left to do.
    fn mind(self: &Arc<Self>, id: &SessionId, line: &Arc<Line>) {
        let dial = Dial {
            daemon: String::new(),
            socket: None,
            ticket: self.ticket(id),
            place: Place::Headless,
            idle_ms: self.is_child(id).then_some(CHILD_IDLE_MS),
        };
        let ended = (self.spawn)(id, &dial);
        if let Err(error) = &ended {
            tracing::error!(session = %id, %error, "a worker did not end well");
        }
        locked(&line.starts).running = false;
        line.grew.send_modify(|_| {});
        (self.changed)(json!({ "kind": "session", "id": id }));
        let waits = !locked(&line.queue).waiting.is_empty();
        if waits || (ended.is_err() && self.has_work(id)) {
            self.ensure_worker(id, line);
        }
        // Whatever it did not say itself while it was there.
        self.report(id);
    }

    /// Whether a turn is under way or a wake is to come, by the log. A session that broke off
    /// where a person sat is theirs to go on with.
    fn has_work(&self, id: &SessionId) -> bool {
        if log::dir_of(&self.home, id).is_ok_and(|dir| log::was_left(&dir)) {
            return false;
        }
        let Ok(events) = log::read(&self.home, id, 0) else {
            return false;
        };
        let glance = Glance::of(live(&events));
        !glance.is_closed() && (!glance.unanswered().is_empty() || !glance.laters().is_empty())
    }

    /// Nothing starts for this session: say so in its log, and to whoever waits.
    fn give_up(&self, id: &SessionId, line: &Line) {
        tracing::error!(session = %id, "three workers in a row got nowhere");
        locked(&line.queue).waiting.clear();
        if let Ok(journal) = Journal::resume(&self.home, id) {
            let fault =
                Fault::new("The session's process ended three times without getting anywhere.")
                    .with_next("`cdeck router status` names the log that says why.");
            let _ = journal.end(None, TurnEnd::Failed(fault));
        }
        line.grew.send_modify(|_| {});
    }

    /// After the daemon started: sessions that were in the middle of something go on. Workers of
    /// the daemon before this one are still at work; those are looked after until they end.
    pub fn resume(self: &Arc<Self>) {
        self.tidy();
        let mut others = Vec::new();
        let Ok(dirs) = std::fs::read_dir(self.home.sessions()) else {
            return;
        };
        for dir in dirs.flatten() {
            let recent = std::fs::metadata(dir.path().join("log.jsonl"))
                .and_then(|m| m.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < GOES_ON));
            let Some(id) = dir.file_name().to_str().map(SessionId::from) else {
                continue;
            };
            if log::is_live(&dir.path()) {
                others.push(id);
            } else if recent {
                self.go_on(&id);
                self.report(&id);
            }
        }
        while !others.is_empty() {
            std::thread::sleep(LOOK_AFTER);
            others.retain(|id| {
                let live = log::dir_of(&self.home, id).is_ok_and(|dir| log::is_live(&dir));
                if !live {
                    self.go_on(id);
                    self.report(id);
                }
                live
            });
        }
    }

    fn go_on(self: &Arc<Self>, id: &SessionId) {
        if self.has_work(id) {
            tracing::info!(session = %id, "goes on");
            let line = self.line(id);
            self.ensure_worker(id, &line);
        }
    }

    /// A worker asks for orders and says what became of those it had.
    pub async fn work(&self, id: &SessionId, work: Work) -> Orders {
        let line = self.line(id);
        let has_news = !work.done.is_empty();
        for Settled { n, refused } in work.done {
            let mut queue = locked(&line.queue);
            if let Some(at) = queue.waiting.iter().position(|w| w.queued.n == n)
                && let Some(waiting) = queue.waiting.remove(at)
            {
                let _ = waiting.taken.send(refused.map_or(Ok(()), Err));
            }
        }
        let until = tokio::time::Instant::now() + HOLD;
        loop {
            let has_orders = line.has_orders.notified();
            let orders: Vec<Queued> = locked(&line.queue)
                .waiting
                .iter()
                .map(|w| w.queued.clone())
                .collect();
            // Told what became of some, it asks anew: a call that carries news cannot be broken off.
            if has_news
                || !orders.is_empty()
                || tokio::time::timeout_at(until, has_orders).await.is_err()
            {
                return Orders { orders };
            }
        }
    }

    /// A worker says how far its log is, and passes on words.
    pub fn feed(self: &Arc<Self>, id: &SessionId, feed: Feed) {
        let line = self.line(id);
        if !feed.live.is_empty() {
            line.spoke.send_replace(true);
        }
        for word in feed.live {
            let _ = line.words.send(word);
        }
        line.grew.send_if_modified(|seq| {
            let more = feed.seq > *seq;
            *seq = feed.seq.max(*seq);
            more
        });
        // Lists are told of a new state and of another question, not of each event.
        if let Some(state) = feed.state {
            let now = (state.clone(), feed.asks);
            let last = std::mem::replace(&mut *locked(&line.told), now.clone());
            if last != now {
                (self.changed)(json!({ "kind": "session", "id": id, "state": state }));
            }
            let asks_more = now.1.iter().any(|ask| !last.1.contains(ask));
            if asks_more || (last.0 != state && state != "working") {
                self.report_soon(id);
            }
        }
    }

    /// The events after `after` as server-sent events, then each as it happens, with the words of
    /// a reply on the way as `live` ones. A reader who was cut off asks again with the last
    /// number it has, and misses nothing.
    pub fn follow(
        &self,
        id: &SessionId,
        after: u64,
    ) -> Result<impl Stream<Item = Bytes> + Send + use<>, ApiError> {
        let following = self.hear(id, after, BEAT)?;
        Ok(futures_util::stream::unfold(
            following,
            |mut following| async move {
                let piece = following.next().await?;
                Some((piece.to_bytes(), following))
            },
        ))
    }

    /// The same for a reader in this process, who hears at least every `beat`.
    pub fn hear(&self, id: &SessionId, after: u64, beat: Duration) -> Result<Following, ApiError> {
        let line = self.line(id);
        let tail = Tail::of(&self.home, id, after)?;
        let (opened, _) = log::ends(&log::dir_of(&self.home, id)?, 0)?;
        Ok(Following {
            beat,
            log: Some((tail, Seen::of(opened, self.home.clone(), self.env.clone()))),
            grew: line.grew.subscribe(),
            words: line.words.subscribe(),
            over: VecDeque::new(),
            _line: line,
        })
    }

    /// At most `max` bytes of a pile, from byte `from`.
    pub fn pile(
        &self,
        id: &SessionId,
        pile: &PileId,
        from: u64,
        max: usize,
    ) -> Result<Vec<u8>, ApiError> {
        Piles::of(&log::dir_of(&self.home, id)?)
            .read(pile, from, max)
            .map_err(|_| no_pile(pile))
    }

    pub fn pile_len(&self, id: &SessionId, pile: &PileId) -> Result<u64, ApiError> {
        Piles::of(&log::dir_of(&self.home, id)?)
            .len(pile)
            .map_err(|_| no_pile(pile))
    }
}

fn no_pile(pile: &PileId) -> ApiError {
    ApiError::not_found(format!("There is no output #{pile} any more."))
        .with_hint("The whole of an output is kept for 7 days.")
}

/// What a session is doing. A turn that nobody works on was interrupted, and so was one that
/// waited for an answer in a window that is gone.
fn now_of(glance: &Glance, dir: &Path, is_live: bool) -> Now {
    let mut now = glance.out();
    let is_over = match now.state {
        State::Working { .. } => !is_live,
        State::Waiting => log::was_left(dir),
        _ => false,
    };
    if is_over {
        now.state = door::before(dir).map_or_else(
            || State::Failed {
                fault: Fault::new("Interrupted.").with_next("Say anything to go on."),
            },
            |before| State::Queued { before },
        );
    }
    now
}

/// One reader of a session.
pub struct Following {
    beat: Duration,
    /// Away only while a thread reads with it.
    log: Option<(Tail, Seen)>,
    grew: watch::Receiver<u64>,
    words: broadcast::Receiver<Delta>,
    /// The replies that were last given whole: words of theirs that come after are late.
    over: VecDeque<ItemId>,
    _line: Arc<Line>,
}

/// How many replies [`Following`] remembers; more than can be waited for at once.
const OVER: usize = 32;

/// The reply that a line of the log holds whole.
fn reply_in(line: &[u8]) -> Option<ItemId> {
    #[derive(serde::Deserialize)]
    struct Reply {
        id: ItemId,
    }
    const EVENT: &[u8] = b"\"event\":\"replied\"";
    // The kind stands among the first fields, so that a long line is not searched.
    let start = line.get(..160).unwrap_or(line);
    start
        .windows(EVENT.len())
        .any(|at| at == EVENT)
        .then_some(())?;
    serde_json::from_slice::<Reply>(line)
        .ok()
        .map(|reply| reply.id)
}

/// Events in one piece of the stream.
const PIECE: usize = 256;

/// What a reader of a session gets at once.
pub enum Piece {
    /// Events with their numbers, each as its line of JSON.
    Events(Vec<(u64, Vec<u8>)>),
    /// Words on their way; the event that holds them comes later.
    Word(Delta),
    /// Nothing for a while.
    Quiet,
}

impl Piece {
    /// As server-sent events.
    fn to_bytes(&self) -> Bytes {
        match self {
            Self::Events(lines) => {
                let mut out = Vec::new();
                for (seq, line) in lines {
                    out.extend_from_slice(format!("id: {seq}\ndata: ").as_bytes());
                    out.extend_from_slice(line);
                    out.extend_from_slice(b"\n\n");
                }
                out.into()
            }
            Self::Word(word) => {
                let data = serde_json::to_string(word).unwrap_or_default();
                format!("event: live\ndata: {data}\n\n").into()
            }
            Self::Quiet => Bytes::from_static(b": alive\n\n"),
        }
    }
}

impl Following {
    /// `None` when the log can no longer be read. Whoever drops this half way has to follow anew.
    pub async fn next(&mut self) -> Option<Piece> {
        loop {
            // Marked as seen before the file is read, so that what comes during it is not missed.
            self.grew.borrow_and_update();
            let (mut tail, mut seen) = self.log.take()?;
            let (lines, log) = tokio::task::spawn_blocking(move || {
                let mut out = Vec::new();
                for _ in 0..PIECE {
                    match tail.line() {
                        Ok(Some(line)) => out.push((tail.seq(), seen.line(line))),
                        Ok(None) => break,
                        Err(error) => {
                            tracing::warn!(%error, "a session's log could not be read");
                            return (out, None);
                        }
                    }
                }
                (out, Some((tail, seen)))
            })
            .await
            .ok()?;
            self.log = log;
            if !lines.is_empty() {
                self.over
                    .extend(lines.iter().filter_map(|(_, line)| reply_in(line)));
                let many = self.over.len().saturating_sub(OVER);
                self.over.drain(..many);
                return Some(Piece::Events(lines));
            }
            self.log.as_ref()?;
            tokio::select! {
                changed = self.grew.changed() => changed.ok()?,
                word = self.words.recv() => match word {
                    // The log is read first, so a reply may be out before its last words are.
                    Ok(word) if self.over.contains(&word.item) => {}
                    Ok(word) => return Some(Piece::Word(word)),
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return None,
                },
                () = tokio::time::sleep(self.beat) => return Some(Piece::Quiet),
            }
        }
    }
}

/// The largest piece of a pile that is sent at once.
pub const PILE_PIECE: usize = 64 * INLINE_MAX;

/// `Range: bytes=a-b`, `a-` or `-n` of a pile of `len` bytes, as where to start and how much.
#[must_use]
pub fn range(header: &str, len: u64) -> (u64, usize) {
    let number = |text: &str| text.trim().parse::<u64>().ok();
    let asked = header
        .trim()
        .strip_prefix("bytes=")
        .and_then(|r| r.split_once('-'));
    asked.map_or((0, PILE_PIECE), |(from, to)| {
        part(number(from), number(to), len)
    })
}

/// The part from one end to another, either of which may be left out.
fn part(from: Option<u64>, to: Option<u64>, len: u64) -> (u64, usize) {
    let size = |n: u64| usize::try_from(n).unwrap_or(PILE_PIECE).min(PILE_PIECE);
    match (from, to) {
        (Some(from), Some(to)) if to >= from => (from, size((to - from).saturating_add(1))),
        (Some(from), None) => (from, PILE_PIECE),
        (None, Some(last)) => (len.saturating_sub(last), size(last)),
        _ => (0, PILE_PIECE),
    }
}

/// How the daemon starts a worker: this program again, in a process group of its own, so that
/// the end of the daemon is not its end.
pub fn spawn_worker(daemon: String, program: std::path::PathBuf) -> Box<Spawn> {
    Box::new(move |id, dial| {
        use std::io::Write as _;
        let mut command = std::process::Command::new(&program);
        command
            .args(["session", id.as_str()])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        crate::native::keep::group::own(&mut command);
        let mut child = command.spawn()?;
        let dial = Dial {
            daemon: daemon.clone(),
            ..dial.clone()
        };
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(serde_json::to_string(&dial)?.as_bytes())?;
        }
        let status = child.wait()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("it ended with {status}")))
        }
    })
}

/// What becomes of an order, as the API says it.
pub fn answer_of(taken: Option<Result<(), Refused>>) -> Reply {
    match taken {
        Some(Ok(())) => Ok(json!({ "taken": true })),
        None => Ok(json!({ "taken": false })),
        Some(Err(refused)) => {
            let message = refused.to_string();
            Err(match refused {
                Refused::Answered(_) | Refused::Over => ApiError::conflict(message),
                Refused::NoAsk(_) => ApiError::not_found(message),
                Refused::Invalid(_) | Refused::Cannot(_) => ApiError::invalid(message),
            })
        }
    }
}

/// Whether an event ends the turn that `item` belongs to.
#[must_use]
pub fn ends<'a>(body: &'a Body, item: &str) -> Option<&'a TurnEnd> {
    match body {
        Body::Ended { said, how } if said.iter().any(|s| s.as_str() == item) => Some(how),
        _ => None,
    }
}

#[cfg(test)]
#[path = "follow_tests.rs"]
mod follow_tests;

/// What holds for every input (`sh scripts/proofs.sh`).
#[cfg(kani)]
mod proofs {
    use super::{PILE_PIECE, part};

    /// Whatever part a page asks for, an answer is never larger than a piece, and the last bytes
    /// start inside the output.
    #[kani::proof]
    fn a_part_is_never_more_than_a_piece() {
        let (from, to, len): (Option<u64>, Option<u64>, u64) = kani::any();
        let (start, size) = part(from, to, len);
        assert!(size <= PILE_PIECE);
        assert!(from.is_some() || start <= len);
    }
}
