//! Picking a fleet up from the owner's Google Drive when none of its machines is on.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::runtime::Handle;

use super::calls::text;
use super::drive::{away, cancel, no_step, paste};
use super::gate::tell_decks;
use super::join::others;
use super::offsite::said;
use super::{Links, pool};
use crate::accounts::google_drive;
use crate::fleet::entries::Entries;
use crate::fleet::google::SignIn;
use crate::fleet::keys::Keys;
use crate::fleet::offsite::{Offsite, There, fleets};
use crate::fleet::recovery;
use crate::fleet::store::{Sealed, Store, version};
use crate::model::api::{ApiError, Reply};
use crate::router::server::Router;

/// The newest store of each fleet.
fn newest(all: &[There]) -> Vec<&There> {
    let mut newest: Vec<&There> = Vec::new();
    for there in all {
        let is = |one: &&mut &There| one.sealed.head.fleet == there.sealed.head.fleet;
        match newest.iter_mut().find(is) {
            Some(one) if version(&one.sealed.head) >= version(&there.sealed.head) => {}
            Some(one) => *one = there,
            None => newest.push(there),
        }
    }
    newest
}

fn listed(there: &There) -> Value {
    let head = &there.sealed.head;
    json!({ "id": head.fleet, "name": head.name, "version": [head.term, head.version],
        "can_be_picked": there.locked.is_some() })
}

/// The key behind the passphrase of `body`.
async fn unlocked(locked: String, body: &Value) -> Result<Keys, ApiError> {
    let words = text(body, "passphrase").unwrap_or_default().to_owned();
    let opened = pool::blocking(move || recovery::unlock(&locked, &words)).await;
    opened.map_err(|_| ApiError::invalid("That is not its passphrase."))
}

/// The newest of a fleet's stores `there`, with what its passphrase opens.
fn chosen(there: &[There]) -> Result<(Sealed, String), ApiError> {
    let newest = newest(there).pop();
    let newest = newest.ok_or_else(|| ApiError::not_found("That fleet is not there."))?;
    let locked = newest.locked.clone().ok_or_else(|| {
        ApiError::conflict("That fleet has no passphrase, so only its machines open it.")
    })?;
    Ok((newest.sealed.clone(), locked))
}

impl Links {
    /// `POST fleet/pick`: `start`, whose sign-in ends with the fleets that are there; `code`,
    /// `cancel`; `take` with a `fleet` and its `passphrase`.
    pub(super) async fn about_picking(
        self: &Arc<Self>,
        router: &Arc<Router>,
        body: &Value,
    ) -> Reply {
        let kept = self.kept_or().map_err(ApiError::conflict)?;
        if others(&kept) > 0 {
            let name = &kept.held.head.name;
            let why = format!("This machine is in the fleet {name}.");
            return Err(ApiError::conflict(why).with_hint("Leave it first: cdeck fleet leave"));
        }
        match text(body, "step") {
            Some("start") => Ok(self.begins_picking()),
            Some("code") => paste(body),
            Some("cancel") => Ok(cancel()),
            Some("take") => self.picks(router, body).await,
            _ => Err(no_step()),
        }
    }

    fn begins_picking(self: &Arc<Self>) -> Value {
        let (links, handle) = (Arc::clone(self), Handle::current());
        let then = move |is: SignIn| {
            let drive = links.drive_of(is.clone())?;
            let all = handle.block_on(fleets(&drive));
            let all = all.map_err(|fault| said(&fault))?;
            links.folder().picking = Some(is);
            let all: Vec<Value> = newest(&all).into_iter().map(listed).collect();
            Ok(json!({ "ok": true, "fleets": all }))
        };
        google_drive::start(&self.home, &self.env, then)
    }

    /// The sign-in that this was begun with, and its folder of the fleet that `body` names.
    fn picking(&self, body: &Value) -> Result<(SignIn, Offsite), ApiError> {
        let is = self.folder().picking.clone();
        let is = is.ok_or_else(|| ApiError::conflict("Sign in to Google first."))?;
        let drive = self.drive_of(is.clone()).map_err(ApiError::internal)?;
        let fleet = text(body, "fleet").unwrap_or_default().to_owned();
        Ok((is, Offsite { drive, fleet }))
    }

    async fn picks(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        let (is, offsite) = self.picking(body)?;
        let there = offsite.stores().await.map_err(|fault| away(&fault))?;
        let (newest, locked) = chosen(&there)?;
        let by = unlocked(locked.clone(), body).await?;
        let others: Vec<Sealed> = there.iter().map(|one| one.sealed.clone()).collect();
        let picked = move |store: &Store| store.picked(&newest, &others, &by, json!(is));
        let picked = self.with_store(router, picked).await;
        let picked = picked.map_err(ApiError::internal)?;
        // The old one is sealed to the old machines alone: unless this one replaces it, it can do
        // nothing there.
        let put = offsite.keep(&there, &picked, Some(&locked)).await;
        match put {
            Ok(()) => self.is_in(router, picked).await,
            Err(fault) => Err(away(&fault)),
        }
    }

    async fn is_in(self: &Arc<Self>, router: &Arc<Router>, picked: Sealed) -> Reply {
        let name = picked.head.name.clone();
        let join = move |store: &Store| {
            let me = store.keys.line.clone();
            store.join(&picked, &me, Entries::brought_to)
        };
        let joined = self.with_store(router, join).await;
        joined.map_err(ApiError::internal)?;
        self.folder().picking = None;
        tell_decks(router);
        Ok(json!({ "name": name }))
    }
}
