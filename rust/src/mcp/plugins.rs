//! `cdeck setup plugin`: the plugins that Native has here, from a terminal.

use super::servers::{places, runtime};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::native::boot::Places;
use crate::native::boot::settings::Settings;
use crate::native::plugins::all;
use crate::native::plugins::desk::{Desk, TAKES, Wish, rows};
use crate::ui::input::Password;
use crate::ui::wizard::ask_secret;

/// `set <name> <key>` without a value asks for it, so that a secret is in no history.
fn asked(desk: &Desk, words: &[&str]) -> Result<Option<Wish>, CliError> {
    let ["set" | "configure" | "config", name, key] = words else {
        return Ok(None);
    };
    let is_secret = desk.is_secret(name, key).map_err(CliError::usage)?;
    let mut view = Password::new(format!("{key}:"));
    view.mask = is_secret.then_some('*');
    let value = ask_secret(&mut view, key)?;
    Ok(Some(Wish::Set {
        name: (*name).to_owned(),
        key: (*key).to_owned(),
        value,
    }))
}

fn listed(at: &Places) -> Outcome {
    let settings = Settings::read(at).map_err(|fault| CliError::internal(fault.to_string()))?;
    cli::print_json(&rows(&all(at, &settings)));
    Ok(exit::OK)
}

/// What the command line wants.
fn wish(desk: &Desk, parsed: &Parsed) -> Result<Wish, CliError> {
    let words: Vec<&str> = parsed.args.iter().skip(1).map(String::as_str).collect();
    let usage = |_| CliError::usage(format!("cdeck setup plugin [list] | {TAKES}"));
    asked(desk, &words)?.map_or_else(|| Wish::of(&words).map_err(usage), Ok)
}

pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let at = places(env)?;
    if parsed.flag("json") {
        return listed(&at);
    }
    let desk = Desk {
        at,
        env: env.clone(),
        is_logged: false,
    };
    let wish = wish(&desk, parsed)?;
    let said = runtime()?.block_on(desk.does(wish));
    cli::out(&said.map_err(CliError::internal)?);
    Ok(exit::OK)
}
