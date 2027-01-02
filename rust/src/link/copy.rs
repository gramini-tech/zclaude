//! How the copy at Google stands. Only the machine that leads writes there, so it alone knows,
//! and the others show what it says.

use serde_json::{Value, json};

use super::Links;
use super::offsite::Folder;
use crate::fleet::depot::SignIn;

/// The name of the row.
const COPY: &str = "copy";

impl Folder {
    fn stands(&self) -> Value {
        json!({
            "kept_ms": self.kept.map(|(_, at)| at),
            "fault": self.fault,
            "has_ended": self.is.as_ref().is_some_and(|is| is.depot.signed().has_ended()),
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

    /// For the people at a deck: where it lies and for whom, and how it stands there, once that was said.
    /// `at` is the word for the place in commands and calls.
    pub(super) fn copy(&self) -> Option<Value> {
        let is = self.signed_in()?;
        let [at, called] = is.words();
        let address = match &is {
            SignIn::Cloud(is) => Some(&is.place.address),
            SignIn::Drive(_) => None,
        };
        let said = self.leader().and_then(|one| self.news.one(&one, COPY));
        let said = said.unwrap_or_default();
        Some(json!({
            "at": at,
            "called": called,
            "email": is.email(),
            "address": address,
            "kept_ms": said.get("kept_ms"),
            "fault": said.get("fault"),
            "has_ended": said.get("has_ended"),
        }))
    }
}
