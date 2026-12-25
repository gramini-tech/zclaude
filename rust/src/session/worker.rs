//! `cdeck session <id>`: the process a session works in. It opens the log as its one writer,
//! starts the session's harness, and dials the daemon for orders; it listens on nothing. The
//! daemon may go and come back, and the work goes on meanwhile. When there has been nothing to
//! do for a while it ends, and the next order starts it again.

use std::io::Read as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinSet;

use super::ask::Field;
use super::container;
use super::event::{Body, Fault, TurnEnd};
use super::ids::{AskId, SessionId};
use super::journal::{Journal, Taken};
use super::log::{self, LogError};
use super::options;
use super::order::{Order, Refused, What};
use super::reading::Now;
use crate::harness::{self, Delta, Live, Models, Place, Running, Start};
use crate::model::env::Env;
use crate::model::paths::Home;

/// With nothing to do for this long, the process ends.
const IDLE: Duration = Duration::from_secs(600);
/// The same for one whose harness could not start.
const BROKEN: Duration = Duration::from_secs(1);
/// How long the worker before this one may take to let go of the log.
const HELD: Duration = Duration::from_secs(5);
/// How long the daemon holds a request for orders that has none to give.
pub const HOLD: Duration = Duration::from_secs(20);
/// How often a worker looks whether somebody else waits for its session.
const LOOKS_UP: Duration = Duration::from_secs(1);

/// Who the worker dials, given on its standard input: neither is ever in a variable or an
/// argument, where the commands it runs could read them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dial {
    pub daemon: String,
    pub ticket: String,
    /// The daemon's socket, for a worker in a container without a network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket: Option<PathBuf>,
    pub place: Place,
    /// How long it stays without work, where that is not as usual.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_ms: Option<u64>,
}

impl Dial {
    #[must_use]
    pub fn models(&self) -> Models {
        Models {
            base: self.daemon.clone(),
            ticket: self.ticket.clone(),
            socket: self.socket.clone(),
            profile: None,
        }
    }
}

/// The ticket of a session's worker, made from the router's own token `key`, so that none is
/// stored. See [`crate::router::sessions::Sessions::ticket`].
#[must_use]
pub fn ticket(key: &str, id: &SessionId) -> String {
    let mut mac = [0u8; 32];
    let made = Hkdf::<Sha256>::new(None, key.as_bytes())
        .expand_multi_info(&[b"cdeck session ", id.as_str().as_bytes()], &mut mac);
    debug_assert!(made.is_ok(), "32 bytes is a length HKDF can make");
    format!("cdw_{id}.{}", crate::model::paths::hex(&mac))
}

/// The session a worker's ticket is for, as it says itself; the daemon checks the rest of it.
#[must_use]
pub fn session_in(ticket: &str) -> Option<&str> {
    ticket
        .strip_prefix("cdw_")?
        .split_once('.')
        .map(|(id, _)| id)
}

/// What a worker says when it asks for orders: what became of the ones it got.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Work {
    pub done: Vec<Settled>,
}

/// An order's end, by its number in the daemon's queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settled {
    pub n: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refused>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Orders {
    pub orders: Vec<Queued>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Queued {
    pub n: u64,
    pub order: Order,
}

/// What a worker tells the daemon while it works. The events themselves are in the log.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Feed {
    /// The last event's number.
    pub seq: u64,
    /// What the session is doing, when the log grew.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// The questions that are open, told with the state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<AskId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub live: Vec<Delta>,
}

impl Feed {
    fn tell(&mut self, now: &Now) {
        self.state = Some(now.state.word().to_owned());
        self.asks = now.asks.iter().map(|open| open.ask.id.clone()).collect();
    }
}

