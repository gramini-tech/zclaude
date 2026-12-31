//! `cdeck fleet`: the machines that share one set of accounts. It shows this machine's fleet, joins
//! one by its name, lets others in, and leaves.

use std::io::Read as _;
use std::thread::sleep;
use std::time::Duration;

use serde_json::{Value, json};

use super::{connect, fleet_add, is_wanted, machines, text};
use crate::fleet::entries::Entries;
use crate::fleet::members::Member;
use crate::fleet::store::{Held, Store};
use crate::link::{book, share};
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::ui::wizard;

/// Words after `fleet` that are orders, so no fleet can be called so.
const WAYS: &str = "cdeck fleet [<name> [--at <machine>] | add <ssh host> | accept | refuse | remove <machine> | leave | note <machine> \"...\" [--shared]]";
const LOOK: Duration = Duration::from_millis(300);

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    match (parsed.arg(0), parsed.arg(1)) {
        (None, _) => show(parsed, env),
        (Some("add"), Some(host)) => fleet_add::run(host, env),
        (Some("accept"), which) => answer(env, which, true),
        (Some("refuse"), which) => answer(env, which, false),
        (Some("remove"), Some(name)) => machines::remove(parsed, env, name),
        (Some("leave"), None) => leave(parsed, env),
        (Some("note"), Some(machine)) => note(parsed, env, machine),
        (Some("key"), None) => key(env),
        (Some("take"), None) => take(env),
        (Some("add" | "remove" | "leave" | "note" | "key" | "take"), _) => {
            Err(CliError::usage("That is not a way to use it.").with_hint(WAYS))
        }
        (Some(name), None) => join(parsed, env, name),
        _ => Err(CliError::usage("The name of a fleet is one word.").with_hint(WAYS)),
    }
}

fn rows(of: &Value, name: &str) -> Vec<Value> {
    let rows = of.get(name).and_then(Value::as_array);
    rows.cloned().unwrap_or_default()
}

fn label_of(machines: &[Value], id: &str) -> String {
    let one = machines.iter().find(|one| text(one, "id") == id);
    one.map_or_else(|| id.to_owned(), |one| text(one, "label").to_owned())
}

fn show(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let fleet = client.get("fleet")?;
    if parsed.flag("json") {
        cli::print_json(&fleet);
        return Ok(exit::OK);
    }
    let machines = rows(&client.get("machines")?, "machines");
    for line in told(&fleet, &machines) {
        cli::out(&line);
    }
    Ok(exit::OK)
}

/// The fleet in lines: what it is, what is wrong, and who asks.
fn told(fleet: &Value, machines: &[Value]) -> Vec<String> {
    let name = text(fleet, "name");
    let leader = label_of(machines, text(fleet, "leader"));
    let mut says = match machines.len() {
        _ if name.is_empty() => Vec::new(),
        0 | 1 => vec![format!("{name}: this machine alone")],
        n => vec![format!("{name}: {n} machines, {leader} leads")],
    };
    let fault = text(fleet, "fault");
    says.extend(
        Some(fault)
            .filter(|fault| !fault.is_empty())
            .map(ToOwned::to_owned),
    );
    let out_of = text(fleet, "taken_out_of");
    if !out_of.is_empty() {
        says.push(format!("Another machine took this one out of {out_of}."));
    }
    if fleet.get("waiting").and_then(Value::as_u64) > Some(0) {
        says.push("Changes made here wait for the machine that leads.".to_owned());
    }
    let asks = rows(fleet, "knocks");
    says.extend(asks.iter().map(|knock| {
        let (label, digits) = (text(knock, "label"), text(knock, "digits"));
        format!("{label} asks to join and shows {digits}: cdeck fleet accept {label}")
    }));
    says
}

fn join(parsed: &Parsed, env: &Env, name: &str) -> Outcome {
    let client = connect(env)?;
    cli::info(&format!("Looking for the fleet {name} ..."));
    let done = client.post(
        "fleet/join",
        &json!({ "name": name, "at": parsed.value("at") }),
    )?;
    let host = text(&done, "host");
    if done.get("in").is_some() {
        cli::success(&format!("This machine is in {name}."));
    } else if host.is_empty() {
        cli::success(&format!(
            "No other machine answered to that name, so {name} is new, with this one in it."
        ));
        cli::info("If there is one, name a machine of it: cdeck fleet <name> --at <machine>");
    } else {
        cli::info(&format!(
            "{host} is in it, and shows on every deck that this machine asks."
        ));
        follow(&client, host)?;
        cli::success(&format!("This machine is in {name}."));
    }
    Ok(exit::OK)
}

/// Show the digits, have them confirmed here, and wait until this machine is in.
fn follow(client: &Client, host: &str) -> Result<(), CliError> {
    let mut is_shown = false;
    loop {
        let joining = client.get("fleet")?;
        let joining = joining.get("joining").cloned().unwrap_or_default();
        let digits = text(&joining, "digits");
        if !is_shown && !digits.is_empty() {
            is_shown = true;
            cli::info(&format!(
                "Accept it there: cdeck fleet accept, or on its page. Both show {digits}."
            ));
            if joining.get("confirm") == Some(&Value::Bool(true)) {
                let is_same = is_same(host, digits)?;
                client.post("fleet/confirm", &json!({ "yes": is_same }))?;
            }
        }
        match text(&joining, "stage") {
            "asks" => sleep(LOOK),
            "in" => return Ok(()),
            _ => {
                return Err(CliError::new(
                    exit::AUTH,
                    format!("Not joined: {}.", text(&joining, "why")),
                ));
            }
        }
    }
}

