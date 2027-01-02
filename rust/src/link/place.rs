//! The fleet's sign-in to the place at Google where it is kept: made, and ended.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::runtime::Handle;

use super::calls::text;
use super::signing::{Where, away, cancel, no_step, paste};
use super::{Links, pool};
use crate::fleet::cloud::Cloud;
use crate::fleet::depot::{Depot, SignIn};
use crate::fleet::entries::Kind;
use crate::fleet::offsite::Offsite;
use crate::fleet::recovery::{Recovery, SHORTEST};
use crate::model::api::{ApiError, Reply};
use crate::router::server::Router;

/// A new key behind the words of `body`, where it has any.
async fn locked(body: &Value) -> Result<Option<Recovery>, ApiError> {
    let Some(words) = text(body, "passphrase").map(ToOwned::to_owned) else {
        return Ok(None);
    };
    let made = pool::blocking(move || Recovery::new(&words)).await;
    let short = || {
        ApiError::invalid(format!(
            "The passphrase needs at least {SHORTEST} characters."
        ))
    };
    made.ok_or_else(short).map(Some)
}

/// What a sign-in of the fleet is to bring with it.
struct Wanted {
    recovery: Option<Recovery>,
    /// Every sign-in before it ends.
    is_anew: bool,
}

/// End the sign-in where it was made, and erase what is there once more with `erases`. What went wrong.
async fn is_left(offsite: &Offsite, erases: bool) -> Option<String> {
    let gone = if erases {
        offsite.erase().await
    } else {
        Ok(())
    };
    let told = match &offsite.depot {
        Depot::Drive(drive) => drive.ends().await,
        Depot::Cloud(_) => Ok(()),
    };
    gone.and(told).err().map(|why| why.to_string())
}

impl Links {
    /// `POST fleet/drive` and `POST fleet/cloud`, which is `is_deck`: `start` (a `passphrase`, where there is
    /// none yet; for a deck its `address`; `anew` ends every sign-in before it), `code`, `cancel`, `out`.
    pub(super) async fn about_place(
        self: &Arc<Self>,
        router: &Arc<Router>,
        is_deck: bool,
        body: &Value,
    ) -> Reply {
        match text(body, "step") {
            Some("start") if is_deck => self.begins_at(router, self.deck_of(body)?, body).await,
            Some("start") => self.begins_at(router, Where::Drive, body).await,
            Some("code") => paste(body),
            Some("cancel") => Ok(cancel()),
            Some("out") => self.ends_at(router, is_deck, body).await,
            _ => Err(no_step()),
        }
    }

    /// The browser deck that `body` names, or the one that the fleet is signed in at.
    fn deck_of(&self, body: &Value) -> Result<Where, ApiError> {
        let known = || match self.signed_in()? {
            SignIn::Cloud(is) => Some(is.place.address),
            SignIn::Drive(_) => None,
        };
        let address = text(body, "address").map(ToOwned::to_owned);
        let address = address.or_else(known);
        let none = || ApiError::invalid("Name the address of your browser deck with it.");
        address.map(Where::Deck).ok_or_else(none)
    }

    async fn begins_at(
        self: &Arc<Self>,
        router: &Arc<Router>,
        place: Where,
        body: &Value,
    ) -> Reply {
        let kept = self.kept_or().map_err(ApiError::conflict)?;
        if place == Where::Drive && matches!(self.signed_in(), Some(SignIn::Cloud(_))) {
            let why = "Your browser deck keeps the fleet, and a fleet is kept in one place.";
            return Err(ApiError::conflict(why).with_hint("First: cdeck fleet cloud off"));
        }
        let recovery = locked(body).await?;
        let has_no_words = recovery.is_none() && kept.held.entries.recovery().is_none();
        let choose = || {
            ApiError::invalid("Choose a passphrase with it.").with_hint(
                "It opens the fleet when no machine is left. Nobody can reset it, so keep it well.",
            )
        };
        (!has_no_words).then_some(()).ok_or_else(choose)?;
        let is_anew = body.get("anew") == Some(&json!(true));
        // Drive ends all sign-ins of a person at once, later ones too, so that goes first.
        if is_anew && place == Where::Drive {
            self.ends_at(router, false, &json!({})).await?;
        }
        Ok(self.signs_the_fleet_in(router, place, Wanted { recovery, is_anew }))
    }

    /// The sign-in, which ends with the fleet's store in its place.
    fn signs_the_fleet_in(
        self: &Arc<Self>,
        router: &Arc<Router>,
        place: Where,
        wish: Wanted,
    ) -> Value {
        let (links, router, handle) = (Arc::clone(self), Arc::clone(router), Handle::current());
        let then = move |is: SignIn, cloud: Option<Cloud>| {
            let before = links.signed_in();
            let left = before.filter(|before| before.words() != is.words());
            let mut changes = is.alone().to_vec();
            let recovery = wish.recovery.map(|new| json!(new));
            changes.extend(recovery.map(|new| (Kind::Recovery.alone(), Some(new))));
            handle.block_on(async {
                links.change(&router, changes).await?;
                if let Some(cloud) = cloud.filter(|_| wish.is_anew) {
                    let shut = cloud.shuts_out_the_older(cloud.account.sign_in().at).await;
                    shut.map_err(|why| {
                        format!("The sign-ins before this one may still count: {why}")
                    })?;
                }
                let left = left.map(|left| left.words()[1]);
                Ok(json!({ "ok": true, "as": is.email(), "left": left }))
            })
        };
        self.signs_in(place, Box::new(then))
    }

    /// Sign out: with `erase` what the fleet has there goes first, and nothing new comes there meanwhile.
    async fn ends_at(self: &Arc<Self>, router: &Arc<Router>, is_deck: bool, body: &Value) -> Reply {
        let _alone = self.writes_offsite.lock().await;
        let offsite = self.offsite();
        let is_it = |is: &SignIn| matches!(is, SignIn::Cloud(_)) == is_deck;
        let Some(offsite) = offsite.filter(|offsite| is_it(&offsite.is)) else {
            return Ok(json!({ "was": null }));
        };
        let erases = body.get("erase") == Some(&json!(true));
        if erases {
            offsite.erase().await.map_err(|fault| away(&fault))?;
        }
        let nothing = offsite.is.alone().map(|(key, _)| (key, None)).to_vec();
        let done = self.change(router, nothing).await;
        done.map_err(ApiError::internal)?;
        // A machine that leads may have brought something there before it heard of it.
        let fault = is_left(&offsite, erases && !self.leads()).await;
        Ok(json!({ "was": offsite.is.email(), "fault": fault }))
    }
}
