//! The daemon's side of the terminals. It knows which ones there are from their holders, which come
//! back to it by themselves, and it puts who looks and the holder on the two ends of one call.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::{self, Stream};
use hyper::body::Incoming;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tonic::{Request, Response, Status, Streaming};

use super::holder::{Given, VERB};
use super::lines::{Line, Lines};
use super::ticket;
use super::waiting::Waiting;
use crate::model::api::{ApiError, ErrorKind, Reply};
use crate::model::cipher::{is_same, random};
use crate::model::paths::hex;
use crate::native::keep::group;
use crate::session::worker::dialled;
use crate::wire::made::deck_server::{Deck, DeckServer};
use crate::wire::made::holder_server::{Holder, HolderServer};
use crate::wire::made::{Done, Drawn, Facts, Held, Told, Typed, Unlock, held, told};
use crate::wire::over::{Body, MOST, answered};

/// What the calls of a holder begin with.
pub const HOLDERS: &str = "/cdeck.Holder/";
/// How long a new terminal may take to come, and a holder to take up somebody who looks.
const COMES: Duration = Duration::from_secs(10);
/// How long a holder may take to answer: `sudo` lets somebody wait who gave a wrong password.
const ANSWERS: Duration = Duration::from_secs(70);

/// How a holder is started, run to its end.
pub type Spawn = dyn Fn(Given) -> BoxFuture<'static, std::io::Result<()>> + Send + Sync;

/// The terminals of this machine.
pub struct Terminals {
    /// The router's token, which the tickets are made from.
    key: String,
    spawn: Box<Spawn>,
    lines: Lines,
    waits: Waiting,
}

type Flow<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

fn fresh() -> String {
    // The system's randomness failing leaves zeros: the second terminal is then refused as the first.
    hex(&random::<8>().unwrap_or_default())
}

fn gone(id: &str) -> ApiError {
    ApiError::not_found(format!("There is no terminal {id:?} here any more."))
}

/// A terminal as surfaces show it.
fn row(id: &str, facts: &Facts) -> Value {
    json!({
        "id": id, "folder": facts.folder, "session": facts.session, "command": facts.command,
        "ask": facts.ask, "by": facts.by, "since_ms": facts.since_ms, "locked": facts.locked,
        "viewers": facts.viewers, "runs": facts.runs, "ended": facts.ended,
    })
}

impl Terminals {
    /// `changed` is told whenever a terminal comes, goes or is another than before.
    #[must_use]
    pub fn new(
        key: String,
        spawn: Box<Spawn>,
        changed: Box<dyn Fn(Value) + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            key,
            spawn,
            lines: Lines::new(changed),
            waits: Waiting::default(),
        })
    }

    /// The terminal that `ticket` is for.
    fn of_ticket(&self, given: &str) -> Option<String> {
        let (id, _) = given.strip_prefix("cdt_")?.split_once('.')?;
        let right = ticket(&self.key, id);
        is_same(right.as_bytes(), given.as_bytes()).then(|| id.to_owned())
    }

    #[must_use]
    pub fn list(&self) -> Value {
        let held = self.lines.held.borrow();
        let rows = held.iter().map(|(id, line)| row(id, &line.facts));
        json!({ "terminals": rows.collect::<Vec<_>>() })
    }

    /// Open one as `given` says, and wait until it is there.
    pub async fn open(self: &Arc<Self>, given: Given) -> Reply {
        let id = fresh();
        tracing::info!(
            terminal = id,
            by = given.by,
            folder = given.folder,
            "a terminal is opened"
        );
        let given = Given {
            ticket: ticket(&self.key, &id),
            ..given
        };
        let mut held = self.lines.held.subscribe();
        let mut runs = tokio::spawn((self.spawn)(given));
        let came = tokio::select! {
            came = held.wait_for(|held| held.contains_key(&id)) => came.is_ok(),
            _ = &mut runs => false,
            () = tokio::time::sleep(COMES) => false,
        };
        if !came {
            let why =
                "The terminal did not open. `cdeck router status` names the log that says why.";
            return Err(ApiError::internal(why));
        }
        let held = self.lines.held.borrow();
        let line = held.get(&id).ok_or_else(|| gone(&id))?;
        Ok(row(&id, &line.facts))
    }

    /// Say something to the holder of `id`, and wait for what comes of it.
    async fn asks(&self, id: &str, is: impl FnOnce(String) -> told::Is) -> Result<Done, ApiError> {
        let ask = fresh();
        let answered = self.waits.asks(id, &ask);
        let told = self.lines.tells(id, is(ask.clone()));
        let done = tokio::time::timeout(told.map_or(Duration::ZERO, |()| ANSWERS), answered).await;
        self.waits.has_asked(id, &ask);
        told.ok_or_else(|| gone(id))?;
        let silent = || ApiError::new(ErrorKind::Upstream, "The terminal did not answer.");
        done.ok().and_then(Result::ok).ok_or_else(silent)
    }

    /// Unlock `sudo` there. Without a password: see whether it wants one.
    pub async fn unlock(&self, id: &str, password: &str) -> Reply {
        if password.contains(['\n', '\r', '\0']) {
            return Err(ApiError::invalid("A password is one line."));
        }
        let password = password.to_owned();
        let unlock = |id| told::Is::Unlock(Unlock { id, password });
        let done = self.asks(id, unlock).await?;
        let refused = Some(done.refused).filter(|why| !why.is_empty());
        Ok(json!({ "open": !done.needs_password && refused.is_none(), "refused": refused }))
    }

    /// End all that runs there, and say what does not end.
    pub async fn end(&self, id: &str, by: &str) -> Reply {
        tracing::info!(terminal = id, by, "a terminal is ended");
        let done = self.asks(id, told::Is::HangUp).await?;
        Ok(json!({ "still": done.still }))
    }
}

