//! Plain questions on a terminal: a line, a hidden line, a numbered choice. An
//! EOF ends the command the way a cancelled prompt does (exit 130).

use std::io::{BufRead as _, IsTerminal as _, Write as _};

use crate::model::cli::{self, CliError, exit};

/// Whether a command may ask a question.
#[must_use]
pub fn interactive() -> bool {
    cli::interactive()
}

fn interrupted() -> CliError {
    CliError::new(exit::INTERRUPTED, "Interrupted.")
}

fn read_line() -> Option<String> {
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .ok()
        .filter(|n| *n > 0)
        .map(|_| line.trim().to_owned())
}

/// Ask, and answer the typed line. EOF ends the command as a cancelled prompt.
pub fn ask(message: &str) -> Result<String, CliError> {
    let mut stderr = std::io::stderr();
    let _ = write!(stderr, "{message} ");
    let _ = stderr.flush();
    read_line().ok_or_else(interrupted)
}

/// Ask again until `check` accepts the answer; its error is shown and the question repeated.
pub fn ask_valid(
    message: &str,
    check: impl Fn(&str) -> Result<String, CliError>,
) -> Result<String, CliError> {
    loop {
        match check(ask(message)?.as_str()) {
            Ok(value) => return Ok(value),
            Err(error) => {
                cli::error(&error.message);
                if let Some(hint) = error.hint {
                    cli::info(&hint);
                }
            }
        }
    }
}

/// Ask for a secret without echoing it.
pub fn ask_secret(message: &str) -> Result<String, CliError> {
    let mut stderr = std::io::stderr();
    let _ = write!(stderr, "{message} ");
    let _ = stderr.flush();
    let echoed = std::io::stdin().is_terminal();
    if echoed {
        let _ = std::process::Command::new("stty").arg("-echo").status();
    }
    let answer = read_line();
    if echoed {
        let _ = std::process::Command::new("stty").arg("echo").status();
        let _ = writeln!(stderr);
    }
    answer.ok_or_else(interrupted)
}

/// A numbered choice: `options` are `(label, value)`; the default is taken on an empty line.
pub fn choose(message: &str, options: &[(&str, &str)], default: &str) -> Result<String, CliError> {
    let mut stderr = std::io::stderr();
    for (index, (label, _)) in options.iter().enumerate() {
        let _ = writeln!(stderr, "  {}) {label}", index + 1);
    }
    let default_index = options
        .iter()
        .position(|(_, value)| *value == default)
        .map_or(1, |p| p + 1);
    let answer = ask(&format!("{message} [default: {default_index}]"))?;
    if answer.is_empty() {
        return Ok(default.to_owned());
    }
    let picked = answer
        .parse::<usize>()
        .ok()
        .and_then(|n| options.get(n - 1))
        .map(|(_, value)| (*value).to_owned())
        .or_else(|| {
            options
                .iter()
                .find(|(label, value)| label.eq_ignore_ascii_case(&answer) || *value == answer)
                .map(|(_, value)| (*value).to_owned())
        });
    match picked {
        Some(value) => Ok(value),
        None => Err(CliError::usage(format!(
            "{answer} is not one of the choices."
        ))),
    }
}

/// A yes/no question; the empty line answers `default`.
pub fn confirm(message: &str, default: bool) -> Result<bool, CliError> {
    let suffix = if default { "[Y/n]" } else { "[y/N]" };
    let answer = ask(&format!("{message} {suffix}"))?;
    let yes = answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes");
    Ok(yes || (answer.is_empty() && default))
}
