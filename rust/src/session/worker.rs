//! What a session's process does (`super::process`): it opens the log as its one writer, starts the
//! session's harness, and dials the daemon for orders; it listens on nothing. The daemon may go
//! and come back, and the work goes on meanwhile. When there has been nothing to do for a while it
//! ends, and the next order starts it again.

use std::future::ready;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinSet;

use super::ask::Field;
use super::daemon::{Daemon, Orders};
use super::event::{Fault, TurnEnd};
use super::ids::SessionId;
use super::journal::{Journal, Taken, unwritten};
use super::log::LogError;
use super::options;
use super::order::{Order, Refused, What};
use super::wired::{Done, packed};
use crate::harness::{self, Live, Models, Place, Running, Start};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool::blocking;

/// With nothing to do for this long, the process ends.
const IDLE: Duration = Duration::from_secs(600);
/// The same for one whose harness could not start.
const BROKEN: Duration = Duration::from_secs(1);
/// How long the worker before this one may take to let go of the log.
const HELD: Duration = Duration::from_secs(5);
/// How often a worker that is left alone looks whether it still has something to do.
const LOOKS: Duration = Duration::from_secs(20);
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

/// Open the log, waiting for a worker that is just ending.
pub(super) async fn open(home: &Home, id: &SessionId) -> Result<Journal, LogError> {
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
    let words = Live::default();
    let mut line = Line::to(&dial, &journal, words.clone());
    let start = Start {
        journal: Arc::clone(&journal),
        daemon: line.daemon.clone(),
        live: words,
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
    serve(&mut line, &journal, running.as_mut(), &offered, idle).await;
    drop(running);
    line.daemon.leave().await;
    Ok(())
}

/// A session's line to the daemon, and what comes and goes on it for as long as this is held.
#[derive(Debug)]
struct Line {
    daemon: Daemon,
    orders: Orders,
    _tasks: JoinSet<()>,
}

impl Line {
    fn to(dial: &Dial, journal: &Arc<Journal>, live: Live) -> Self {
        let (daemon, orders) = Daemon::of(Arc::clone(journal));
        let mut tasks = JoinSet::new();
        tasks.spawn(daemon.clone().stay(dial.clone()));
        tasks.spawn(feed(daemon.clone(), Arc::clone(journal), live));
        Self {
            daemon,
            orders,
            _tasks: tasks,
        }
    }
}

/// A session on the deck whose process somebody else started and ends.
#[derive(Debug)]
pub struct Attended {
    daemon: Daemon,
    /// Ended with this.
    _serving: JoinSet<()>,
}

impl Attended {
    /// Take the orders of `journal`'s session for `running`, and tell the daemon what happens in
    /// it, for as long as this is held.
    #[must_use]
    pub fn at(dial: &Dial, journal: &Arc<Journal>, mut running: Box<dyn Running>) -> Self {
        let mut line = Line::to(dial, journal, Live::default());
        let (daemon, log) = (line.daemon.clone(), Arc::clone(journal));
        let mut serving = JoinSet::new();
        serving.spawn(async move {
            serve(&mut line, &log, running.as_mut(), &[], Duration::MAX).await;
        });
        Self {
            daemon,
            _serving: serving,
        }
    }

    /// The last events reach whoever watches before the process is gone.
    pub async fn leave(self) {
        self.daemon.leave().await;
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

/// Whether the session has something to do by itself.
fn is_at_work(journal: &Journal, running: &dyn Running) -> bool {
    !journal.unanswered().is_empty() || running.is_busy() || journal.is_waiting_for_a_wake()
}

/// Take orders until the session is over or has been idle.
async fn serve(
    line: &mut Line,
    journal: &Journal,
    running: &mut dyn Running,
    offered: &[Field],
    idle: Duration,
) {
    // One that is over still says so to whoever orders something.
    let was_over = journal.is_closed();
    let idle = if was_over { idle.min(BROKEN) } else { idle };
    let mut quiet_since = Instant::now();
    loop {
        line.daemon.is_busy(running.is_busy());
        let order = tokio::select! {
            order = line.orders.recv() => order,
            () = tokio::time::sleep(idle.min(LOOKS)) => None,
            () = wanted(journal) => None,
        };
        if let Some(order) = &order {
            let since = journal.now().seq;
            let done = carry_out(journal, running, offered, order).await;
            let shown = vec![];
            // Whoever hears what became of it knows whether more is to come.
            line.daemon.is_busy(running.is_busy());
            line.daemon
                .settled(&order.id.0, &done.map(|()| Done { since, shown }));
        }
        if journal.is_closed() && !was_over {
            return;
        }
        if order.is_some() || is_at_work(journal, running) {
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

/// Tell the daemon that the log grew, and pass on the words as they come.
async fn feed(daemon: Daemon, journal: Arc<Journal>, live: Live) {
    let mut grew = journal.follow();
    let mut words = live.follow();
    let mut last = 0;
    loop {
        let mut said = Vec::new();
        tokio::select! {
            changed = grew.changed() => if changed.is_err() { return },
            word = words.recv() => match word {
                Ok(word) => said.push(packed(&word)),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            },
        }
        // Everything that came meanwhile goes with it: at most one message is under way.
        while let Ok(word) = words.try_recv() {
            said.push(packed(&word));
        }
        let seq = *grew.borrow_and_update();
        let has_grown = seq > last;
        if has_grown || !said.is_empty() {
            last = seq;
            daemon.feed(seq, has_grown, said).await;
        }
    }
}
