//! A sign-in to Google that is made for the fleet, at either place: to keep the fleet there, or to pick one up.

use serde_json::Value;
use tokio::runtime::Handle;

use super::Links;
use super::calls::text;
use super::join::unreached;
use crate::accounts::{google_drive, google_sign_in, login_flow};
use crate::fleet::cloud::Cloud;
use crate::fleet::cloud::account::{Place, sign_in};
use crate::fleet::depot::SignIn;
use crate::fleet::google::Fault;
use crate::model::api::{ApiError, Reply};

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
async fn opened(place: Place, proof: &str) -> Result<Cloud, Fault> {
    let cloud = Cloud::new(sign_in(place, proof).await?, String::new())?;
    cloud.begins().await?;
    Ok(cloud)
}

/// Where a sign-in is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Where {
    Drive,
    /// At the browser deck of this address.
    Deck(String),
}

/// What a sign-in of the fleet does once it is made, and what is told of it.
pub(super) type Then = Box<dyn FnOnce(SignIn, Option<Cloud>) -> Result<Value, String> + Send>;

impl Links {
    /// A sign-in at `place`, with which `then` goes on. The store of a browser deck is open by then.
    pub(super) fn signs_in(&self, place: Where, then: Then) -> Value {
        let address = match place {
            Where::Deck(address) => address,
            Where::Drive => {
                let then = move |is| then(SignIn::Drive(is), None);
                return google_drive::start(&self.home, &self.env, then);
            }
        };
        let handle = Handle::current();
        google_sign_in::at_a_deck(address, move |place, proof| {
            let cloud = handle.block_on(opened(place, proof));
            let cloud = cloud.map_err(|why| why.to_string())?;
            let is = SignIn::Cloud(cloud.account.sign_in().clone());
            then(is, Some(cloud))
        })
    }

    /// The fleet's sign-in to where it is kept.
    pub(super) fn signed_in(&self) -> Option<SignIn> {
        SignIn::of(&self.kept()?.held.entries)
    }
}
