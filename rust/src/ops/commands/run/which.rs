//! The session that the prompt goes to.

use std::path::Path;

use serde_json::{Value, json};

use super::asked::Asked;
use crate::model::api::Client;
use crate::model::cli::CliError;
use crate::model::paths::Home;
use crate::model::spelling::real;
use crate::session::ground::Ground;
use crate::session::options::TIER;
use crate::session::talk::Talk;

/// Where this talks from, as the log names it.
const AT: &str = "terminal";

/// Open the session, or find the one to go on with.
pub(super) fn session(home: &Home, asked: &Asked) -> Result<Talk, CliError> {
    let last = asked.goes_on.then(|| last_here(home)).transpose()?;
    let named = asked.resume.as_deref().or(last.as_deref());
    named.map_or_else(|| opened(home, asked), |word| taken_up(home, asked, word))
}

fn taken_up(home: &Home, asked: &Asked, word: &str) -> Result<Talk, CliError> {
    if asked.at.is_some() {
        return Err(CliError::usage("A session stays on its machine.")
            .with_hint("Name it with its machine: --resume <machine>/<session>."));
    }
    let mut values = asked.set()?;
    values.extend(asked.tier.iter().map(|tier| (TIER.to_owned(), json!(tier))));
    let talk = found(home, word)?;
    if !values.is_empty() {
        talk.set(&Value::Object(values))?;
    }
    Ok(talk)
}

fn found(home: &Home, word: &str) -> Result<Talk, CliError> {
    let (_, id) = crate::ops::commands::session_at(Client::connect(home)?, word)?;
    let machine = word.split_once('/').map(|(machine, _)| machine.trim());
    Talk::resume(home, AT, machine, id).map_err(CliError::from)
}

fn opened(home: &Home, asked: &Asked) -> Result<Talk, CliError> {
    let cwd = std::env::current_dir()?;
    let open = json!({
        "ground": Ground::at(&cwd), "harness": asked.on, "tier": asked.tier, "profile": asked.profile,
        "at": asked.at, "image": asked.image, "set": asked.set()?,
    });
    Talk::open(home, AT, open).map_err(CliError::from)
}

/// The session of this folder in which something happened last.
fn last_here(home: &Home) -> Result<String, CliError> {
    let here = real(&std::env::current_dir()?)?;
    let all = Client::connect(home)?.get("sessions")?;
    newest(&all, &here).ok_or_else(|| {
        CliError::usage("No session was opened in this folder yet.")
            .with_hint("`cdeck sessions` lists those of all folders.")
    })
}

fn newest(all: &Value, here: &Path) -> Option<String> {
    let teams = all.get("teams").and_then(Value::as_array);
    let mine = teams.into_iter().flatten().filter_map(|team| {
        let word = |at: &str| team.pointer(at).and_then(Value::as_str);
        let id = word("/opened/id").filter(|_| word("/opened/cwd").map(Path::new) == Some(here));
        let at = team.pointer("/now/at_ms").and_then(Value::as_u64);
        id.map(|id| (at, id.to_owned()))
    });
    mine.max().map(|(_, id)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_session_is_the_one_of_this_folder_in_which_something_happened_last() {
        let team = |id: &str, cwd: &str, at: u64| json!({ "opened": { "id": id, "cwd": cwd }, "now": { "at_ms": at } });
        let all = json!({ "teams": [team("a", "/x", 5), team("b", "/x", 7), team("c", "/y", 9)] });
        assert_eq!(newest(&all, Path::new("/x")).as_deref(), Some("b"));
        assert_eq!(newest(&all, Path::new("/z")), None);
    }
}
