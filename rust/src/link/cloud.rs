//! The fleet's sign-in to its store in Firestore: made, and ended.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::runtime::Handle;

use super::calls::text;
use super::join::unreached;
use super::{Links, pool};
use crate::accounts::{google_sign_in, login_flow};
use crate::fleet::cloud::Cloud;
use crate::fleet::cloud::account::{Fault, Place, SignIn, sign_in};
use crate::fleet::entries::Kind;
use crate::fleet::recovery::{Recovery, SHORTEST};
use crate::model::api::{ApiError, Reply};
use crate::router::server::Router;

pub(super) fn away(fault: &Fault) -> ApiError {
    unreached(fault.to_string())
}

pub(super) fn no_step() -> ApiError {
    ApiError::not_found("no such step")
}

pub(super) fn paste(body: &Value) -> Reply {
    login_flow::paste(login_flow::GOOGLE, text(body, "code").unwrap_or_default())
}

pub(super) fn cancel() -> Value {
    login_flow::cancel(login_flow::GOOGLE)
}

/// The store that `proof` of the person opens at `place`, as no fleet in particular.
pub(super) async fn opened(place: Place, proof: &str) -> Result<Cloud, Fault> {
    let cloud = Cloud::new(sign_in(place, proof).await?, String::new())?;
    cloud.begins().await?;
    Ok(cloud)
}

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
    address: String,
    recovery: Option<Recovery>,
    /// Every sign-in before it ends.
    is_anew: bool,
}

impl Links {
    /// `POST fleet/cloud`: `start` (with the `address` of the browser deck, and a `passphrase`, where
    /// there is none yet; `anew` ends every sign-in before it), `code`, `cancel`, `out`.
    pub(super) async fn about_cloud(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        match text(body, "step") {
            Some("start") => self.begins_cloud(router, body).await,
            Some("code") => paste(body),
            Some("cancel") => Ok(cancel()),
            Some("out") => self.ends_cloud(router, body).await,
            _ => Err(no_step()),
        }
    }

    async fn begins_cloud(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        let kept = self.kept_or().map_err(ApiError::conflict)?;
        let before: Option<SignIn> = kept.held.entries.get(&Kind::Cloud.alone());
        let address = text(body, "address").map(ToOwned::to_owned);
        let address = address.or_else(|| before.map(|is| is.place.address));
        let address = address.ok_or_else(|| {
            ApiError::invalid("Name the address of your browser deck with it.")
                .with_hint("docs/hosting.md says how to set one up.")
        })?;
        let recovery = locked(body).await?;
        let has_no_words = recovery.is_none() && kept.held.entries.recovery().is_none();
        let choose = || {
            ApiError::invalid("Choose a passphrase with it.").with_hint(
                "It opens the fleet when no machine is left. Nobody can reset it, so keep it well.",
            )
        };
        (!has_no_words).then_some(()).ok_or_else(choose)?;
        let is_anew = body.get("anew") == Some(&json!(true));
        let wish = Wanted {
            address,
            recovery,
            is_anew,
        };
        Ok(self.asks_google(router, wish))
    }

    /// The sign-in, which ends with the fleet's store in the cloud.
    fn asks_google(self: &Arc<Self>, router: &Arc<Router>, wish: Wanted) -> Value {
        let (links, router, handle) = (Arc::clone(self), Arc::clone(router), Handle::current());
        let Wanted {
            address,
            recovery,
            is_anew,
        } = wish;
        let then = move |place: Place, proof: &str| {
            handle.block_on(async {
                let cloud = opened(place, proof).await.map_err(|why| why.to_string())?;
                let is = cloud.account.sign_in().clone();
                let email = is.email.clone();
                let mut changes = vec![(Kind::Cloud.alone(), Some(json!(is)))];
                changes.extend(recovery.map(|new| (Kind::Recovery.alone(), Some(json!(new)))));
                links.change(&router, changes).await?;
                if is_anew {
                    let shut = cloud.shuts_out_the_older(is.at).await;
                    shut.map_err(|why| {
                        format!("The sign-ins before this one may still count: {why}")
                    })?;
                }
                Ok(json!({ "ok": true, "as": email }))
            })
        };
        google_sign_in::start(address, then)
    }

    /// Sign out: with `erase` what the fleet has there goes first.
    async fn ends_cloud(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        let kept = self.kept_or().map_err(ApiError::conflict)?;
        let Some(is) = kept.held.entries.get::<SignIn>(&Kind::Cloud.alone()) else {
            return Ok(json!({ "was": null }));
        };
        if body.get("erase") == Some(&json!(true)) {
            self.erases().await?;
        }
        let nothing = vec![(Kind::Cloud.alone(), None)];
        let done = self.change(router, nothing).await;
        done.map_err(ApiError::internal)?;
        Ok(json!({ "was": is.email }))
    }

    async fn erases(&self) -> Result<(), ApiError> {
        match self.offsite() {
            Some(offsite) => offsite.erase().await.map_err(|fault| away(&fault)),
            None => Ok(()),
        }
    }
}
