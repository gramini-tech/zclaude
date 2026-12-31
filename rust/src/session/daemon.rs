//! A worker's line to the daemon of its machine: one stream for as long as the worker lives. Orders
//! come down on it; how the session is goes up, and so does what the session wants of its children.
//! The daemon may go and come back. What was asked and has no answer is then asked again, and an
//! order that comes a second time is answered from memory, so nothing is done twice.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::stream::{self, Stream};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};

use super::journal::Journal;
use super::list::List;
use super::order::{Order, Refused};
use super::wired::{self, Done};
use super::worker::Dial;
use crate::wire::made::team_client::TeamClient;
use crate::wire::made::{Down, Fed, Outcome, Up, down, up};
use crate::wire::over::{self, MOST, Over};

/// How long it may take to reach the daemon, and to be rid of the last words.
const REACH: Duration = Duration::from_secs(5);
/// The daemon is away: how soon it is tried again, and how rarely at the end.
const SOON: Duration = Duration::from_millis(100);
const SELDOM: Duration = Duration::from_secs(5);
/// So many outcomes are remembered: more than can be on their way when a line breaks.
const REMEMBERED: usize = 256;

/// The orders as they come.
pub type Orders = mpsc::UnboundedReceiver<Order>;

#[derive(Debug, Clone)]
pub struct Daemon(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    journal: Arc<Journal>,
    orders: mpsc::UnboundedSender<Order>,
    out: Mutex<Out>,
    taken: Mutex<Taken>,
    is_busy: AtomicBool,
    leaving: watch::Sender<Leaving>,
}

#[derive(Debug, Default)]
struct Out {
    stream: Option<Ends>,
    asked: BTreeMap<String, Asked>,
}

/// The two ends that go into a stream. What is told as it happens waits for room.
#[derive(Debug, Clone)]
struct Ends {
    says: mpsc::UnboundedSender<Up>,
    feeds: mpsc::Sender<Up>,
}

#[derive(Debug)]
struct Asked {
    what: Up,
    answer: oneshot::Sender<down::Is>,
}

/// The orders that this worker has had.
#[derive(Debug, Default)]
struct Taken {
    doing: BTreeSet<String>,
    done: VecDeque<Outcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaving {
    No,
    Wanted,
    Over,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

const fn up(is: up::Is) -> Up {
    Up { is: Some(is) }
}

/// Nobody is told of what a power cut could take back.
pub(super) async fn settle(journal: &Journal) {
    if let Err(error) = journal.settled().await {
        tracing::error!(%error, "the log does not reach the disk");
    }
}

/// Until the session wants to leave.
async fn left(leaving: &mut watch::Receiver<Leaving>) {
    let _ = leaving.wait_for(|leaving| *leaving != Leaving::No).await;
}

/// What comes out of the two ends, until both are gone.
fn joined(
    says: mpsc::UnboundedReceiver<Up>,
    feeds: mpsc::Receiver<Up>,
) -> impl Stream<Item = Up> + Send + 'static {
    let says = stream::unfold(says, |mut says| async { Some((says.recv().await?, says)) });
    let feeds = stream::unfold(feeds, |mut feeds| async {
        Some((feeds.recv().await?, feeds))
    });
    stream::select(says, feeds)
}

async fn shaken<S>(stream: S) -> Result<Over, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let shaken = over::client().handshake(TokioIo::new(stream)).await;
    let (send, connection) = shaken.map_err(|error| error.to_string())?;
    // It ends with the last who asks on it.
    tokio::spawn(connection);
    Ok(Over(send))
}

async fn reached(dial: &Dial) -> Result<Over, String> {
    if let Some(socket) = &dial.socket {
        return by_socket(socket).await;
    }
    let base: http::Uri = dial.daemon.parse().map_err(|_| "that is no address")?;
    let (host, port) = base.host().zip(base.port_u16()).ok_or("it has no port")?;
    let stream = TcpStream::connect((host, port)).await;
    let stream = stream.map_err(|error| error.to_string())?;
    let _ = stream.set_nodelay(true);
    shaken(stream).await
}

#[cfg(unix)]
async fn by_socket(socket: &Path) -> Result<Over, String> {
    let stream = tokio::net::UnixStream::connect(socket).await;
    shaken(stream.map_err(|error| error.to_string())?).await
}

#[cfg(not(unix))]
fn by_socket(_: &Path) -> std::future::Ready<Result<Over, String>> {
    std::future::ready(Err("there are no such sockets here".to_owned()))
}

