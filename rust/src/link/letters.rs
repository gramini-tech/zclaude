//! Words from one main agent to another, wherever that is. Each lies in a file here until the
//! session that it is for has it in its log; its id makes a second delivery harmless.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use serde_json::Value;
use tonic::{Code, Status};

use super::Links;
use super::book::Peer as Machine;
use crate::model::api::{ApiError, ErrorKind};
use crate::model::pool;
use crate::router::server::Router;
use crate::router::sessions::starter::Decision;
use crate::router::sessions::{Given, Sessions, Settled, letters};
use crate::session::block::{Block, say_all};
use crate::session::event::Author;
use crate::session::fleet::{Letter, Peer, Why, name_of};
use crate::session::ids::{OrderId, SessionId};
use crate::session::order::What;
use crate::session::wired::{asked, packed, unpacked, what_of};
use crate::wire::made::fleet_client::FleetClient;
use crate::wire::made::{Author as Sender, Order, Outcome};

/// What nobody has yet is tried again this often, beside whenever a machine comes back.
const AGAIN: Duration = Duration::from_secs(30);

/// What became of a letter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Carried {
    There,
    /// It never will be there, and why.
    Refused(String),
    /// Not yet, and why.
    Waits(String),
}

impl Carried {
    fn of(error: ApiError) -> Self {
        match error.kind {
            ErrorKind::NotFound | ErrorKind::Invalid | ErrorKind::Conflict => {
                Self::Refused(error.message)
            }
            ErrorKind::Upstream | ErrorKind::Internal => Self::Waits(error.message),
        }
    }
}

fn order_of(letter: &Letter) -> Order {
    let what = What::Say {
        content: letter.content.clone(),
    };
    Order {
        by: Some(Sender {
            session: letter.from.0.clone(),
            said: packed(&letter.why),
            ..Sender::default()
        }),
        ..asked(&letter.to.session, &letter.id, &what)
    }
}

/// The sessions of this machine.
pub(super) fn sessions_of(router: &Router) -> Result<&Arc<Sessions>, ApiError> {
    let sessions = router.sessions.as_ref();
    sessions.ok_or_else(|| ApiError::not_found("this daemon keeps no sessions"))
}

pub(super) fn bad(why: impl std::fmt::Display) -> Status {
    Status::invalid_argument(why.to_string())
}

/// Who wrote, and why.
fn writer(order: &Order) -> Result<(SessionId, Why), Status> {
    let by = order.by.as_ref().ok_or_else(|| bad("nobody sent it"))?;
    let from = Some(SessionId::from(by.session.as_str())).filter(SessionId::is_safe);
    let from = from.ok_or_else(|| bad("that is no session"))?;
    Ok((from, unpacked(&by.said).map_err(bad)?))
}

/// The words of an order that another machine sent.
fn words_of(what: What) -> Result<Vec<Block>, Status> {
    match what {
        What::Say { content } => Ok(content),
        _ => Err(bad("a main agent is written to, and takes no orders")),
    }
}

/// How the one that wrote on `machine` is known here.
pub(super) fn peer_of(machine: &Machine, session: &SessionId, why: &Why) -> Peer {
    Peer {
        machine: machine.machine.clone(),
        session: session.clone(),
        name: name_of(&machine.is.label, session.as_str()),
        reply: why.wants_an_answer(),
    }
}

/// What the letter holds as it is said in the session that it is for.
fn heard(by: &Peer, why: &Why, content: Vec<Block>) -> What {
    let mut heard = vec![Block::text(why.told(&by.name))];
    heard.extend(content);
    What::Say { content: heard }
}

/// Give the letter to the session `to`.
async fn hands_over(
    sessions: &Arc<Sessions>,
    to: &SessionId,
    (by, why): (Peer, Why),
    (id, content): (OrderId, Vec<Block>),
) -> Result<Option<Settled>, ApiError> {
    if let Why::Settles { ask, allow } = why {
        let words = say_all(&content);
        let decision = Decision { ask, allow, words };
        return sessions.settles(to, by, (id, decision)).await;
    }
    let what = heard(&by, &why, content);
    let at = String::new();
    sessions.hears(to, by, Given { id, at, what }).await
}

impl Links {
    /// Give a session here what a main agent on `machine` wrote.
    pub(super) async fn hear(
        &self,
        sessions: &Arc<Sessions>,
        machine: &Machine,
        order: &Order,
    ) -> Result<Carried, Status> {
        let (from, why) = writer(order)?;
        let content = words_of(what_of(order).map_err(bad)?)?;
        let by = peer_of(machine, &from, &why);
        let to = SessionId::from(order.session.as_str());
        let id = OrderId(order.id.clone());
        let files = self.takes_files(&machine.machine, (&to, &id), content);
        let content = match files.await {
            Ok(content) => content,
            Err(why) => return Ok(Carried::Waits(why)),
        };
        let taken = hands_over(sessions, &to, (by, why), (id, content)).await;
        Ok(match taken {
            Ok(Some(Ok(_))) => Carried::There,
            Ok(Some(Err(refused))) => Carried::Refused(refused.to_string()),
            Ok(None) => Carried::Waits("its machine has no place for it yet".to_owned()),
            Err(error) => Carried::of(error),
        })
    }

