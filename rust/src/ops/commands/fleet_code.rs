//! `cdeck fleet code`: the key from which the owner's authenticator makes the six digits that let a browser
//! in.

use serde_json::{Value, json};

use super::{connect, text};
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Outcome, Parsed, Stream, exit};
use crate::model::env::Env;
use crate::ui::input::Input;
use crate::ui::wizard;

/// Black on white, whatever the terminal's own colours are: many cameras read no light code on a dark ground.
const SHOWN: (&str, &str) = ("\x1b[30;107m", "\x1b[0m");

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let client = connect(env)?;
    match parsed.arg(1) {
        None => sets_up_the_first(&client),
        Some("new") => sets_up(&client),
        Some("open") => opens(&client),
        Some(_) => Err(CliError::usage("That is not a way to use it.")
            .with_hint("cdeck fleet code [new | open]")),
    }
}

fn opens(client: &Client) -> Outcome {
    client.post("browsers/open", &json!({}))?;
    cli::success("New browsers can be let in again.");
    Ok(exit::OK)
}

fn sets_up_the_first(client: &Client) -> Outcome {
    if client.get("browsers")?.get("has_code") != Some(&Value::Bool(true)) {
        return sets_up(client);
    }
    cli::info(
        "Your authenticator has the key already, and it is shown only once. For another one: cdeck fleet code new",
    );
    Ok(exit::OK)
}

/// A machine that was taken out had the key too.
pub(super) fn replaces(client: &Client) -> Outcome {
    if cli::interactive() {
        cli::info("It also had the key of your authenticator, which lets no browser in any more.");
        return sets_up(client);
    }
    cli::warn("It also had the key of your authenticator. For another one: cdeck fleet code");
    Ok(exit::OK)
}

fn shown(picture: &str, env: &Env) -> String {
    if !cli::color_enabled(Stream::Stdout, env) {
        return picture.to_owned();
    }
    let (on, off) = SHOWN;
    let lines = picture.lines().map(|line| format!("{on}{line}{off}"));
    lines.collect::<Vec<_>>().join("\n")
}

fn sets_up(client: &Client) -> Outcome {
    let made = client.post("fleet/code", &json!({}))?;
    let picture = shown(text(&made, "text"), &Env::process());
    cli::out(&format!(
        "{picture}\n\nOr type this key: {}\n",
        text(&made, "key")
    ));
    cli::info(
        "Read it with an authenticator. Google Authenticator copies its keys into your Google account unless you choose \"Use Authenticator without an account\": whoever took that account would then have your digits too.",
    );
    while !shows_digits(client, text(&made, "key"))? {}
    cli::success("From now on these digits let a new browser in.");
    Ok(exit::OK)
}

/// Ask for the digits of now once. Whether they were right.
fn shows_digits(client: &Client, key: &str) -> Result<bool, CliError> {
    let mut question = Input::new("The six digits that it shows now:", "");
    let digits = wizard::ask(&mut question)?;
    let done = client.post("fleet/code", &json!({ "key": key, "code": digits }));
    Ok(done.map_err(|why| cli::warn(&why.message)).is_ok())
}
