//! `cdeck setup` (the status of every part), `setup services [name]
//! [--remove] [--restart]` and `setup renewal [--remove] [--force]` (Node's
//! command-groups.js `setup` and renew-commands.js). Shims and the editor item
//! belong to other areas; their status lines come from their own endpoints.
//!
//! Installing or removing a service runs in this process, never through the
//! daemon: the daemon cannot reload or remove its own service from inside a call
//! it is answering, and the command must work while the daemon is down.

use crate::model::cli::{self, CliError, Outcome, Parsed, Stream, Style, paint};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::Value;

use crate::service::defs::{self, Def};
use crate::service::manager::SystemRun;
use crate::service::phone;
use crate::service::router_cmd::ask;
use crate::service::system::{self, Parts};
use crate::service::wsl;

/// How long the daemon may take to answer once its service has started it.
const STARTS: std::time::Duration = std::time::Duration::from_secs(15);
const PARTS: [&str; 4] = ["services", "renewal", "phone", "wsl"];

fn grey(text: &str) -> String {
    paint(text, Style::Grey, Stream::Stdout)
}

/// The `cdeck setup` commands this area owns.
pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let is_usb = parsed.arg(0) == Some("wsl") && parsed.arg(1) == Some("usb");
    if parsed.args.len() > if is_usb { 3 } else { 2 } {
        return Err(CliError::usage("`cdeck setup` takes one part at a time."));
    }
    match parsed.arg(0) {
        None => status(&home, env),
        Some("services") => services(&home, env, parsed),
        Some("renewal") => renewal(&home, env, parsed),
        Some("phone") => phone::run(&home, &SystemRun, parsed),
        Some("wsl") => wsl::run(&home, env, parsed),
        Some(other) => Err(
            CliError::usage(format!("`cdeck setup {other}` is not a part."))
                .with_hint(format!("One of: shims, editor, {}.", PARTS.join(", "))),
        ),
    }
}

fn service_state(service: &Value) -> String {
    let flag = |k: &str| service.get(k) == Some(&Value::Bool(true));
    let mut state = match (flag("installed"), flag("running"), flag("loaded")) {
        (false, ..) => "not installed".to_owned(),
        (true, true, _) => "running".to_owned(),
        (true, false, true) => "loaded, not running".to_owned(),
        (true, false, false) => "installed, not loaded".to_owned(),
    };
    if flag("installed") && !flag("current") {
        state.push_str(&grey(
            "  (file differs from this installation's; `cdeck setup services` rewrites it)",
        ));
    }
    state
}

/// An optional line from another area's status endpoint: its `installed` flag, when it has one.
fn other_area(home: &Home, env: &Env, name: &str, path: &str) -> Option<String> {
    let reply = ask(home, env, "GET", path, &[], &Value::Null).ok()?;
    let installed = reply.get("installed").and_then(Value::as_bool)?;
    Some(format!(
        "{name:<9}{}",
        if installed {
            "installed"
        } else {
            "not installed"
        }
    ))
}

/// How a phone reaches the deck, and how many are signed in.
fn phones(home: &Home, env: &Env) -> Option<String> {
    let is = ask(home, env, "GET", "devices", &[], &Value::Null).ok()?;
    let many = is.get("devices")?.as_array()?.len();
    let front = is.get("front").and_then(Value::as_str);
    Some(format!(
        "{:<9}{}, {many} signed in",
        "phone",
        front.unwrap_or("no https address")
    ))
}

fn status(home: &Home, env: &Env) -> Outcome {
    let all = ask(home, env, "GET", "setup", &[], &Value::Null)?;
    for (name, path) in [("shims", "setup/shims"), ("editor", "setup/editor")] {
        if let Some(line) = other_area(home, env, name, path) {
            cli::out(&format!("{line}  {}", grey(&format!("cdeck setup {name}"))));
        }
    }
    for service in all
        .get("services")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = service
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let hint = match name {
            "router" => "cdeck setup services",
            "wsl" => "cdeck setup wsl",
            other => &format!("cdeck setup services {other}"),
        };
        cli::out(&format!(
            "{:<9}{}  {}",
            name,
            service_state(service),
            grey(hint)
        ));
        if let Some(path) = service.get("path").and_then(Value::as_str) {
            cli::out(&format!("{:<9}{}", "", grey(path)));
        }
    }
    cli::out(&format!("{:<9}{}", "renewal", grey("cdeck setup renewal")));
    print_renewal(all.get("renewal").unwrap_or(&Value::Null));
    if let Some(line) = phones(home, env) {
        cli::out(&format!("{line}  {}", grey("cdeck setup phone")));
    }
    cli::info(
        "Routing is switched with `cdeck router on` and `off`; `cdeck router status` shows it.",
    );
    Ok(cli::exit::OK)
}

