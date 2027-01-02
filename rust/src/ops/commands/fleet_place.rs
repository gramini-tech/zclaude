//! `cdeck fleet drive` and `cdeck fleet cloud`: the fleet signs in to Google, and its leader keeps it in the
//! owner's Drive, or in the Firestore of their browser deck. `cdeck fleet pick`: a machine takes a fleet up
//! from there when none of the others is on.

use serde_json::{Value, json};

use super::fleet::rows;
use super::{connect, is_wanted, text};
use crate::accounts::cmd_follow::follow;
use crate::fleet::recovery::SHORTEST;
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::ui::input::Password;
use crate::ui::wizard;

const GOOGLE: &str = "Google";

/// One of the two places where a fleet can be kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place<'a> {
    Drive,
    /// At the browser deck of this address, or of the one where the fleet is signed in.
    Deck(Option<&'a str>),
}

impl Place<'_> {
    /// Where `fleet` is kept now.
    pub(super) fn of(fleet: &Value) -> Option<Self> {
        match fleet.pointer("/copy/at")?.as_str()? {
            "drive" => Some(Self::Drive),
            _ => Some(Self::Deck(None)),
        }
    }

    /// The word for it in commands and calls.
    pub(super) const fn word(self) -> &'static str {
        match self {
            Self::Drive => "drive",
            Self::Deck(_) => "cloud",
        }
    }

    const fn called(self) -> &'static str {
        match self {
            Self::Drive => "Google Drive",
            Self::Deck(_) => "the Firestore of your browser deck",
        }
    }

    fn call(self) -> String {
        format!("fleet/{}", self.word())
    }
}

/// `cdeck fleet drive [anew | off]`.
pub fn drive(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    match parsed.arg(1) {
        None => keep(parsed, &client, Wanted::Any, Place::Drive),
        Some("anew") => keep(parsed, &client, Wanted::TheOnly, Place::Drive),
        Some("off") => off(parsed, &client, Place::Drive),
        Some(_) => Err(CliError::usage("That is not a way to use it.")
            .with_hint("cdeck fleet drive [anew | off [--erase]]")),
    }
}

/// `cdeck fleet cloud [<address> | anew | off]`.
pub fn cloud(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    match parsed.arg(1) {
        Some("anew") => keep(parsed, &client, Wanted::TheOnly, Place::Deck(None)),
        Some("off") => off(parsed, &client, Place::Deck(None)),
        address => keep(parsed, &client, Wanted::Any, Place::Deck(address)),
    }
}

/// Which sign-in of the fleet is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Wanted {
    /// One beside those that there are.
    Any,
    /// One that ends all before it, with another passphrase.
    TheOnly,
}

/// Follow the sign-in that `path` began until it ends well.
fn signed_in(parsed: &Parsed, client: &Client, path: &str) -> Result<Value, CliError> {
    let look = || {
        let fleet = client.get("fleet")?;
        Ok(fleet.get("signing").cloned().unwrap_or_default())
    };
    let paste = |typed: &str| {
        let body = json!({ "step": "code", "code": typed });
        client.post(path, &body)?;
        Ok(())
    };
    let done = follow(GOOGLE, parsed, &look, &paste)?;
    if done.get("ok") == Some(&json!(true)) {
        return Ok(done);
    }
    Err(CliError::new(exit::AUTH, text(&done, "why").to_owned()))
}

fn typed(question: &str) -> Result<String, CliError> {
    let long = |typed: &str| {
        let is_long = typed.trim().chars().count() >= SHORTEST;
        let short = || format!("It needs at least {SHORTEST} characters.");
        is_long.then_some(()).ok_or_else(short)
    };
    let mut view = Password::new(question).masked('*').validated(&long);
    wizard::ask_secret(&mut view, "A passphrase")
}

fn new_passphrase() -> Result<String, CliError> {
    cli::info(
        "Choose a passphrase. It opens the fleet when no machine is left; nobody can reset it, so keep it well.",
    );
    loop {
        let first = typed("The fleet's passphrase:")?;
        if typed("The same again:")? == first {
            return Ok(first);
        }
        cli::warn("The two are not the same.");
    }
}

