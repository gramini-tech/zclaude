//! `cdeck slop`: what stands against a change, for a person, a hook or another harness.

use std::path::Path;

use serde_json::json;

use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::native::clean::tree::Of;
use crate::native::clean::{By, Found, Limits, judge, words};
use crate::native::undo;

pub fn run(parsed: &Parsed) -> Outcome {
    let found = match (parsed.arg(0), parsed.arg(1)) {
        (Some("message"), Some(file)) => {
            let text = std::fs::read_to_string(file);
            words::of_a_message(&text.map_err(|e| CliError::usage(format!("{file}: {e}")))?)
        }
        (name, None) => of(name, parsed.value("for").unwrap_or_default())?,
        _ => {
            return Err(CliError::usage(
                "One change at a time: see `cdeck help slop`.",
            ));
        }
    };
    show(&found, parsed.flag("json"));
    Ok(if found.iter().all(|one| one.may_stay) {
        exit::OK
    } else {
        exit::INTERNAL
    })
}

/// What stands against the change that is called `name`, or against what git has not taken in yet.
fn of(name: Option<&str>, asked: &str) -> Result<Vec<Found>, CliError> {
    let here = Path::new(".");
    let none = || CliError::usage("This folder is in no git repository.");
    let top = undo::top(here).ok_or_else(none)?;
    let of = match name {
        None => Some(Of::Now),
        Some("staged") => Some(Of::Staged),
        Some(name) => Of::named(&top, name),
    };
    let changes = of
        .as_ref()
        .and_then(|of| of.changes(&top).map(|changes| (of, changes)));
    let unknown = || CliError::usage("Git knows no such commit here.");
    let (of, changes) = changes.ok_or_else(unknown)?;
    let by = By {
        asked,
        limits: &Limits::of(&top),
        uses: &|names| of.uses(&top, names),
    };
    Ok(judge(&changes, &by))
}

fn show(found: &[Found], as_json: bool) {
    for one in found {
        if as_json {
            let line = json!({"path": one.path, "line": one.line, "rule": one.rule, "kind": one.kind, "what": one.what, "may_stay": one.may_stay});
            cli::out(&line.to_string());
        } else {
            let doubt = if one.may_stay {
                " It may have its reason."
            } else {
                ""
            };
            cli::out(&format!("{}{doubt}", one.line()));
        }
    }
}
