//! The stream of a session's worker, for as long as it lives. Orders go down on it. Up come how the
//! session is, what became of its orders, and what it wants of its children: only the ticket of a
//! session opens its stream, so a child is reached by its own lead and by nobody else.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{self, Stream, StreamExt as _};
use hyper::body::Incoming;
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tonic::{Request, Response, Status, Streaming};

use super::line::Line;
use super::{Given, Sessions};
use crate::model::api::ApiError;
use crate::router::server::Body;
use crate::session::block::Block;
use crate::session::event::Body as Event;
use crate::session::ids::{ItemId, SessionId};
use crate::session::log::{self, LogError};
use crate::session::order::{Refused, What};
use crate::session::reading::live;
use crate::session::wired::{self, Done, LED, packed, unpacked};
use crate::wire::made::team_server::{Team, TeamServer};
use crate::wire::made::{Child, Children, Down, Look, NewChild, Order, Started, Up, down, up};
use crate::wire::over::{MOST, answered};

/// How long the process of a child may be away before nobody waits for it.
const BACK: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 10_000 });

struct AtWork {
    sessions: Arc<Sessions>,
    id: SessionId,
}

type Downs = Pin<Box<dyn Stream<Item = Result<Down, Status>> + Send>>;

#[tonic::async_trait]
impl Team for AtWork {
    type WorkStream = Downs;

    async fn work(&self, ups: Request<Streaming<Up>>) -> Result<Response<Downs>, Status> {
        let downs = self.sessions.attend(&self.id, ups.into_inner());
        Ok(Response::new(Box::pin(downs.map(Ok))))
    }
}

/// Answer the call of the worker of session `id`.
pub async fn answer(
    sessions: &Arc<Sessions>,
    id: SessionId,
    request: http::Request<Incoming>,
) -> http::Response<Body> {
    let at_work = AtWork {
        sessions: Arc::clone(sessions),
        id,
    };
    let team = TeamServer::new(at_work).max_decoding_message_size(MOST);
    answered(team, request).await
}

/// One stream of one worker.
struct Attending {
    sessions: Arc<Sessions>,
    id: SessionId,
    line: Arc<Line>,
    stream: u64,
    to: UnboundedSender<Down>,
}

fn say(to: &UnboundedSender<Down>, is: down::Is) {
    // Whoever is gone asks again on the next stream.
    let _ = to.send(Down { is: Some(is) });
}

impl Attending {
    async fn attend(self, mut ups: impl Stream<Item = Result<Up, Status>> + Unpin) {
        let mut worker = self.line.worker.subscribe();
        while worker.borrow_and_update().stream == self.stream {
            for order in self.line.unsent(self.stream) {
                say(&self.to, down::Is::Order(wired::order(&self.id, &order)));
            }
            tokio::select! {
                up = ups.next() => match up {
                    Some(Ok(up)) => self.hears(up),
                    _ => break,
                },
                _ = worker.changed() => {}
                () = self.to.closed() => break,
            }
        }
        self.line.goes(self.stream);
    }

    fn hears(&self, up: Up) {
        let (all, id, to) = (Arc::clone(&self.sessions), self.id.clone(), self.to.clone());
        match up.is {
            Some(up::Is::Fed(fed)) => self.sessions.feed(&self.id, fed),
            Some(up::Is::Outcome(outcome)) => {
                let done = wired::outcome_of(&outcome).map(|done| done.since);
                self.line.settle(&outcome.id, &done);
            }
            Some(up::Is::Order(order)) => {
                tokio::spawn(async move {
                    let done = all.leads(&id, &order).await;
                    say(&to, down::Is::Outcome(wired::outcome(&order.id, &done)));
                });
            }
            Some(up::Is::Child(child)) => {
                tokio::spawn(async move {
                    say(&to, down::Is::Started(all.starts(&id, child).await));
                });
            }
            Some(up::Is::Look(Look { id: look })) => {
                tokio::spawn(async move {
                    let children = all.look_after(&id).await;
                    say(&to, down::Is::Children(Children { id: look, children }));
                });
            }
            None => {}
        }
    }
}