/// One stream from its first word to its end.
async fn has_told(daemon: &Daemon, dial: &Dial) -> Result<(), String> {
    let reached = tokio::time::timeout(REACH, reached(dial)).await;
    let over = reached.map_err(|_| "no answer in time")??;
    let ups = daemon.begin().await;
    let mut client = TeamClient::new(over).max_decoding_message_size(MOST);
    let mut request = tonic::Request::new(ups);
    let ticket = format!("Bearer {}", dial.ticket).parse();
    let ticket = ticket.map_err(|_| "that is no ticket")?;
    request.metadata_mut().insert("authorization", ticket);
    let answer = client.work(request).await;
    let mut downs = answer.map_err(|why| why.to_string())?.into_inner();
    let mut leaving = daemon.0.leaving.subscribe();
    let mut has_left = false;
    loop {
        tokio::select! {
            down = downs.message() => match down.map_err(|why| why.to_string())? {
                Some(down) => daemon.hears(down),
                None => return Ok(()),
            },
            () = left(&mut leaving), if !has_left => {
                has_left = true;
                daemon.says(up::Is::Fed(daemon.now().await));
                // The daemon ends the stream once it has had all of it.
                locked(&daemon.0.out).stream = None;
            }
        }
    }
}

/// The id of the question that `down` answers.
fn answers(down: &down::Is) -> &str {
    match down {
        down::Is::Outcome(is) => &is.id,
        down::Is::Started(is) => &is.id,
        down::Is::Children(is) => &is.id,
        down::Is::Order(is) => &is.id,
    }
}

/// A question to the daemon, which is asked for as long as this is held.
#[derive(Debug)]
pub struct Asking {
    of: Daemon,
    id: String,
    answer: oneshot::Receiver<down::Is>,
}

impl Asking {
    /// The answer, however long it takes.
    pub async fn answer(&mut self) -> Option<down::Is> {
        (&mut self.answer).await.ok()
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        locked(&self.of.0.out).asked.remove(&self.id);
    }
}

/// What is known of an order that comes.
enum Before {
    /// It is to be done now.
    Nothing,
    Doing,
    Done(Outcome),
}

impl Taken {
    /// The order `id` comes.
    fn takes(&mut self, id: &str) -> Before {
        match self.done.iter().find(|done| done.id == id) {
            Some(done) => Before::Done(done.clone()),
            None if self.doing.insert(id.to_owned()) => Before::Nothing,
            None => Before::Doing,
        }
    }

    /// One that was refused had no effect, so that it may come again.
    fn ends(&mut self, outcome: &Outcome) {
        self.doing.remove(&outcome.id);
        if outcome.refused.is_empty() {
            self.done.push_back(outcome.clone());
        }
        let many = self.done.len().saturating_sub(REMEMBERED);
        self.done.drain(..many);
    }
}

impl Daemon {
    /// The line of `journal`'s session, which [`Daemon::stay`] opens.
    #[must_use]
    pub fn of(journal: Arc<Journal>) -> (Self, Orders) {
        let (orders, come) = mpsc::unbounded_channel();
        let inner = Inner {
            journal,
            orders,
            out: Mutex::default(),
            taken: Mutex::default(),
            is_busy: AtomicBool::new(false),
            leaving: watch::Sender::new(Leaving::No),
        };
        (Self(Arc::new(inner)), come)
    }

    /// Keep a stream to the daemon, until the session leaves ([`Daemon::leave`]).
    pub async fn stay(self, dial: Dial) {
        let mut leaving = self.0.leaving.subscribe();
        let mut pause = SOON;
        loop {
            // From then on it is tried once more.
            let was_leaving = *leaving.borrow_and_update() != Leaving::No;
            let told = has_told(&self, &dial).await;
            locked(&self.0.out).stream = None;
            let is_leaving = *leaving.borrow() != Leaving::No;
            if was_leaving || (is_leaving && told.is_ok()) {
                self.0.leaving.send_replace(Leaving::Over);
                return;
            }
            if let Err(why) = &told {
                tracing::debug!(why, "the daemon is away");
            }
            pause = if told.is_ok() {
                SOON
            } else {
                (pause * 2).min(SELDOM)
            };
            let _ = tokio::time::timeout(pause, leaving.changed()).await;
        }
    }

