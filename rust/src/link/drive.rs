//! The fleet's sign-in to the owner's Google Drive: made, and ended.

use std::sync::Arc;

use serde_json::{Value, json};
use tokio::runtime::Handle;

use super::calls::text;
use super::join::unreached;
use super::{Links, pool};
use crate::accounts::{google_drive, login_flow};
use crate::fleet::drive::{Drive, GOOGLE};
use crate::fleet::entries::Kind;
use crate::fleet::google::{Fault, SignIn};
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
    login_flow::paste(login_flow::DRIVE, text(body, "code").unwrap_or_default())
}

pub(super) fn cancel() -> Value {
    login_flow::cancel(login_flow::DRIVE)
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

impl Links {
    pub(super) fn drive_of(&self, sign_in: SignIn) -> Result<Drive, String> {
        let api = self.env.pick("CDECK_GOOGLE_API").unwrap_or(GOOGLE);
        Drive::new(sign_in, api).map_err(|fault| fault.to_string())
    }

    /// `POST fleet/drive`: `start` (with a `passphrase`, where there is none yet), `code`,
    /// `cancel`, `out`.
    pub(super) async fn about_drive(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        match text(body, "step") {
            Some("start") => self.begins_drive(router, body).await,
            Some("code") => paste(body),
            Some("cancel") => Ok(cancel()),
            Some("out") => self.ends_drive(router, body).await,
            _ => Err(no_step()),
        }
    }

    async fn begins_drive(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        let kept = self.kept_or().map_err(ApiError::conflict)?;
        let recovery = locked(body).await?;
        let is_new = recovery.is_none() && kept.held.entries.recovery().is_none();
        let choose = || {
            ApiError::invalid("Choose a passphrase with it.").with_hint(
                "It opens the fleet when no machine is left. Nobody can reset it, so keep it well.",
            )
        };
        (!is_new).then_some(()).ok_or_else(choose)?;
        // Ending the sign-in there ends every later one of the same person too, so it goes first.
        if body.get("anew") == Some(&json!(true)) {
            self.ends_drive(router, &json!({})).await?;
        }
        Ok(self.asks_google(router, recovery))
    }

    /// The sign-in, which ends with the fleet's store in the folder.
    fn asks_google(self: &Arc<Self>, router: &Arc<Router>, recovery: Option<Recovery>) -> Value {
        let (links, router, handle) = (Arc::clone(self), Arc::clone(router), Handle::current());
        let then = move |is: SignIn| {
            let email = is.email.clone();
            let mut changes = vec![(Kind::Google.alone(), Some(json!(is)))];
            changes.extend(recovery.map(|new| (Kind::Recovery.alone(), Some(json!(new)))));
            handle.block_on(links.change(&router, changes))?;
            Ok(json!({ "ok": true, "as": email }))
        };
        google_drive::start(&self.home, &self.env, then)
    }

    /// Sign out: with `erase` what the fleet has there goes first.
    async fn ends_drive(self: &Arc<Self>, router: &Arc<Router>, body: &Value) -> Reply {
        let kept = self.kept_or().map_err(ApiError::conflict)?;
        let Some(is) = kept.held.entries.get::<SignIn>(&Kind::Google.alone()) else {
            return Ok(json!({ "was": null }));
        };
        if body.get("erase") == Some(&json!(true)) {
            self.erases().await?;
        }
        let nothing = vec![(Kind::Google.alone(), None)];
        let done = self.change(router, nothing).await;
        done.map_err(ApiError::internal)?;
        let email = is.email.clone();
        let told = pool::blocking(move || google_drive::revoke(&is)).await;
        Ok(json!({ "was": email, "fault": told.err() }))
    }

    async fn erases(&self) -> Result<(), ApiError> {
        match self.offsite() {
            Some(offsite) => offsite.erase().await.map_err(|fault| away(&fault)),
            None => Ok(()),
        }
    }
}
