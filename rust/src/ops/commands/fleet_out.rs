//! A machine goes out of the fleet: this one, or another that is taken out.

use serde_json::{Value, json};

use super::fleet_cloud::Wanted;
use super::{connect, fleet_cloud, fleet_code, is_wanted, text};
use crate::model::api::Client;
use crate::model::cli::{self, Outcome, Parsed, exit};
use crate::model::env::Env;

pub fn leave(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let fleet = client.get("fleet")?;
    let name = text(&fleet, "name");
    let question = format!(
        "Leave {name}? This machine keeps its sessions and files, and is on no other deck any more."
    );
    is_wanted(parsed, &question, ["Yes, leave", "No, stay"])?;
    let done = client.post("fleet/leave", &json!({}))?;
    cli::success(&format!("This machine left {}.", text(&done, "left")));
    if done.get("told") != Some(&Value::Bool(true)) {
        cli::warn(
            "No other machine was reached, so they still count it in. Take it out on one of them: cdeck fleet remove <this machine>",
        );
    }
    Ok(exit::OK)
}

pub fn remove(parsed: &Parsed, env: &Env, name: &str) -> Outcome {
    let client = connect(env)?;
    let question = format!(
        "Remove {name} from the deck? No other machine talks to it from then on, and it leaves the fleet. Its teams and files stay on it."
    );
    is_wanted(parsed, &question, ["Yes, remove it", "No, keep it"])?;
    let done = client.post("fleet/remove", &json!({ "name": name }))?;
    cli::success(&format!("Removed {}.", text(&done, "removed")));
    // The link is cut; what the machine already holds is beyond this one's reach.
    cli::info(
        "What it has read it still knows. The fleet renews its logins now, which ends the ones it \
         has; `cdeck fleet` names the keys that you have to replace.",
    );
    ends_its_google(parsed, &client)?;
    if done.get("had_code") == Some(&Value::Bool(true)) {
        return fleet_code::replaces(&client);
    }
    Ok(exit::OK)
}

/// It could still reach the fleet's store with the sign-in that it has.
fn ends_its_google(parsed: &Parsed, client: &Client) -> Outcome {
    let fleet = client.get("fleet")?;
    if !fleet.get("cloud").is_some_and(Value::is_object) {
        return Ok(exit::OK);
    }
    if cli::interactive() {
        cli::info(
            "It also has the fleet's sign-in to your browser deck. Sign in once more: that ends every older one.",
        );
        return fleet_cloud::keep(parsed, client, Wanted::TheOnly, None);
    }
    cli::warn(
        "It also has the fleet's sign-in to your browser deck. End that: cdeck fleet cloud anew",
    );
    Ok(exit::OK)
}
