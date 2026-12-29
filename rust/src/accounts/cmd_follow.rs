//! Following in a terminal a sign-in that the daemon runs.

use std::io::IsTerminal as _;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::Value;

use super::client::text;
use crate::model::cli::{self, CliError, Parsed, exit};

const LOOK: Duration = Duration::from_millis(500);

/// Follow a sign-in to `what` until it ends; what came of it. `look` says how it stands, `paste`
/// takes the address that a browser ended on which cannot reach this machine.
///
/// # Errors
///
/// The daemon is gone, or the sign-in was cancelled.
pub(crate) fn follow(
    what: &str,
    parsed: &Parsed,
    look: &dyn Fn() -> Result<Value, CliError>,
    paste: &dyn Fn(&str) -> Result<(), CliError>,
) -> Result<Value, CliError> {
    let mut typed: Option<Receiver<String>> = None;
    loop {
        std::thread::sleep(LOOK);
        let flow = look()?;
        match text(&flow, "state").as_str() {
            "waiting" | "judging" => {}
            "done" => return Ok(flow.get("result").cloned().unwrap_or_default()),
            _ => {
                let why = format!("The sign-in to {what} was cancelled.");
                return Err(CliError::new(exit::AUTH, why));
            }
        }
        if let Some(typed) = &typed {
            let pasted = typed.try_recv().map(|line| paste(&line));
            if let Ok(Err(error)) = pasted {
                cli::warn(&error.message);
            }
        } else if !text(&flow, "url").is_empty() {
            open(what, &flow, !parsed.flag("noBrowser"));
            typed = Some(lines_typed());
        }
    }
}

/// Show the person where they sign in.
fn open(what: &str, flow: &Value, in_browser: bool) {
    let (url, code) = (text(flow, "url"), text(flow, "userCode"));
    cli::info(&format!("Signing in to {what} in your browser:\n  {url}"));
    if !code.is_empty() {
        cli::info(&format!("Enter this code there: {code}"));
    } else if std::io::stdin().is_terminal() {
        cli::info(
            "If the browser runs on another machine, it ends on a page that does not open: paste its address here.",
        );
    }
    if in_browser {
        crate::ui::browser::show(&url, None);
    }
}

/// What the person types from now on, a line at a time; nothing where no terminal is.
fn lines_typed() -> Receiver<String> {
    let (to, typed) = channel();
    if std::io::stdin().is_terminal() {
        std::thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                let line = line.trim().to_owned();
                if !line.is_empty() && to.send(line).is_err() {
                    return;
                }
            }
        });
    }
    typed
}