fn print_renewal(renewal: &Value) {
    let schedule = renewal.get("schedule").unwrap_or(&Value::Null);
    let installed = schedule.get("installed") == Some(&Value::Bool(true));
    let mechanism = schedule
        .get("mechanism")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let unloaded = if schedule.get("loaded") == Some(&Value::Bool(false)) {
        " (written, not loaded)"
    } else {
        ""
    };
    let width = 12;
    let label = |text: &str| grey(&format!("{text:<width$}"));
    cli::out(&format!(
        "{}{}",
        label("schedule"),
        if installed {
            format!("{mechanism}{unloaded}")
        } else {
            "not scheduled".to_owned()
        }
    ));
    if let Some(path) = schedule.get("path").and_then(Value::as_str) {
        cli::out(&format!("{}{path}", label("")));
    }
    cli::out(&format!(
        "{}{}",
        label("last run"),
        renewal
            .get("lastRun")
            .and_then(Value::as_str)
            .unwrap_or("never")
    ));
    for (name, entry) in renewal
        .get("results")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let state = entry
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let at = entry.get("at").and_then(Value::as_str).unwrap_or_default();
        cli::out(format!("{}{state} {}", label(name), grey(at)).trim_end());
    }
    for (name, entry) in renewal
        .get("quarantined")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let since = entry.get("at").and_then(Value::as_str).unwrap_or_default();
        cli::out(&format!(
            "{}needs signing in again {}",
            label(name),
            grey(&format!("since {since}"))
        ));
    }
    if let Some(rotates) = renewal.get("rotates").and_then(Value::as_bool) {
        cli::out(&format!(
            "{}{}",
            label("rotation"),
            if rotates {
                "your account rotates refresh tokens, so renewing keeps the lineage alive"
            } else {
                "your account keeps the same refresh token across renewals"
            }
        ));
    }
    for problem in renewal
        .get("problems")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        cli::warn(problem);
    }
}

// ----------------------------------------------------------------- services

fn services(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    let which: Vec<&Def> = match parsed.arg(1) {
        None => vec![&defs::ROUTER],
        Some("all") => defs::SERVICES.to_vec(),
        Some(name) => vec![defs::find(name).ok_or_else(|| {
            CliError::usage(format!("`{name}` is not a service.")).with_hint(format!(
                "One of: {}, all.",
                defs::SERVICES.map(|d| d.name).join(", ")
            ))
        })?],
    };
    let parts = Parts::new(home, env);
    let manager = parts.manager(&SystemRun);
    if parsed.flag("remove") {
        for def in which {
            if manager.uninstall(def) {
                cli::success(&format!("Removed the {} service.", def.name));
            } else {
                cli::info(&format!("The {} service was not installed.", def.name));
            }
        }
        return Ok(cli::exit::OK);
    }
    // `--restart`: a service left running (its file unchanged) is restarted onto the binary
    // installed now, as after an update put there by hand.
    let restart = parsed.flag("restart");
    for def in which {
        let result = system::install(home, env, def);
        if !result.installed {
            return Err(CliError::usage(format!(
                "Could not install the {} service with {}.",
                def.name, result.mechanism
            ))
            .with_hint(result.detail.unwrap_or_default()));
        }
        let at = result
            .path
            .map(|p| format!(" ({})", p.display()))
            .unwrap_or_default();
        let state = if !result.unchanged {
            "installed and started"
        } else if restart && manager.restart(def) {
            "installed and restarted onto the binary on disk"
        } else {
            "installed and left running"
        };
        cli::success(&format!(
            "The {} service is {state} with {}{at}.",
            def.name, result.mechanism
        ));
        // The next command is often one that asks it.
        if def == &defs::ROUTER && !system::answers_within(home, STARTS) {
            cli::warn(
                "It does not answer yet. `cdeck router status` says when it does, or names the log that says why not.",
            );
        }
        if let Some(detail) = result.detail {
            cli::warn(&detail);
        }
    }
    Ok(cli::exit::OK)
}

// ------------------------------------------------------------------ renewal

fn renewal(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    if parsed.flag("remove") {
        let removed = ask(home, env, "DELETE", "setup/renewal", &[], &Value::Null)?;
        let list: Vec<&str> = removed
            .get("removed")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if list.is_empty() {
            cli::info("Nothing was scheduled.");
        } else {
            cli::success(&format!("Removed: {}.", list.join(", ")));
        }
        return Ok(cli::exit::OK);
    }
    let done = ask(
        home,
        env,
        "POST",
        "setup/renewal",
        &[],
        &serde_json::json!({ "force": parsed.flag("force") }),
    )?;
    if done.get("skipped").and_then(Value::as_str) == Some("no-profiles") {
        cli::info("There are no Anthropic profiles to keep alive yet, so nothing was scheduled.");
        cli::info(
            "Run this again after `cdeck account add`, or pass --force to schedule it anyway.",
        );
        return Ok(cli::exit::OK);
    }
    if done.get("installed") == Some(&Value::Bool(true)) {
        let mechanism = done
            .get("mechanism")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let at = done
            .get("path")
            .and_then(Value::as_str)
            .map(|p| format!(" ({p})"))
            .unwrap_or_default();
        cli::success(&format!("Scheduled with {mechanism}{at}."));
        cli::info(&format!(
            "It runs {} and refreshes only what is about to expire.",
            defs::renew_cadence()
        ));
        return Ok(cli::exit::OK);
    }
    if let Some(manual) = done.get("manual").and_then(Value::as_str) {
        cli::info("On Windows, schedule it yourself with:");
        cli::out(manual);
        return Ok(cli::exit::OK);
    }
    Err(CliError::usage(format!(
        "Could not schedule the renewal with {}.",
        done.get("mechanism")
            .and_then(Value::as_str)
            .unwrap_or("the system")
    ))
    .with_hint(
        done.get("detail")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    ))
}
