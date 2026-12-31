//! `cdeck session <id>`: the process a session works in. It opens the log as its one writer,
//! starts the session's harness, and dials the daemon for orders; it listens on nothing. The
//! daemon may go and come back, and the work goes on meanwhile. When there has been nothing to
//! do for a while it ends, and the next order starts it again.

use std::future::ready;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::unbounded_channel;
use tokio::task::JoinSet;

use super::ask::Field;
use super::container;
use super::event::{Body, Fault, Opened, TurnEnd};
use super::ids::{AskId, SessionId};
use super::journal::{Journal, Taken, unwritten};
use super::list::List;
use super::log::{self, LogError};
use super::options;
use super::order::{Order, Refused, What};
use crate::clock::{self, Keeper};
use crate::harness::{self, Delta, Live, Models, Place, Running, Start};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool::blocking;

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
            agent: None,
        }
    }
}

/// Run `command` to its end, however long that takes, with `dial` on its input.
pub async fn dialled(command: Command, dial: &Dial) -> std::io::Result<()> {
    let mut child = tokio::process::Command::from(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&serde_json::to_vec(dial)?).await?;
    }
    let status = child.wait().await?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| std::io::Error::other(format!("it ended with {status}")))
}

/// The ticket of a session's worker, made from the router's own token `key`, so that none is
/// stored. See [`crate::router::sessions::Sessions::ticket`].
#[must_use]
pub fn ticket(key: &str, id: &SessionId) -> String {
    let name = [b"cdeck session ", id.as_str().as_bytes()].concat();
    let mac = crate::model::cipher::mac(key.as_bytes(), &name);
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
    /// Something runs that need not say a word for hours, such as a build.
    #[serde(default)]
    pub is_busy: bool,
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
    /// The last change of its list, told with the state.
    #[serde(default)]
    pub list: u64,
    /// The questions that are open, told with the state.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<AskId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub live: Vec<Delta>,
}