/// Sign in for the fleet at `place`.
pub(super) fn keep(parsed: &Parsed, client: &Client, wanted: Wanted, place: Place<'_>) -> Outcome {
    let fleet = client.get("fleet")?;
    if place == Place::Deck(None) && Place::of(&fleet) != Some(place) {
        let why = CliError::usage("Name the address of your browser deck.");
        return Err(why.with_hint("cdeck fleet cloud deck.example.com"));
    }
    let address = match place {
        Place::Deck(address) => address,
        Place::Drive => None,
    };
    let has_one = fleet.get("has_passphrase") == Some(&json!(true));
    let is_anew = wanted == Wanted::TheOnly;
    let passphrase = (is_anew || !has_one).then(new_passphrase).transpose()?;
    let begin =
        json!({ "step": "start", "address": address, "passphrase": passphrase, "anew": is_anew });
    client.post(&place.call(), &begin)?;
    let done = signed_in(parsed, client, &place.call())?;
    let (name, email) = (text(&fleet, "name"), text(&done, "as"));
    cli::success(&format!(
        "{name} is kept in {} for {email}, sealed. On a new machine: {}",
        place.called(),
        match place {
            Place::Drive => "cdeck fleet pick",
            Place::Deck(_) => "cdeck fleet pick --at <address>",
        }
    ));
    let left = text(&done, "left");
    if !left.is_empty() {
        cli::info(&format!(
            "What was kept in {left} stays there and is not renewed. To remove it, open the settings of Google Drive, then Manage apps."
        ));
    }
    Ok(exit::OK)
}

fn off(parsed: &Parsed, client: &Client, place: Place<'_>) -> Outcome {
    let is_erased = parsed.flag("erase");
    let (called, more) = (
        place.called(),
        match place {
            Place::Drive => "",
            Place::Deck(_) => " The browser deck does not reach it any more.",
        },
    );
    let question = if is_erased {
        format!(
            "Sign the fleet out and remove it from {called}?{more} Without its machines nothing opens it then."
        )
    } else {
        format!("Sign the fleet out of {called}?{more} What is there stays, and is not renewed.")
    };
    is_wanted(parsed, &question, ["Yes, sign out", "No"])?;
    let body = json!({ "step": "out", "erase": is_erased });
    let done = client.post(&place.call(), &body)?;
    match text(&done, "was") {
        "" => cli::info("The fleet is not signed in there."),
        was => cli::success(&format!("The fleet is signed out of {was}.")),
    }
    let fault = text(&done, "fault");
    if !fault.is_empty() {
        cli::warn(&format!(
            "Google still counts the sign-in: {fault}. End it at https://myaccount.google.com/connections"
        ));
    }
    Ok(exit::OK)
}

/// The one that is meant: called `name`, or the only one, or the one that is chosen.
fn chosen<'a>(fleets: &'a [Value], name: Option<&str>) -> Result<&'a Value, CliError> {
    let is_meant = |fleet: &&Value| name.is_none_or(|name| text(fleet, "name") == name);
    let meant: Vec<&Value> = fleets.iter().filter(is_meant).collect();
    match meant.as_slice() {
        [] => Err(CliError::usage("There is no such fleet there.")),
        [one] => Ok(one),
        many => {
            let choices = many.iter().map(|one| (text(one, "name"), text(one, "id")));
            let choices: Vec<_> = choices.collect();
            let first = choices.first().map_or("", |(_, id)| id);
            let id = wizard::choose("Which fleet?", &choices, first)?;
            let one = many.iter().find(|one| text(one, "id") == id);
            one.copied()
                .ok_or_else(|| CliError::usage("None was chosen."))
        }
    }
}

fn taken(parsed: &Parsed, client: &Client, fleets: &[Value]) -> Result<Value, CliError> {
    let fleet = chosen(fleets, parsed.arg(1))?;
    let passphrase = typed("The fleet's passphrase:")?;
    let body = json!({ "step": "take", "fleet": text(fleet, "id"), "passphrase": passphrase });
    Ok(client.post("fleet/pick", &body)?)
}

/// `cdeck fleet pick [<name>] [--at <address>]`.
pub fn pick(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let start = json!({ "step": "start", "address": parsed.value("at") });
    client.post("fleet/pick", &start)?;
    let done = signed_in(parsed, &client, "fleet/pick")?;
    let taken = taken(parsed, &client, &rows(&done, "fleets"))?;
    cli::success(&format!(
        "This machine is in {}, with every account of it.",
        text(&taken, "name")
    ));
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_a_fleet_is_kept_is_one_of_two_places_or_none() {
        let at = |at: Value| json!({ "copy": { "at": at } });
        let drive = at(json!("drive"));
        assert_eq!(Place::of(&drive), Some(Place::Drive));
        assert_eq!(Place::of(&at(json!("cloud"))).unwrap().word(), "cloud");
        assert_eq!(Place::of(&json!({ "copy": null })), None);
    }

    #[test]
    fn a_fleet_is_taken_by_its_name_or_because_it_is_the_only_one() {
        let two = [
            json!({ "id": "1", "name": "home" }),
            json!({ "id": "2", "name": "work" }),
        ];
        assert_eq!(chosen(&two, Some("work")).unwrap()["id"], "2");
        assert_eq!(chosen(&two[..1], None).unwrap()["id"], "1");
        assert!(chosen(&two, Some("lab")).is_err() && chosen(&[], None).is_err());
    }
}
