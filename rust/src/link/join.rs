//! This machine comes into a fleet.

use std::sync::Arc;

use futures_util::StreamExt as _;
use futures_util::stream;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tonic::Status;

use super::find::Place;
use super::gate::tell_decks;
use super::keeper::Task;
use super::key::Public;
use super::share;
use super::{Kept, Links};
use crate::fleet::entries::{Entries, Kind};
use crate::fleet::knock::{Side, digits, fixed};
use crate::fleet::store::Sealed;
use crate::model::api::{ApiError, ErrorKind, Reply};
use crate::model::cipher;
use crate::router::server::Router;
use crate::wire::made::{Heard, Host, Knocking, Newcomer, heard, knocking};

/// This machine asks to be let into a fleet.
#[derive(Default)]
pub(super) struct Joining {
    fleet: String,
    host: String,
    digits: Option<String>,
    /// Waits until somebody here says that the digits are the same there.
    confirm: Option<oneshot::Sender<bool>>,
    /// How it ended.
    ended: Option<Result<(), String>>,
    task: Option<Task>,
}

impl Joining {
    pub(super) fn said(&self) -> Value {
        let stage = match &self.ended {
            None => "asks",
            Some(Ok(())) => "in",
            Some(Err(_)) => "failed",
        };
        let why = self.ended.as_ref().and_then(|ended| ended.as_ref().err());
        json!({
            "fleet": self.fleet, "host": self.host, "digits": self.digits, "stage": stage,
            "why": why, "confirm": self.confirm.is_some(),
        })
    }
}

pub(super) fn unreached(why: String) -> ApiError {
    ApiError::new(ErrorKind::Upstream, why)
}

pub(super) fn others(kept: &Kept) -> usize {
    kept.book.peers.len()
}

/// The first message, which says what the fleet is.
async fn hosted(heard: &mut tonic::Streaming<Heard>) -> Result<Host, String> {
    let first = heard.message().await;
    match first.map_err(|why| why.message().to_owned())? {
        Some(Heard {
            is: Some(heard::Is::Host(host)),
        }) => Ok(host),
        Some(Heard {
            is: Some(heard::Is::Refused(why)),
        }) => Err(why),
        _ => Err("it hung up".to_owned()),
    }
}

/// The store, once this machine is let in.
async fn let_in(heard: tonic::Streaming<Heard>) -> Result<Sealed, String> {
    let pieces = heard.map(|heard| match heard?.is {
        Some(heard::Is::Store(piece)) => Ok(piece),
        Some(heard::Is::Refused(why)) => Err(Status::permission_denied(why)),
        _ => Err(Status::internal("it said something else")),
    });
    let sealed = share::joined(pieces).await?;
    sealed.ok_or_else(|| "it hung up".to_owned())
}

async fn confirmed(confirm: Option<oneshot::Receiver<bool>>) -> Result<(), String> {
    let Some(confirm) = confirm else {
        return Ok(());
    };
    let is_same = confirm.await.unwrap_or(false);
    let why = "the digits were not confirmed here, so nothing was taken";
    is_same.then_some(()).ok_or_else(|| why.to_owned())
}

impl Links {
    /// Look for the fleet `name` and ask to be let in; where there is none, this machine's own
    /// takes the name.
    pub(super) async fn join(
        self: &Arc<Self>,
        router: &Arc<Router>,
        name: &str,
        at: Option<&str>,
    ) -> Reply {
        let kept = self.kept_or().map_err(ApiError::conflict)?;
        if others(&kept) > 0 {
            return already_in(&kept, name);
        }
        let found = self.seek(name, at).await.map_err(unreached)?;
        match <[Place; 1]>::try_from(found) {
            Ok([place]) => {
                let host = place.host.label.clone();
                self.begins_to_join(router, place);
                Ok(json!({ "name": name, "host": host }))
            }
            Err(none) if none.is_empty() => {
                let named = vec![(Kind::Name.alone(), Some(json!(name)))];
                let done = self.change(router, named).await;
                done.map(|_| json!({ "name": name, "new": true }))
                    .map_err(ApiError::internal)
            }
            Err(several) => Err(which_of(name, &several)),
        }
    }

    /// The daemon was started for the fleet `name`: join it, unless this machine is in one already.
    pub async fn is_started_for(self: Arc<Self>, router: Arc<Router>, name: String) {
        let mut renewed = self.renewed.subscribe();
        let kept = loop {
            renewed.mark_unchanged();
            match self.kept() {
                Some(kept) => break kept,
                // Its other end is held by these links.
                None => drop(renewed.changed().await),
            }
        };
        if kept.held.head.name.eq_ignore_ascii_case(&name) {
            return;
        }
        match self.join(&router, &name, None).await {
            Ok(done) => tracing::info!(%name, %done, "started for a fleet"),
            Err(why) => tracing::warn!(%name, %why, "this machine does not join the fleet"),
        }
    }

