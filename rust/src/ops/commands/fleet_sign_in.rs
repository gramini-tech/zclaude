//! `cdeck fleet sign-in`: every account that needs it is signed in to, one page after the other,
//! for all machines at once.

use serde_json::Value;

use super::{connect, text};
use crate::accounts::cmd_login::sign_in;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    let accounts = client.get("profiles")?;
    let accounts = accounts.as_array().map_or(&[][..], Vec::as_slice);
    let named = parsed.args.get(1..).unwrap_or_default();
    let meant = meant(accounts, named, parsed.flag("all"))?;
    if meant.is_empty() {
        cli::success("Every account is signed in.");
        return Ok(exit::OK);
    }
    let mut worst = exit::OK;
    for (n, account) in meant.iter().enumerate() {
        cli::info(&format!(
            "{} of {}: \"{}\"",
            n + 1,
            meant.len(),
            text(account, "name")
        ));
        let came = sign_in(account, parsed, env, &client).unwrap_or_else(|error| {
            cli::warn(&error.message);
            error.code
        });
        worst = worst.max(came);
    }
    Ok(worst)
}

/// The accounts of the fleet that are called so; without a name those that need a sign-in now or
/// within days, or all.
fn meant<'a>(
    accounts: &'a [Value],
    named: &[String],
    all: bool,
) -> Result<Vec<&'a Value>, CliError> {
    // The default login is Claude Code's own.
    let ours = |account: &&Value| account.get("builtin") != Some(&Value::Bool(true));
    let ours: Vec<&Value> = accounts.iter().filter(ours).collect();
    let called = |name: &String| {
        let one = ours.iter().find(|account| text(account, "name") == name);
        let unknown = || CliError::usage(format!("There is no account called \"{name}\"."));
        one.copied().ok_or_else(unknown)
    };
    if !named.is_empty() {
        return named.iter().map(called).collect();
    }
    let needs = |account: &&Value| {
        let is_out = account.get("signIn").is_some_and(|why| !why.is_null());
        all || is_out || account.get("loginEndsSoon") == Some(&Value::Bool(true))
    };
    Ok(ours.into_iter().filter(needs).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn those_that_are_signed_out_or_soon_will_be_are_meant_or_those_that_are_named() {
        let accounts = [
            json!({ "name": "claude", "builtin": true, "signIn": { "why": "signedOut" } }),
            json!({ "name": "work", "signIn": { "why": "signedOut" } }),
            json!({ "name": "home", "signIn": null, "loginEndsSoon": false }),
            json!({ "name": "den", "signIn": null, "loginEndsSoon": true }),
        ];
        let of = |named: &[&str], all| {
            let named: Vec<String> = named.iter().map(|name| (*name).to_owned()).collect();
            let meant = meant(&accounts, &named, all)?;
            Ok::<_, CliError>(
                meant
                    .iter()
                    .map(|one| text(one, "name").to_owned())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(of(&[], false).unwrap(), ["work", "den"]);
        assert_eq!(of(&[], true).unwrap(), ["work", "home", "den"]);
        assert_eq!(of(&["home"], false).unwrap(), ["home"]);
        // The default login is not the fleet's to renew.
        assert!(of(&["claude"], false).is_err());
    }
}