/// Answer a call of somebody who looks at the terminal `id`, whom the caller has let in.
pub async fn looked_at(
    all: &Arc<Terminals>,
    id: &str,
    request: http::Request<Incoming>,
) -> http::Response<Body> {
    let at = At::of(all, id);
    let request = to_service(request, "/cdeck.Deck/Terminal");
    answered(DeckServer::new(at).max_decoding_message_size(MOST), request).await
}

/// Answer a call of a holder; `None` where it has `given` no ticket of a terminal.
pub async fn answers_a_holder(
    all: &Arc<Terminals>,
    given: &str,
    request: http::Request<Incoming>,
) -> Option<http::Response<Body>> {
    let at = At::of(all, &all.of_ticket(given)?);
    let holder = HolderServer::new(at).max_decoding_message_size(MOST);
    Some(answered(holder, request).await)
}

/// The call at another path of this API, as the service that answers it knows it.
fn to_service(mut request: http::Request<Incoming>, path: &'static str) -> http::Request<Incoming> {
    *request.uri_mut() = http::Uri::from_static(path);
    request
}

/// A call about one terminal.
struct At {
    all: Arc<Terminals>,
    id: String,
}

impl At {
    fn of(all: &Arc<Terminals>, id: &str) -> Self {
        Self {
            all: Arc::clone(all),
            id: id.to_owned(),
        }
    }
}

#[tonic::async_trait]
impl Deck for At {
    type TerminalStream = Flow<Drawn>;

    async fn terminal(
        &self,
        typed: Request<Streaming<Typed>>,
    ) -> Result<Response<Self::TerminalStream>, Status> {
        let (viewer, comes) = self.all.waits.looks(&self.id, typed.into_inner());
        let told = self.all.lines.tells(&self.id, told::Is::Serve(viewer));
        let drawn = tokio::time::timeout(told.map_or(Duration::ZERO, |()| COMES), comes).await;
        self.all.waits.page(&self.id, viewer);
        let silent = || Status::unavailable("the terminal is gone or does not answer");
        let drawn = drawn.ok().and_then(Result::ok).ok_or_else(silent)?;
        Ok(Response::new(Box::pin(drawn)))
    }
}

#[tonic::async_trait]
impl Holder for At {
    type HoldStream = Flow<Told>;
    type ServeStream = Flow<Typed>;

    async fn hold(
        &self,
        says: Request<Streaming<Held>>,
    ) -> Result<Response<Self::HoldStream>, Status> {
        let (to, told) = mpsc::unbounded_channel();
        let number = self.all.waits.next_number();
        let holding = Holding {
            at: Self::of(&self.all, &self.id),
            number,
            to,
        };
        tokio::spawn(holding.hears(says.into_inner()));
        let told = stream::unfold(told, |mut told| async {
            Some((Ok(told.recv().await?), told))
        });
        Ok(Response::new(Box::pin(told)))
    }

    async fn serve(
        &self,
        drawn: Request<Streaming<Drawn>>,
    ) -> Result<Response<Self::ServeStream>, Status> {
        let viewer = drawn.metadata().get("viewer");
        let viewer = viewer.and_then(|viewer| viewer.to_str().ok()?.parse().ok());
        let viewer = viewer.ok_or_else(|| Status::invalid_argument("which viewer?"))?;
        let page = self.all.waits.page(&self.id, viewer);
        let left = || Status::cancelled("whoever looked has left");
        let (typed, to) = page.ok_or_else(left)?;
        to.send(drawn.into_inner()).map_err(|_| left())?;
        Ok(Response::new(Box::pin(typed)))
    }
}

/// One line of a holder, while it lasts.
struct Holding {
    at: At,
    number: u64,
    to: mpsc::UnboundedSender<Told>,
}

impl Holding {
    async fn hears(self, mut says: Streaming<Held>) {
        while let Ok(Some(said)) = says.message().await {
            match said.is {
                Some(held::Is::Facts(facts)) => self.stands(facts),
                Some(held::Is::Done(done)) => self.answers(done),
                None => {}
            }
        }
        self.at.all.lines.loses(&self.at.id, self.number);
    }

    fn answers(&self, done: Done) {
        let asked = self.at.all.waits.has_asked(&self.at.id, &done.id);
        // Whoever asked may have gone.
        let _ = asked.map(|asked| asked.send(done));
    }

    /// Its terminal is as `facts` say.
    fn stands(&self, facts: Facts) {
        let ended = facts.ended;
        let line = Line {
            number: self.number,
            says: self.to.clone(),
            facts,
        };
        self.at.all.lines.stands(&self.at.id, line);
        if let Some(code) = ended {
            tracing::info!(terminal = self.at.id, code, "a terminal has ended");
            let is = Some(told::Is::Heard(true));
            let _ = self.to.send(Told { is });
        }
    }
}

/// How the daemon at `daemon` starts a holder: this program again, in a process group of its own, so
/// that the end of the daemon is not its end.
pub fn spawn_holder(daemon: String, program: std::path::PathBuf) -> Box<Spawn> {
    Box::new(move |given| {
        let mut command = std::process::Command::new(&program);
        command.arg(VERB);
        group::own(&mut command);
        let given = Given {
            daemon: daemon.clone(),
            ..given
        };
        Box::pin(async move { dialled(command, &given).await })
    })
}

#[cfg(test)]
#[cfg(unix)]
#[path = "kept_tests.rs"]
mod tests;
