//! `cdeck house`, `cdeck remember` and `cdeck rules`: the same words as in a session, for the
//! project of the folder one is in.

use crate::house::start;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::native::boot::Places;

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let here = std::env::current_dir()
        .map_err(|error| CliError::internal(format!("no working folder: {error}")))?;
    let places = Places::of(&here, &super::home(env)?, env);
    let mut line = parsed.command.clone();
    for word in &parsed.args {
        line.push(' ');
        line.push_str(word);
    }
    match start::command(&line, &places, env) {
        Some(Ok(answer)) => {
            cli::out(answer.trim_end());
            Ok(exit::OK)
        }
        Some(Err(why)) => Err(CliError::usage(why)),
        None => Err(CliError::internal(format!(
            "`{line}` is no word to the house"
        ))),
    }
}