    /// `Fleet.Send`, on the line of `machine`.
    pub(super) async fn takes_letter(
        &self,
        router: &Arc<Router>,
        machine: &Machine,
        order: Order,
    ) -> Result<Outcome, Status> {
        let sessions = sessions_of(router).map_err(|error| Status::not_found(error.message))?;
        match self.hear(sessions, machine, &order).await? {
            Carried::There => Ok(Outcome {
                id: order.id,
                ..Outcome::default()
            }),
            Carried::Refused(why) => Err(Status::failed_precondition(why)),
            Carried::Waits(why) => Err(Status::unavailable(why)),
        }
    }

    /// Take a letter where it goes.
    pub(super) async fn carry(&self, router: &Router, letter: &Letter) -> Carried {
        if !self.has_all(letter).await {
            return Carried::Refused("a file that goes along is gone".to_owned());
        }
        let order = order_of(letter);
        let Some((machine, line)) = self.find(&letter.to.machine) else {
            return Carried::Refused("its machine is not in the fleet any more".to_owned());
        };
        let Some(line) = line else {
            let Some(sessions) = &router.sessions else {
                return Carried::Refused("no session is here".to_owned());
            };
            let heard = self.hear(sessions, &machine, &order).await;
            return heard.unwrap_or_else(|why| Carried::Refused(why.message().to_owned()));
        };
        let Some(over) = line.over() else {
            return Carried::Waits(format!("{} is asleep or off", machine.is.label));
        };
        match FleetClient::new(over).send(order).await {
            Ok(_) => Carried::There,
            Err(why) => match why.code() {
                Code::FailedPrecondition | Code::InvalidArgument | Code::NotFound => {
                    Carried::Refused(why.message().to_owned())
                }
                Code::Unimplemented => {
                    Carried::Waits(format!("{} needs an update of cdeck", machine.is.label))
                }
                _ => Carried::Waits(why.message().to_owned()),
            },
        }
    }

    /// Take along what lies here, whenever there is something new or a machine came back.
    pub(super) async fn carry_letters(self: Arc<Self>, router: Arc<Router>) {
        let Some(sessions) = router.sessions.clone() else {
            return;
        };
        let mut moved = self.moved.subscribe();
        loop {
            moved.mark_unchanged();
            let home = self.home.clone();
            let mut by_reader: BTreeMap<SessionId, Vec<Letter>> = BTreeMap::new();
            for letter in pool::blocking(move || letters::all(&home)).await {
                let to = letter.to.session.clone();
                by_reader.entry(to).or_default().push(letter);
            }
            let all = by_reader.into_values();
            join_all(all.map(|letters| self.carry_in_turn(&router, letters))).await;
            tokio::select! {
                () = sessions.letters.notified() => {}
                _ = moved.changed() => {}
                () = tokio::time::sleep(AGAIN) => {}
            }
        }
    }

    /// One after the other, so that they are read as they were written.
    async fn carry_in_turn(&self, router: &Arc<Router>, letters: Vec<Letter>) {
        for letter in letters {
            match self.carry(router, &letter).await {
                Carried::There => self.is_there(letter).await,
                Carried::Refused(why) => {
                    say_refused(router, &letter, &why).await;
                    self.is_there(letter).await;
                }
                Carried::Waits(why) => {
                    tracing::debug!(to = %letter.to.name, why, "a letter waits");
                    return;
                }
            }
        }
    }

    /// Nothing is left to do for it.
    pub(super) async fn is_there(&self, letter: Letter) {
        let home = self.home.clone();
        let removed = pool::blocking(move || letters::remove(&home, &letter)).await;
        if let Err(error) = removed {
            tracing::warn!(%error, "a letter that has arrived is still here, and goes once more");
        }
    }

    pub(super) async fn keep_letter(&self, letter: &Letter) -> Result<(), ApiError> {
        let (home, kept) = (self.home.clone(), letter.clone());
        let kept = pool::blocking(move || letters::keep(&home, &kept)).await;
        kept.map_err(|error| ApiError::internal(format!("It could not be written down: {error}")))
    }
}

/// Tell the one that wrote. An answer that nobody takes is no news to who gave it, and what it
/// asked waits for the user as before.
async fn say_refused(router: &Router, letter: &Letter, why: &str) {
    tracing::info!(to = %letter.to.name, why, "a letter is refused");
    let Some(sessions) = &router.sessions else {
        return;
    };
    if matches!(letter.why, Why::Answer { .. } | Why::Asks { .. }) {
        return;
    }
    let told = format!(
        "What you wrote to {} did not arrive: {why}.",
        letter.to.name
    );
    let given = Given {
        id: OrderId(format!("{}-refused", letter.id)),
        at: String::new(),
        what: What::Say {
            content: vec![Block::text(told)],
        },
    };
    let said = sessions.order(&letter.from, Author::Harness, given).await;
    if let Err(error) = said {
        tracing::warn!(error = %error.message, "nobody could be told of it");
    }
}

/// The letter that `Value` of a tool call asks for would go to each of these.
pub(super) fn names_in(to: &Value) -> Vec<String> {
    match to {
        Value::String(one) => vec![one.clone()],
        Value::Array(all) => all
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}
