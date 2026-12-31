//! `cdeck fleet drive`: the leader keeps the fleet in the owner's Google Drive. `cdeck fleet pick`:
//! a machine takes a fleet up from there when none of the others is on.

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

const GOOGLE: &str = "Google Drive";

/// `cdeck fleet drive [anew | out]`.
pub fn drive(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    match parsed.arg(1) {
        None => keep(parsed, &client, false),
        Some("anew") => keep(parsed, &client, true),
        Some("out") => out(parsed, &client),
        Some(_) => Err(CliError::usage("That is not a way to use it.")
            .with_hint("cdeck fleet drive [anew | out [--erase]]")),
    }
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

/// Sign in for the fleet. `anew`: whatever sign-in there was ends first, and the passphrase is
/// another one.
pub(super) fn keep(parsed: &Parsed, client: &Client, anew: bool) -> Outcome {
    let fleet = client.get("fleet")?;
    let has_one = fleet.get("has_passphrase") == Some(&json!(true));
    let passphrase = (anew || !has_one).then(new_passphrase).transpose()?;
    let begin = json!({ "step": "start", "passphrase": passphrase, "anew": anew });
    client.post("fleet/drive", &begin)?;
    let done = signed_in(parsed, client, "fleet/drive")?;
    let (name, email) = (text(&fleet, "name"), text(&done, "as"));
    cli::success(&format!(
        "{name} is kept in the Google Drive of {email}, sealed. On a new machine: cdeck fleet pick"
    ));
    Ok(exit::OK)
}

fn out(parsed: &Parsed, client: &Client) -> Outcome {
    let is_erased = parsed.flag("erase");
    let question = if is_erased {
        "Sign the fleet out of Google Drive and remove it from there? Without its machines nothing opens it then."
    } else {
        "Sign the fleet out of Google Drive? What is there stays, and is not renewed."
    };
    is_wanted(parsed, question, ["Yes, sign out", "No"])?;
    let body = json!({ "step": "out", "erase": is_erased });
    let done = client.post("fleet/drive", &body)?;
    let was = text(&done, "was");
    if was.is_empty() {
        cli::info("The fleet is not in Google Drive.");
    } else {
        cli::success(&format!("The fleet is signed out of {was}."));
    }
    let fault = text(&done, "fault");
    if !fault.is_empty() {
        cli::warn(&format!(
            "{fault}. End it at https://myaccount.google.com/connections"
        ));
    }
    Ok(exit::OK)
}

/// The one that is meant: called `name`, or the only one, or the one that is chosen.
fn chosen<'a>(fleets: &'a [Value], name: Option<&str>) -> Result<&'a Value, CliError> {
    let is_meant = |fleet: &&Value| name.is_none_or(|name| text(fleet, "name") == name);
    let meant: Vec<&Value> = fleets.iter().filter(is_meant).collect();
    match meant.as_slice() {
        [] => Err(CliError::usage(
            "There is no such fleet in that Google Drive.",
        )),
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

/// `cdeck fleet pick [<name>]`.
pub fn pick(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    client.post("fleet/pick", &json!({ "step": "start" }))?;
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