/// Whoever answers to the name of a fleet could be a stranger: its programs would run here.
fn is_same(host: &str, digits: &str) -> Result<bool, CliError> {
    if !cli::interactive() {
        cli::info("Say on this machine's page that they are the same: cdeck open");
        return Err(CliError::usage(
            "The digits have to be confirmed at a terminal.",
        ));
    }
    let question = format!("Does {host} show {digits} too?");
    let choices = [("Yes, the same", "yes"), ("No", "no")];
    Ok(wizard::choose(&question, &choices, "yes")? == "yes")
}

fn answer(env: &Env, which: Option<&str>, accept: bool) -> Outcome {
    let client = connect(env)?;
    let asks = rows(&client.get("fleet")?, "knocks");
    let is_meant = |knock: &&Value| {
        which.is_none_or(|which| {
            text(knock, "id") == which || text(knock, "label").eq_ignore_ascii_case(which)
        })
    };
    let meant: Vec<&Value> = asks.iter().filter(is_meant).collect();
    let knock = match meant.as_slice() {
        [] => return Err(CliError::usage("No machine asks to join now.")),
        [one] => one,
        many => {
            let all = many
                .iter()
                .map(|k| format!("{} ({})", text(k, "label"), text(k, "digits")));
            let all: Vec<String> = all.collect();
            return Err(CliError::usage(format!("Several ask: {}.", all.join(", ")))
                .with_hint("Name the one you mean, or its id from `cdeck fleet --json`."));
        }
    };
    let (label, digits) = (text(knock, "label"), text(knock, "digits"));
    client.post(
        &format!("fleet/knocks/{}", text(knock, "id")),
        &json!({ "accept": accept }),
    )?;
    if accept {
        cli::success(&format!("{label} ({digits}) is let in."));
    } else {
        cli::success(&format!("{label} was refused."));
    }
    Ok(exit::OK)
}

fn leave(parsed: &Parsed, env: &Env) -> Outcome {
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

fn note(parsed: &Parsed, env: &Env, machine: &str) -> Outcome {
    let words = parsed.args.get(2..).unwrap_or_default().join(" ");
    let body = json!({ "machine": machine, "text": words, "shared": parsed.flag("shared") });
    let done = connect(env)?.post("fleet/note", &body)?;
    let label = text(&done, "machine");
    cli::success(&if done.get("note").is_some_and(Value::is_object) {
        format!("Every main agent sees that with {label}.")
    } else {
        format!("There is no note for {label} any more.")
    });
    Ok(exit::OK)
}

fn store_of(env: &Env) -> Result<(Home, Store, Held), CliError> {
    let failed = |why: String| CliError::internal(why);
    let home = Home::from_env(env).map_err(|e| failed(e.to_string()))?;
    let store = Store::of(&home).map_err(|e| failed(e.to_string()))?;
    let held = store.held().map_err(|e| failed(e.to_string()))?;
    Ok((home, store, held))
}

/// `cdeck fleet key`: what another machine needs to let this one in, read over ssh by `fleet add`.
fn key(env: &Env) -> Outcome {
    let (home, store, held) = store_of(env)?;
    let others = held.entries.members().len().saturating_sub(1);
    let me = held.entries.member(&store.keys.id);
    let me: Option<Member> = me.map(|me| book::myself(&home, me));
    cli::print_json(&json!({
        "member": me, "fleet": held.head.fleet, "name": held.head.name, "others": others,
    }));
    Ok(exit::OK)
}

/// `cdeck fleet take`: come into the fleet whose store is on the standard input.
fn take(env: &Env) -> Outcome {
    let (_, store, held) = store_of(env)?;
    if held.entries.members().len() > 1 {
        return Err(
            CliError::usage(format!("This machine is in the fleet {}.", held.head.name))
                .with_hint("Leave it first: cdeck fleet leave"),
        );
    }
    let mut given = String::new();
    let read = std::io::stdin().read_to_string(&mut given);
    read.map_err(|e| CliError::internal(e.to_string()))?;
    let given: Value = serde_json::from_str(&given).unwrap_or_default();
    let by = given
        .get("by")
        .cloned()
        .and_then(|by| serde_json::from_value(by).ok());
    let (Some(sealed), Some(by)) = (share::from_text(&given), by) else {
        return Err(CliError::usage(
            "That is no store. `cdeck fleet add` on the other machine gives it.",
        ));
    };
    let joined = store.join(&sealed, &by, Entries::brought_to);
    joined.map_err(|trouble| CliError::internal(trouble.to_string()))?;
    cli::success(&format!("This machine is in {}.", sealed.head.name));
    Ok(exit::OK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fleet_says_who_leads_who_asks_and_what_waits() {
        let machines = [
            json!({ "id": "a", "label": "studio" }),
            json!({ "id": "b", "label": "lab" }),
        ];
        let mut fleet = json!({ "name": "home", "leader": "b", "waiting": 0, "knocks": [] });
        assert_eq!(told(&fleet, &machines), ["home: 2 machines, lab leads"]);
        assert_eq!(told(&fleet, &machines[..1]), ["home: this machine alone"]);
        fleet["waiting"] = json!(2);
        fleet["knocks"] = json!([{ "id": "c", "label": "desk", "digits": "012 345" }]);
        let says = told(&fleet, &machines);
        assert!(
            says[1].contains("wait for the machine that leads"),
            "{says:?}"
        );
        assert!(
            says[2].starts_with("desk asks to join and shows 012 345"),
            "{says:?}"
        );
        let faulty = json!({ "fault": "no key", "taken_out_of": "work" });
        assert_eq!(
            told(&faulty, &[]),
            ["no key", "Another machine took this one out of work."]
        );
    }
}