/// `inside`: in the container that the session has, started by the process outside it.
pub fn main(id: &str, inside: bool, env: &Env) -> ExitCode {
    match start(id, inside, env) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(session = id, "{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn start(id: &str, inside: bool, env: &Env) -> anyhow::Result<()> {
    let mut said = String::new();
    if inside {
        // What comes after it is the other side's.
        std::io::stdin().read_line(&mut said)?;
    } else {
        std::io::stdin().read_to_string(&mut said)?;
    }
    let dial: Dial = serde_json::from_str(&said)?;
    let home = Home::from_env(env)?;
    let program = std::env::current_exe()?;
    let id = id.into();
    let fault = if inside {
        container::wire::begin();
        None
    } else {
        let (opened, _) = log::ends(&log::dir_of(&home, &id)?, 0)?;
        if opened.image.is_some() {
            let tell = |text: &str| tell_ahead(&home, &id, &dial, text);
            match container::lead(&home, &opened, &dial, env, &tell)? {
                None => return Ok(()),
                fault => fault,
            }
        } else {
            None
        }
    };
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(work(&home, &id, env.clone(), dial, program, fault))
}

/// Say something in the session before its worker runs: only whoever holds the log can.
fn tell_ahead(home: &Home, id: &SessionId, dial: &Dial, text: &str) {
    let said = async {
        let journal = open(home, id).await?;
        let told = Body::Told {
            key: "box".to_owned(),
            value: serde_json::Value::Null,
            text: text.to_owned(),
            quoted: None,
        };
        journal.append(told)?;
        Link::new(id, dial).say_last(&journal).await;
        anyhow::Ok(())
    };
    let ran = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    if let Err(error) = ran.map_err(Into::into).and_then(|run| run.block_on(said)) {
        tracing::warn!(%error, "the session was not told what takes long");
    }
}

/// Open the log, waiting for a worker that is just ending.
async fn open(home: &Home, id: &SessionId) -> Result<Journal, LogError> {
    let until = Instant::now() + HELD;
    loop {
        match Journal::resume(home, id) {
            Err(LogError::Held { .. }) if Instant::now() < until => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            other => return other,
        }
    }
}

/// Be the worker of session `id` until there is nothing left to do. With a `fault` known already,
/// that is the answer to what is waiting.
pub async fn work(
    home: &Home,
    id: &SessionId,
    env: Env,
    dial: Dial,
    program: PathBuf,
    fault: Option<Fault>,
) -> anyhow::Result<()> {
    let journal = Arc::new(open(home, id).await?);
    let live = Live::default();
    let link = Link::new(id, &dial);
    let feeding = tokio::spawn(feed(link.clone(), Arc::clone(&journal), live.clone()));
    let start = Start {
        journal: Arc::clone(&journal),
        live,
        place: dial.place,
        models: Models {
            profile: journal.opened().profile.clone(),
            ..dial.models()
        },
        env,
        program,
    };
    let name = journal.opened().harness.clone();
    let opened = match fault {
        Some(fault) => Err(fault),
        None => harness::find(&name)
            .ok_or_else(|| Fault::new(format!("There is no harness {name:?} in this version.")))
            .and_then(|harness| harness.open(start)),
    };
    let offered = harness::find(&name).map_or(vec![], |harness| harness.options(dial.place));
    let mut idle = dial.idle_ms.map_or(IDLE, Duration::from_millis);
    let mut running: Box<dyn Running> = match opened {
        Ok(running) => running,
        Err(fault) => {
            journal.end(None, TurnEnd::Failed(fault.clone()))?;
            // The next prompt is a new try.
            idle = idle.min(BROKEN);
            Box::new(Broken {
                journal: Arc::clone(&journal),
                fault,
            })
        }
    };
    serve(&link, &journal, running.as_mut(), &offered, idle).await;
    drop(running);
    // The last events reach whoever watches before the process is gone.
    link.say_last(&journal).await;
    feeding.abort();
    Ok(())
}

/// A session on the deck whose process somebody else started and ends.
#[derive(Debug)]
pub struct Attended {
    link: Link,
    journal: Arc<Journal>,
    /// Ended with this.
    _tasks: JoinSet<()>,
}

impl Attended {
    /// Take the orders of `journal`'s session for `running`, and tell the daemon what happens in
    /// it, for as long as this is held.
    #[must_use]
    pub fn at(dial: &Dial, journal: &Arc<Journal>, mut running: Box<dyn Running>) -> Self {
        let link = Link::new(&journal.opened().id, dial);
        let mut tasks = JoinSet::new();
        tasks.spawn(feed(link.clone(), Arc::clone(journal), Live::default()));
        let (to, log) = (link.clone(), Arc::clone(journal));
        tasks.spawn(async move { serve(&to, &log, running.as_mut(), &[], Duration::MAX).await });
        Self {
            link,
            journal: Arc::clone(journal),
            _tasks: tasks,
        }
    }

    /// Tell the daemon how it is now.
    pub async fn say_now(&self) {
        self.link.say_last(&self.journal).await;
    }

    /// The last events reach whoever watches before the process is gone.
    pub async fn leave(self) {
        self.link.say_last(&self.journal).await;
    }
}

/// Until somebody waits to have the session.
async fn wanted(journal: &Journal) {
    loop {
        tokio::time::sleep(LOOKS_UP).await;
        if journal.is_wanted() {
            return;
        }
    }
}

/// Take orders until the session is over or has been idle.
async fn serve(
    link: &Link,
    journal: &Journal,
    running: &mut dyn Running,
    offered: &[Field],
    idle: Duration,
) {
    let mut work = Work::default();
    let mut quiet_since = Instant::now();
    loop {
        let has_news = !work.done.is_empty();
        let orders = tokio::select! {
            orders = link.work(&work) => orders,
            () = tokio::time::sleep(idle.min(HOLD)), if !has_news => Orders::default(),
            () = wanted(journal), if !has_news => Orders::default(),
        };
        work.done.clear();
        for Queued { n, order } in orders.orders {
            let refused = carry_out(journal, running, offered, &order).err();
            work.done.push(Settled { n, refused });
        }
        if journal.is_closed() && work.done.is_empty() {
            return;
        }
        if !work.done.is_empty()
            || !journal.unanswered().is_empty()
            || running.is_busy()
            || journal.is_waiting_for_a_wake()
        {
            quiet_since = Instant::now();
        } else if quiet_since.elapsed() >= idle || journal.is_wanted() {
            return;
        }
    }
}

fn carry_out(
    journal: &Journal,
    running: &mut dyn Running,
    offered: &[Field],
    order: &Order,
) -> Result<(), Refused> {
    // Before it is in the log, which every later worker goes by.
    if let What::Set { values } = &order.what {
        options::check(offered, values).map_err(Refused::Invalid)?;
    }
    running.can_take(order)?;
    match journal.take(order)? {
        Taken::New => running.order(order),
        Taken::Again => Ok(()),
    }
}

/// Stands in for a harness that could not start: each prompt is answered with the reason.
struct Broken {
    journal: Arc<Journal>,
    fault: Fault,
}

impl Running for Broken {
    fn order(&mut self, order: &Order) -> Result<(), Refused> {
        match order.what {
            What::Say { .. } => self
                .journal
                .end(None, TurnEnd::Failed(self.fault.clone()))
                .map(|_| ())
                .map_err(|error| Refused::Invalid(error.to_string())),
            What::End | What::Stop => Ok(()),
            _ => Err(Refused::Cannot(self.fault.what.clone())),
        }
    }

    fn is_busy(&self) -> bool {
        false
    }
}

/// Tell the daemon that the log grew, and pass on the words as they come.
async fn feed(link: Link, journal: Arc<Journal>, live: Live) {
    let mut grew = journal.follow();
    let mut words = live.follow();
    let mut last = 0;
    loop {
        let mut feed = Feed::default();
        tokio::select! {
            changed = grew.changed() => if changed.is_err() { return },
            word = words.recv() => match word {
                Ok(word) => feed.live.push(word),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            },
        }
        // Everything that came meanwhile goes with it: at most one request is under way.
        while let Ok(word) = words.try_recv() {
            feed.live.push(word);
        }
        feed.seq = *grew.borrow_and_update();
        if feed.seq > last {
            feed.tell(&journal.now());
        }
        if feed.seq > last || !feed.live.is_empty() {
            last = feed.seq;
            link.feed(&feed).await;
        }
    }
}

/// The way to the daemon.
#[derive(Debug, Clone)]
struct Link {
    client: reqwest::Client,
    base: String,
    ticket: String,
}

impl Link {
    fn new(id: &SessionId, dial: &Dial) -> Self {
        Self {
            client: dial.models().client(),
            base: format!("{}/__cdeck/api/sessions/{id}", dial.daemon),
            ticket: dial.ticket.clone(),
        }
    }

    async fn post<T: Serialize + Sync>(
        &self,
        what: &str,
        body: &T,
        limit: Duration,
    ) -> Result<bytes::Bytes, reqwest::Error> {
        self.client
            .post(format!("{}/{what}", self.base))
            .bearer_auth(&self.ticket)
            .json(body)
            .timeout(limit)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await
    }

    /// The next orders, however long it takes; while the daemon is away it is asked again.
    async fn work(&self, work: &Work) -> Orders {
        let mut pause = Duration::from_millis(100);
        loop {
            match self.post("work", work, HOLD * 2).await {
                Ok(body) => return serde_json::from_slice(&body).unwrap_or_default(),
                Err(error) => tracing::debug!(%error, "the daemon is away"),
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(Duration::from_secs(5));
        }
    }

    async fn say_last(&self, journal: &Journal) {
        let now = journal.now();
        let mut feed = Feed {
            seq: now.seq,
            ..Feed::default()
        };
        feed.tell(&now);
        self.feed(&feed).await;
    }

    /// Not repeated: the next one says more, and what was missed is in the log.
    async fn feed(&self, feed: &Feed) {
        if let Err(error) = self.post("feed", feed, Duration::from_secs(5)).await {
            tracing::debug!(%error, "the daemon did not take the feed");
        }
    }
}