    fn begins_to_join(self: &Arc<Self>, router: &Arc<Router>, place: Place) {
        let joining = Joining {
            fleet: place.host.name.clone(),
            host: place.host.label.clone(),
            ..Joining::default()
        };
        // Whatever was asked before ends here.
        self.state().joining = Some(joining);
        let (links, of) = (Arc::clone(self), Arc::clone(router));
        let task = tokio::spawn(async move {
            let ended = links.enter(&of, &place).await;
            links.joining(&of, |joining| {
                joining.confirm = None;
                joining.ended = Some(ended);
            });
        });
        self.joining(router, |joining| joining.task = Some(Task(task)));
    }

    fn joining(&self, router: &Router, change: impl FnOnce(&mut Joining)) {
        if let Some(joining) = &mut self.state().joining {
            change(joining);
        }
        tell_decks(router);
    }

    async fn enter(self: &Arc<Self>, router: &Arc<Router>, place: &Place) -> Result<(), String> {
        let kept = self.kept_or()?;
        let random = cipher::random::<16>().map_err(|error| error.to_string())?;
        let (heard, key, host) = self.introduced(&kept, place, &random).await?;
        let asks = Side {
            key: &kept.store.keys.line,
            random: &random,
        };
        let asked = Side {
            key: &key,
            random: &host.random,
        };
        let confirm = self.shows(router, digits(&host.fleet, asks, asked), place.is_known);
        let (sealed, ()) = tokio::try_join!(let_in(heard), confirmed(confirm))?;
        let joined = self.with_store(router, move |store| {
            store.join(&sealed, &key, Entries::brought_to)
        });
        joined.await
    }

    /// Say who this machine is, hear who the other one is, and only then name the number that was
    /// fixed. What the other one says from here on, its key and who it is.
    async fn introduced(
        &self,
        kept: &Kept,
        place: &Place,
        random: &[u8],
    ) -> Result<(tonic::Streaming<Heard>, Public, Host), String> {
        let member = serde_json::to_vec(&kept.book.me.is).map_err(|error| error.to_string())?;
        let who = Newcomer {
            member: member.into(),
            fixed: fixed(random).to_vec().into(),
        };
        let at = [place.address.clone()];
        let (mut gate, key) = self.knock_at(&at, place.port, None).await?;
        let (ask, asks) = mpsc::channel(2);
        let says = |is| Knocking { is: Some(is) };
        // There is room for both messages.
        let _ = ask.try_send(says(knocking::Is::Who(who)));
        let asks = stream::unfold(asks, |mut asks| async { Some((asks.recv().await?, asks)) });
        let heard = gate.knock(asks).await;
        let mut heard = heard.map_err(|why| why.message().to_owned())?.into_inner();
        let host = hosted(&mut heard).await?;
        let _ = ask.try_send(says(knocking::Is::Random(random.to_vec().into())));
        Ok((heard, key, host))
    }

    /// Show the digits here; whoever compares them says so, unless the other machine is known.
    fn shows(
        &self,
        router: &Router,
        digits: String,
        is_known: bool,
    ) -> Option<oneshot::Receiver<bool>> {
        let (confirm, confirmed) = oneshot::channel();
        self.joining(router, |joining| {
            joining.digits = Some(digits);
            joining.confirm = (!is_known).then_some(confirm);
        });
        (!is_known).then_some(confirmed)
    }

    /// Somebody here compared the digits. `false`: nothing waits for that.
    pub(super) fn confirm(&self, router: &Router, is_same: bool) -> bool {
        let mut confirm = None;
        self.joining(router, |joining| confirm = joining.confirm.take());
        confirm.is_some_and(|confirm| confirm.send(is_same).is_ok())
    }
}

fn which_of(name: &str, places: &[Place]) -> ApiError {
    let all: Vec<&str> = places.iter().map(|place| &*place.host.label).collect();
    ApiError::conflict(format!(
        "There are {} fleets called {name}: one with {}.",
        all.len(),
        all.join(", one with ")
    ))
    .with_hint("Name a machine of the one you mean: cdeck fleet <name> --at <machine>")
}

fn already_in(kept: &Kept, name: &str) -> Reply {
    let is = &kept.held.head.name;
    if is.eq_ignore_ascii_case(name) {
        return Ok(json!({ "name": is, "in": true }));
    }
    Err(ApiError::conflict(format!(
        "This machine is in the fleet {is} with {} more.",
        others(kept)
    ))
    .with_hint("Leave it first: cdeck fleet leave"))
}