    /// The stream up, which starts with how the session is and with what has no answer yet.
    async fn begin(&self) -> impl Stream<Item = Up> + Send + 'static {
        let (says, said) = mpsc::unbounded_channel();
        let (feeds, fed) = mpsc::channel(1);
        let now = self.now().await;
        let mut out = locked(&self.0.out);
        let asked = out.asked.values().map(|asked| asked.what.clone());
        for what in std::iter::once(up(up::Is::Fed(now))).chain(asked) {
            let _ = says.send(what);
        }
        out.stream = Some(Ends { says, feeds });
        joined(said, fed)
    }

    /// All there is to say of how the session is.
    async fn now(&self) -> Fed {
        settle(&self.0.journal).await;
        Fed {
            seq: self.0.journal.now().seq,
            busy: Some(self.0.is_busy.load(Ordering::SeqCst)),
            ..self.stands()
        }
    }

    /// What lists show of it.
    fn stands(&self) -> Fed {
        let now = self.0.journal.now();
        let asks = now.asks.iter().map(|open| open.ask.id.0.clone());
        Fed {
            state: Some(now.state.word().to_owned()),
            list: self.0.journal.list(List::seq),
            asks: asks.collect(),
            ..Fed::default()
        }
    }

    fn says(&self, is: up::Is) {
        if let Some(stream) = &locked(&self.0.out).stream {
            let _ = stream.says.send(up(is));
        }
    }

    fn hears(&self, down: Down) {
        match down.is {
            Some(down::Is::Order(order)) => self.comes(&order),
            Some(answer) => {
                let asked = locked(&self.0.out).asked.remove(answers(&answer));
                if let Some(asked) = asked {
                    let _ = asked.answer.send(answer);
                }
            }
            None => {}
        }
    }

    fn comes(&self, order: &crate::wire::made::Order) {
        let before = locked(&self.0.taken).takes(&order.id);
        match before {
            Before::Done(done) => self.says(up::Is::Outcome(done)),
            Before::Doing => {}
            Before::Nothing => match wired::order_of(order) {
                // Whoever leaves takes none: the next worker gets it.
                Ok(read) => drop(self.0.orders.send(read)),
                Err(why) => self.settled(&order.id, &Err(why)),
            },
        }
    }

    /// Say what became of an order.
    pub fn settled(&self, id: &str, done: &Result<Done, Refused>) {
        let outcome = wired::outcome(id, done);
        locked(&self.0.taken).ends(&outcome);
        self.says(up::Is::Outcome(outcome));
    }

    /// Something runs that need not say a word for hours, or does no more.
    pub fn is_busy(&self, is_busy: bool) {
        if self.0.is_busy.swap(is_busy, Ordering::SeqCst) != is_busy {
            self.says(up::Is::Fed(Fed {
                seq: self.0.journal.now().seq,
                busy: Some(is_busy),
                ..Fed::default()
            }));
        }
    }

    /// Pass on `live`, and that the log has grown to `seq`. Not repeated: the next one says more, and
    /// what was missed is in the log.
    pub async fn feed(&self, seq: u64, has_grown: bool, live: Vec<bytes::Bytes>) {
        let fed = if has_grown {
            settle(&self.0.journal).await;
            self.stands()
        } else {
            Fed::default()
        };
        let feeds = locked(&self.0.out).stream.as_ref().map(|s| s.feeds.clone());
        if let Some(feeds) = feeds {
            let fed = up::Is::Fed(Fed { seq, live, ..fed });
            let _ = feeds.send(up(fed)).await;
        }
    }

    /// Ask something under an id that is the question's own.
    #[must_use]
    pub fn ask(&self, id: String, what: up::Is) -> Asking {
        let (answer, comes) = oneshot::channel();
        let what = up(what);
        let mut out = locked(&self.0.out);
        if let Some(stream) = &out.stream {
            let _ = stream.says.send(what.clone());
        }
        out.asked.insert(id.clone(), Asked { what, answer });
        drop(out);
        Asking {
            of: self.clone(),
            id,
            answer: comes,
        }
    }

    /// The last events reach whoever watches before the process is gone.
    pub async fn leave(&self) {
        let mut leaving = self.0.leaving.subscribe();
        self.0.leaving.send_if_modified(|now| {
            let is_new = *now == Leaving::No;
            *now = if is_new { Leaving::Wanted } else { *now };
            is_new
        });
        let over = leaving.wait_for(|leaving| *leaving == Leaving::Over);
        let _ = tokio::time::timeout(REACH, over).await;
    }

    /// What goes up, for a test that is the daemon itself.
    #[cfg(test)]
    pub async fn heard_by_a_test(&self) -> impl Stream<Item = Up> + Send + 'static {
        self.begin().await
    }

    /// What comes down, from a test that is the daemon itself.
    #[cfg(test)]
    pub fn told_by_a_test(&self, is: down::Is) {
        self.hears(Down { is: Some(is) });
    }
}

#[cfg(test)]
#[path = "daemon_tests.rs"]
mod tests;
