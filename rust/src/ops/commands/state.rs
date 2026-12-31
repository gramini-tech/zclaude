//! `cdeck mode`, `off` and `on` (Node's mode-commands.js and kill-switch.js).

use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::kill_switch;
use crate::model::settings::{self, PERMISSION_MODES};
use serde_json::{Value, json};

use super::{connect, home, text};

fn bool_at(value: &Value, field: &str) -> bool {
    value.get(field) == Some(&Value::Bool(true))
}

fn modes_hint() -> String {
    format!("One of: {}, next.", PERMISSION_MODES.join(", "))
}

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    match parsed.command.as_str() {
        "off" => off(parsed, env),
        "on" => on(parsed, env),
        _ => mode(parsed, env),
    }
}

/// `cdeck mode [claude|auto|edits|bypass|next]`: show the mode, set it, or
/// move to the next one (what the editor's button does).
fn mode(parsed: &Parsed, env: &Env) -> Outcome {
    if parsed.args.len() > 1 {
        return Err(CliError::usage("`cdeck mode` takes one mode.").with_hint(modes_hint()));
    }
    let wanted = parsed.arg(0);
    if let Some(wanted) = wanted
        && wanted != "next"
        && !PERMISSION_MODES.contains(&wanted)
    {
        return Err(CliError::usage(format!("\"{wanted}\" is not a mode.")).with_hint(modes_hint()));
    }
    let client = connect(env)?;
    let current = client.get("mode")?;
    // Bypass is the one mode that switches every check off for every new session. As
    // `router on` does for routing, it takes a yes: asked for on a terminal, `--yes` elsewhere.
    if let Some(wanted) = wanted
        && enters_bypass(text(&current, "mode"), wanted)
    {
        accept_bypass(parsed, cli::interactive())?;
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
            "  `cdeck mode <{}>` sets it; `cdeck mode next` cycles.",
            PERMISSION_MODES.join("|")
        ));
    }
    Ok(exit::OK)
}

/// Whether setting `wanted` (a mode, or `next`) from `current` switches bypass on.
fn enters_bypass(current: &str, wanted: &str) -> bool {
    let target = if wanted == "next" {
        settings::next_permission_mode(current)
    } else {
        wanted
    };
    target == "bypass" && current != "bypass"
}

/// Say what bypass means and take a yes before switching it on: asked on a terminal, `--yes` elsewhere.
fn accept_bypass(parsed: &Parsed, interactive: bool) -> Result<(), CliError> {
    cli::warn("Bypass permissions: new sessions run every action without asking, on every model.");
    if parsed.flag("yes") {
        return Ok(());
    }
    if !interactive {
        return Err(CliError::usage("The permission mode was not changed.")
            .with_hint("Pass --yes to switch bypass on having read the above."));
    }
    let answer = crate::ui::wizard::choose(
        "Switch bypass permissions on for every new session?",
        &[
            ("No, keep asking", "no"),
            ("Yes, nothing asks and nothing is checked", "yes"),
        ],
        "no",
    )?;
    if answer == "yes" {
        Ok(())
    } else {
        Err(CliError::new(
            cli::exit::INTERRUPTED,
            "The permission mode was left as it was.",
        ))
    }
}

/// `cdeck off`: every claude on the machine back on Claude Code's own default login.
fn off(parsed: &Parsed, env: &Env) -> Outcome {
    let done = connect(env)?.post("off?detail=1", &Value::Null)?;
    if parsed.flag("json") {
        let mut shown = done.clone();
        if let Some(fields) = shown.as_object_mut() {
            fields.remove("removed");
        }
        cli::print_json(&shown);
        return Ok(exit::OK);
    }
    let already = kill_switch::is_off(&home(env)?);
    if already {
        cli::info("cdeck is already off; every claude starts on your default login.");
    } else {
        cli::success(
            "cdeck is off. Every new claude, in a terminal or an editor, starts on your default login.",
        );
    }
    if !already && bool_at(&done, "routing") {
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
    if !already {
        cli::info("  Open editor sessions move to the default login at their next turn boundary.");
        cli::info("  `cdeck on` puts back what this turned off.");
    }
    Ok(exit::OK)
}

/// `cdeck on`: put back what `cdeck off` turned off.
fn on(parsed: &Parsed, env: &Env) -> Outcome {
    let done = connect(env)?.post("on", &Value::Null)?;
    if parsed.flag("json") {
        cli::print_json(&done);
        return Ok(exit::OK);
    }
    let Some(restored) = done.get("restored") else {
        cli::info("cdeck is not off.");
        return Ok(exit::OK);
    };
    let shims = bool_at(restored, "shims");
    let routing = bool_at(restored, "routing");
    cli::success(&format!(
        "cdeck is on again{}{}.",
        if shims {
            ": claude follows `cdeck use`"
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::cli::parse;

    #[test]
    fn a_mistyped_mode_is_refused_before_the_daemon_is_asked() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([
            ("HOME", dir.path().to_str().unwrap()),
            ("CDECK_HOME", dir.path().join("z").to_str().unwrap()),
        ]);
        let parsed = parse(&["mode".to_owned(), "yolo".to_owned()]).unwrap();
        let error = mode(&parsed, &env).unwrap_err();
        assert!(error.message.contains("is not a mode"), "{error:?}");
    }

    #[test]
    fn only_a_move_into_bypass_needs_a_yes() {
        for (current, wanted, asks) in [
            ("claude", "bypass", true),
            ("edits", "next", true),
            ("bypass", "bypass", false),
            ("bypass", "next", false),
            ("claude", "auto", false),
            ("auto", "next", false),
            ("edits", "claude", false),
        ] {
            assert_eq!(
                enters_bypass(current, wanted),
                asks,
                "{current} -> {wanted}"
            );
        }
    }

    #[test]
    fn bypass_without_a_terminal_needs_yes_and_with_it_goes_ahead() {
        let plain = parse(&["mode".to_owned(), "bypass".to_owned()]).unwrap();
        let error = accept_bypass(&plain, false).unwrap_err();
        assert!(error.hint.unwrap().contains("--yes"));
        let yes = parse(&["mode".to_owned(), "bypass".to_owned(), "--yes".to_owned()]).unwrap();
        assert!(accept_bypass(&yes, false).is_ok());
    }
}
