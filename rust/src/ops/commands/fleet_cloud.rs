//! `cdeck fleet cloud`: the fleet signs in at the owner's browser deck, and its leader keeps it in
//! Firestore. `cdeck fleet pick`: a machine takes a fleet up from there when none of the others is on.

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
/// Said where the address is missing.
const WHERE: &str = "Name the address of your browser deck.";

/// `cdeck fleet cloud [<address> | anew | off]`.
pub fn cloud(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let (wanted, address) = match parsed.arg(1) {
        None => (Wanted::Any, None),
        Some("anew") => (Wanted::TheOnly, None),
        Some("off") => return off(parsed, &client),
        address => (Wanted::Any, address),
    };
    keep(parsed, &client, wanted, address)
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

/// Sign in for the fleet, at `address` or where it was signed in before.
pub(super) fn keep(
    parsed: &Parsed,
    client: &Client,
    wanted: Wanted,
    address: Option<&str>,
) -> Outcome {
    let fleet = client.get("fleet")?;
    let is_signed_in = fleet.get("cloud").is_some_and(Value::is_object);
    if address.is_none() && !is_signed_in {
        return Err(CliError::usage(WHERE).with_hint("cdeck fleet cloud deck.example.com"));
    }
    let has_one = fleet.get("has_passphrase") == Some(&json!(true));
    let is_anew = wanted == Wanted::TheOnly;
    let passphrase = (is_anew || !has_one).then(new_passphrase).transpose()?;
    let begin =
        json!({ "step": "start", "address": address, "passphrase": passphrase, "anew": is_anew });
    client.post("fleet/cloud", &begin)?;
    let done = signed_in(parsed, client, "fleet/cloud")?;
    let (name, email) = (text(&fleet, "name"), text(&done, "as"));
    cli::success(&format!(
        "{name} is kept in Firestore for {email}, sealed. On a new machine: cdeck fleet pick <address>"
    ));
    Ok(exit::OK)
}

fn off(parsed: &Parsed, client: &Client) -> Outcome {
    let is_erased = parsed.flag("erase");
    let question = if is_erased {
        "Take the fleet off your browser deck and remove it from Firestore? Without its machines nothing opens it then."
    } else {
        "Take the fleet off your browser deck? What is in Firestore stays, and is not renewed."
    };
    is_wanted(parsed, question, ["Yes, take it off", "No"])?;
    let body = json!({ "step": "out", "erase": is_erased });
    let done = client.post("fleet/cloud", &body)?;
    match text(&done, "was") {
        "" => cli::info("The fleet is not signed in there."),
        was => cli::success(&format!("The fleet is signed out of {was}.")),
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
    let fleet = chosen(fleets, parsed.arg(2))?;
    let passphrase = typed("The fleet's passphrase:")?;
    let body = json!({ "step": "take", "fleet": text(fleet, "id"), "passphrase": passphrase });
    Ok(client.post("fleet/pick", &body)?)
}

/// `cdeck fleet pick <address> [<name>]`.
pub fn pick(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let address = parsed.arg(1).ok_or_else(|| {
        CliError::usage(WHERE).with_hint("cdeck fleet pick deck.example.com [<fleet>]")
    })?;
    client.post(
        "fleet/pick",
        &json!({ "step": "start", "address": address }),
    )?;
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