impl Feed {
    fn tell(&mut self, journal: &Journal) {
        let now = journal.now();
        self.list = journal.list(List::seq);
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
    let run = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let ended = run.block_on(async {
        clock::begin(&Home::from_env(env)?, env, Keeper::Worker);
        if inside {
            crate::fleet::variables::hide_what_was_given(env);
            in_container(id.into(), env).await
        } else {
            here(id.into(), env).await
        }
    });
    // Nothing is left that has to end by itself.
    run.shutdown_background();
    ended
}

/// The worker in a session's container: what comes after the first line is the other side's.
async fn in_container(id: SessionId, env: &Env) -> anyhow::Result<()> {
    let (from, to) = container::wire::ends()?;
    let mut from = tokio::io::BufReader::new(from);
    let mut said = String::new();
    from.read_line(&mut said).await?;
    let dial = serde_json::from_str(&said)?;
    container::wire::begin(from, to).await?;
    let (home, program) = this(env)?;
    work(&home, &id, env.clone(), dial, program, None).await
}

async fn here(id: SessionId, env: &Env) -> anyhow::Result<()> {
    let dial = given().await?;
    let (home, program) = this(env)?;
    let opened = opened(&home, &id)?;
    let mut fault = None;
    if opened.image.is_some() {
        fault = led(&home, &opened, &dial, env).await?;
        if fault.is_none() {
            return Ok(());
        }
    }
    work(&home, &id, env.clone(), dial, program, fault).await
}

/// Who to dial, from the standard input.
async fn given() -> anyhow::Result<Dial> {
    let said = blocking(|| std::io::read_to_string(std::io::stdin())).await?;
    Ok(serde_json::from_str(&said)?)
}

/// Where this program keeps its things, and what it is.
fn this(env: &Env) -> anyhow::Result<(Home, PathBuf)> {
    Ok((Home::from_env(env)?, std::env::current_exe()?))
}

fn opened(home: &Home, id: &SessionId) -> Result<Opened, LogError> {
    log::ends(&log::dir_of(home, id)?, 0).map(|(opened, _)| opened)
}

/// Lead the session's container, and say in the session what takes long meanwhile.
async fn led(
    home: &Home,
    opened: &Opened,
    dial: &Dial,
    env: &Env,
) -> anyhow::Result<Option<Fault>> {
    let (tell, mut told) = unbounded_channel();
    let ahead = async {
        while let Some(text) = told.recv().await {
            if let Err(error) = tell_ahead(home, &opened.id, dial, text).await {
                tracing::warn!(%error, "the session was not told what takes long");
            }
        }
    };
    let (led, ()) = tokio::join!(container::lead(home, opened, dial, env, tell), ahead);
    led
}

/// Say something in the session before its worker runs: only whoever holds the log can.
async fn tell_ahead(home: &Home, id: &SessionId, dial: &Dial, text: String) -> anyhow::Result<()> {
    let journal = open(home, id).await?;
    journal.append(Body::Told {
        key: "box".to_owned(),
        value: serde_json::Value::Null,
        text,
        quoted: None,
    })?;
    Link::new(id, dial).say_last(&journal).await;
    Ok(())
}

/// Open the log, waiting for a worker that is just ending.
async fn open(home: &Home, id: &SessionId) -> Result<Journal, LogError> {
    let until = Instant::now() + HELD;
    loop {
        let (home, id) = (home.clone(), id.clone());
        match blocking(move || Journal::resume(&home, &id)).await {
            Err(LogError::Held { .. }) if Instant::now() < until => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            other => return other,
        }
    }
}

fn started(start: Start) -> Result<Box<dyn Running>, Fault> {
    let name = &start.journal.opened().harness;
    let Some(harness) = harness::find(name) else {
        let text = format!("There is no harness {name:?} in this version.");
        return Err(Fault::new(text));
    };
    harness.open(start)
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
    let harness = harness::find(&journal.opened().harness);
    let opened = match fault {
        Some(fault) => Err(fault),
        // It reads all that the session starts from.
        None => blocking(move || started(start)).await,
    };
    let offered = harness.map_or(vec![], |harness| harness.options(dial.place));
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
        work.is_busy = running.is_busy();
        let orders = tokio::select! {
            orders = link.work(&work) => orders,
            () = tokio::time::sleep(idle.min(HOLD)), if !has_news => Orders::default(),
            () = wanted(journal), if !has_news => Orders::default(),
        };
        work.done.clear();
        for Queued { n, order } in orders.orders {
            let refused = carry_out(journal, running, offered, &order).await.err();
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

async fn carry_out(
    journal: &Journal,
    running: &mut dyn Running,
    offered: &[Field],
    order: &Order,
) -> Result<(), Refused> {
    // Before it is in the log, which every later worker goes by.
    if let What::Set { values } = &order.what {
        options::check(offered, values).map_err(Refused::Invalid)?;
    }
    if let Some(done) = running.command(order).await {
        return done;
    }
    running.can_take(order)?;
    match journal.take(order)? {
        Taken::New => {
            journal.settled().await.map_err(unwritten)?;
            running.order(order).await
        }
        Taken::Again => Ok(()),
    }
}

/// Stands in for a harness that could not start: each prompt is answered with the reason.
struct Broken {
    journal: Arc<Journal>,
    fault: Fault,
}

impl Running for Broken {
    fn order<'a>(&'a mut self, order: &'a Order) -> BoxFuture<'a, Result<(), Refused>> {
        let done = match order.what {
            What::Say { .. } => self
                .journal
                .end(None, TurnEnd::Failed(self.fault.clone()))
                .map(|_| ())
                .map_err(|error| Refused::Invalid(error.to_string())),
            What::End | What::Stop => Ok(()),
            _ => Err(Refused::Cannot(self.fault.what.clone())),
        };
        Box::pin(ready(done))
    }

    fn is_busy(&self) -> bool {
        false
    }
}

/// Nobody is told of what a power cut could take back.
async fn settle(journal: &Journal) {
    if let Err(error) = journal.settled().await {
        tracing::error!(%error, "the log does not reach the disk");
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
            settle(&journal).await;
            feed.tell(&journal);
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
        settle(journal).await;
        let now = journal.now();
        let mut feed = Feed {
            seq: now.seq,
            ..Feed::default()
        };
        feed.tell(journal);
        self.feed(&feed).await;
    }

    /// Not repeated: the next one says more, and what was missed is in the log.
    async fn feed(&self, feed: &Feed) {
        if let Err(error) = self.post("feed", feed, Duration::from_secs(5)).await {
            tracing::debug!(%error, "the daemon did not take the feed");
        }
    }
}
