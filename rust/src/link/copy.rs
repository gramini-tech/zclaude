//! How the copy in Firestore stands. Only the machine that leads writes there, so it alone knows,
//! and the others show what it says.

use serde_json::{Value, json};

use super::Links;
use super::offsite::Folder;
use crate::fleet::cloud::account::{Account, SignIn};
use crate::fleet::entries::Kind;

/// The name of the row.
const COPY: &str = "copy";

impl Folder {
    fn stands(&self) -> Value {
        let account = self.is.as_ref().map(|is| &is.cloud.account);
        json!({
            "kept_ms": self.kept.map(|(_, at)| at),
            "fault": self.fault,
            "has_ended": account.is_some_and(Account::has_ended),
        })
    }
}

impl Links {
    /// Say it, as the machine that leads.
    pub(super) fn tells_of_the_copy(&self) {
        let is_mine = self.leads() && self.offsite().is_some();
        let stands = is_mine.then(|| self.folder().stands());
        self.news.say(COPY, stands.as_ref());
    }

    /// For the people at a deck: whose Firestore it is, and how it stands there, once that was said.
    pub(super) fn copy(&self) -> Option<Value> {
        let sign_in: SignIn = self.kept()?.held.entries.get(&Kind::Cloud.alone())?;
        let said = self.leader().and_then(|one| self.news.one(&one, COPY));
        let said = said.unwrap_or_default();
        Some(json!({
            "email": sign_in.email,
            "address": sign_in.place.address,
            "kept_ms": said.get("kept_ms"),
            "fault": said.get("fault"),
            "has_ended": said.get("has_ended"),
        }))
    }
}
