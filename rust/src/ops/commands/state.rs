//! `zclaude mode`, `off` and `on` (Node's mode-commands.js and kill-switch.js).

use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::settings::PERMISSION_MODES;
use serde_json::{Value, json};

use super::{connect, text};

fn bool_at(value: &Value, field: &str) -> bool {
    value.get(field) == Some(&Value::Bool(true))
}

fn modes_hint() -> String {
    format!("One of: {}, next.", PERMISSION_MODES.join(", "))
}

/// `zclaude mode [claude|auto|edits|bypass|next]`: show the mode, set it, or
/// move to the next one (what the editor's button does).
pub fn mode(parsed: &Parsed, env: &Env) -> Outcome {
    if parsed.args.len() > 1 {
        return Err(CliError::usage("`zclaude mode` takes one mode.").with_hint(modes_hint()));
    }
    let client = connect(env)?;
    let current = client.get("mode")?;
    let wanted = parsed.arg(0);
    if let Some(wanted) = wanted
        && wanted != "next"
        && !PERMISSION_MODES.contains(&wanted)
    {
        return Err(CliError::usage(format!("\"{wanted}\" is not a mode.")).with_hint(modes_hint()));
    }
    let now = match wanted {
        Some(wanted) => client.put("mode", &json!({ "mode": wanted }))?,
        None => current.clone(),
    };
    if parsed.flag("json") {
        cli::print_json(&now);
        return Ok(exit::OK);
    }
    let said = format!(
        "Permission mode: {} ({}).",
        text(&now, "mode"),
        text(&now, "text")
    );
    if wanted.is_some() {
        cli::success(&said);
    } else {
        cli::info(&said);
    }
    if wanted.is_some() && text(&now, "mode") != text(&current, "mode") {
        cli::info(
            "  New sessions start in it; editor sessions move at their next turn. Open terminal sessions keep theirs.",
        );
    }
    if wanted.is_none() {
        cli::info(&format!(
            "  `zclaude mode <{}>` sets it; `zclaude mode next` cycles.",
            PERMISSION_MODES.join("|")
        ));
    }
    Ok(exit::OK)
}

/// `zclaude off`: every claude on the machine back on Claude Code's own default login.
pub fn off(parsed: &Parsed, env: &Env) -> Outcome {
    let done = connect(env)?.post("off?detail=1", &Value::Null)?;
    if parsed.flag("json") {
        let mut shown = done.clone();
        if let Some(fields) = shown.as_object_mut() {
            fields.remove("removed");
        }
        cli::print_json(&shown);
        return Ok(exit::OK);
    }
    cli::success(
        "zclaude is off. Every new claude, in a terminal or an editor, starts on your default login.",
    );
    if bool_at(&done, "routing") {
        cli::info("  Routing is off; the router finishes the sessions still on it and then stops.");
    }
    for path in done
        .get("removed")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        cli::info(&format!("  Took the PATH line out of {path}."));
    }
    cli::info("  Open editor sessions move to the default login at their next turn boundary.");
    cli::info("  `zclaude on` puts back what this turned off.");
    Ok(exit::OK)
}

/// `zclaude on`: put back what `zclaude off` turned off.
pub fn on(parsed: &Parsed, env: &Env) -> Outcome {
    let done = connect(env)?.post("on", &Value::Null)?;
    if parsed.flag("json") {
        cli::print_json(&done);
        return Ok(exit::OK);
    }
    let Some(restored) = done.get("restored") else {
        cli::info("zclaude is not off.");
        return Ok(exit::OK);
    };
    let shims = bool_at(restored, "shims");
    let routing = bool_at(restored, "routing");
    cli::success(&format!(
        "zclaude is on again{}{}.",
        if shims {
            ": claude follows `zclaude use`"
        } else {
            ""
        },
        if routing { ", routed" } else { "" }
    ));
    if shims {
        cli::info("  Open a new terminal to pick up the PATH line.");
    }
    Ok(exit::OK)
}