/// What came of a command after event `since`, as far as the log has it: it may take a while.
fn came_of(
    events: &[crate::session::event::Event],
    (id, what): (&str, &What),
    since: u64,
) -> Option<Vec<Block>> {
    let events = live(events);
    let shown = |id: &str| ItemId(format!("{LED}{id}"));
    let after = events.iter().filter(|event| event.seq > since);
    let mut bodies = after.map(|event| &event.body);
    match what {
        // It may have come a second time, when it was done already.
        What::Run { .. } => events.iter().find_map(|event| match &event.body {
            Event::Shown { id: of, blocks, .. } if *of == shown(id) => Some(blocks.clone()),
            _ => None,
        }),
        What::Compact { .. } => bodies.find_map(|body| match body {
            Event::Window { .. } => Some(vec![]),
            Event::Folding { off: true } => Some(vec![Block::text("It stays as it was.")]),
            _ => None,
        }),
        What::Rewind { .. } => {
            let left = bodies.find_map(|body| match body {
                Event::Rewound { left, .. } => Some(left.join("\n")),
                _ => None,
            });
            let left = left.filter(|left| !left.is_empty());
            Some(left.map(Block::text).into_iter().collect())
        }
        _ => Some(vec![]),
    }
}

impl Sessions {
    /// Take the worker of `id` for as long as `ups` comes; what goes down to it.
    pub fn attend<S>(
        self: &Arc<Self>,
        id: &SessionId,
        ups: S,
    ) -> impl Stream<Item = Down> + Send + use<S>
    where
        S: Stream<Item = Result<Up, Status>> + Send + Unpin + 'static,
    {
        let (to, downs) = unbounded_channel();
        let line = self.line(id);
        let attending = Attending {
            sessions: Arc::clone(self),
            id: id.clone(),
            stream: line.comes(),
            line,
            to,
        };
        tokio::spawn(attending.attend(ups));
        stream::unfold(downs, |mut downs| async {
            Some((downs.recv().await?, downs))
        })
    }

    /// Give a child what its lead `parent` orders; what came of it, however long that takes.
    async fn leads(self: &Arc<Self>, parent: &SessionId, order: &Order) -> Result<Done, Refused> {
        let what = wired::what_of(order)?;
        let child = SessionId::from(order.session.as_str());
        let given = Given {
            id: order.id.as_str().into(),
            at: String::new(),
            what: what.clone(),
        };
        let taken = self.order_child(parent, &child, given).await;
        let since = taken.map_err(|error| Refused::Invalid(error.message))??;
        let shown = self.shown_of(&child, (&order.id, &what), since).await;
        shown.map(|shown| Done { since, shown })
    }

    /// Wait for what comes of a command that the worker of `child` has taken.
    async fn shown_of(
        self: &Arc<Self>,
        child: &SessionId,
        order: (&str, &What),
        since: u64,
    ) -> Result<Vec<Block>, Refused> {
        let line = self.line(child);
        let (mut grew, mut worker) = (line.grew.subscribe(), line.worker.subscribe());
        loop {
            grew.borrow_and_update();
            let now = *worker.borrow_and_update();
            let events = self.log_of(child).await;
            let events = events.map_err(|error| Refused::Invalid(error.to_string()))?;
            if let Some(shown) = came_of(&events, order, since) {
                return Ok(shown);
            }
            let is_over = now.is_there && !now.is_busy;
            let is_away = tokio::select! {
                _ = grew.changed(), if !is_over => false,
                _ = worker.changed(), if !is_over => false,
                () = tokio::time::sleep(BACK), if !now.is_there => true,
                else => true,
            };
            if is_away {
                let why = "what came of it is not known: the child ended before it was done";
                return Err(Refused::Invalid(why.to_owned()));
            }
        }
    }

    async fn log_of(
        self: &Arc<Self>,
        id: &SessionId,
    ) -> Result<Vec<crate::session::event::Event>, LogError> {
        let id = id.clone();
        self.beside(move |all| log::read(&all.home, &id, 0)).await
    }

    async fn starts(self: &Arc<Self>, parent: &SessionId, child: NewChild) -> Started {
        let start = unpacked(&child.brief);
        let start = start.map_err(|why| ApiError::invalid(why.to_string()));
        let opened = match start {
            Ok(start) => self.open_child(parent, start).await,
            Err(why) => Err(why),
        };
        let (said, refused) = match opened {
            Ok(said) => (said, None),
            Err(why) => (Value::Null, Some(why.message)),
        };
        Started {
            session: child.id.clone(),
            id: child.id,
            said: packed(&said),
            refused,
        }
    }

    /// The children at work of `lead`; none where that cannot be said.
    async fn look_after(self: &Arc<Self>, lead: &SessionId) -> Vec<Child> {
        let id = lead.clone();
        let alive = self.beside(move |all| all.alive(&id)).await;
        let alive = alive.inspect_err(|error| {
            tracing::warn!(session = %lead, why = error.message, "its children were not looked after");
        });
        alive.unwrap_or_default()
    }
}

#[cfg(test)]
#[path = "work_tests.rs"]
mod tests;
