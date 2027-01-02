//! `cdeck fleet`: the machines that share one set of accounts. It shows this machine's fleet, joins
//! one by its name, lets others in, and leaves.

use serde_json::{Value, json};

use super::{
    connect, fleet_add, fleet_browsers, fleet_code, fleet_join, fleet_keys, fleet_out, fleet_place,
    fleet_show, fleet_sign_in, fleet_there, text,
};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;

/// Words after `fleet` that are orders, so no fleet can be called so.
const WAYS: &str = "cdeck fleet [<name> [--at <machine>] | add <ssh host> | accept | refuse | remove <machine> | leave | note <machine> \"...\" [--shared] | drive [anew | off [--erase]] | cloud [<address> | anew | off [--erase]] | code [new | open] | browsers [remove <name>] | pick [<name>] [--at <address>] | sign-in [<account> ...] [--all] | key set|remove <NAME> | key list]";

type Order = fn(&Parsed, &Env) -> Outcome;

/// What each order that reads its own words is done by.
const ORDERS: [(&str, Order); 7] = [
    ("browsers", fleet_browsers::run),
    ("drive", fleet_place::drive),
    ("cloud", fleet_place::cloud),
    ("code", fleet_code::run),
    ("key", fleet_keys::run),
    ("pick", fleet_place::pick),
    ("sign-in", fleet_sign_in::run),
];

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let order = ORDERS.iter().find(|(name, _)| parsed.arg(0) == Some(name));
    order.map_or_else(|| own(parsed, env), |(_, run)| run(parsed, env))
}

fn own(parsed: &Parsed, env: &Env) -> Outcome {
    match (parsed.arg(0), parsed.arg(1)) {
        (None, _) => fleet_show::run(parsed, env),
        (Some("add"), Some(host)) => fleet_add::run(host, env),
        (Some("accept"), which) => answer(env, which, true),
        (Some("refuse"), which) => answer(env, which, false),
        (Some("remove"), Some(name)) => fleet_out::remove(parsed, env, name),
        (Some("leave"), None) => fleet_out::leave(parsed, env),
        (Some("note"), Some(machine)) => note(parsed, env, machine),
        (Some("take"), None) => fleet_there::take(env),
        (Some("add" | "remove" | "leave" | "note" | "take"), _) => {
            Err(CliError::usage("That is not a way to use it.").with_hint(WAYS))
        }
        (Some(name), None) => fleet_join::run(parsed, env, name),
        _ => Err(CliError::usage("The name of a fleet is one word.").with_hint(WAYS)),
    }
}

pub(super) fn rows(of: &Value, name: &str) -> Vec<Value> {
    let rows = of.get(name).and_then(Value::as_array);
    rows.cloned().unwrap_or_default()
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
