//! `cdeck sync`: sign in with Google, join the vault, and keep this machine's profiles in step
//! with every other machine in it.
//!
//! | command | does |
//! |---|---|
//! | `sync on` | sign in (browser); the first machine sets a recovery passphrase, every other one is approved |
//! | `sync approve [m]` | let a machine that asked to join have the vault key |
//! | `sync deny <m>` | refuse a machine's request |
//! | `sync status` | off, signed out, or on as whom; this machine; the last round |
//! | `sync now` | one round now |
//! | `sync off` | stop syncing here; `--forget` also deletes this machine's journal from the vault, `--erase` the whole vault |
//! | `sync login <m>` | sign machine m's Claude accounts in from this browser |
//! | `sync watch`, `sync keys` | what the background jobs run |
//!
//! State changes go through the daemon's API; where the daemon is not running the same functions
//! run here (sync is among the commands that must work while the daemon is down). The legacy
//! `cdeck api sync-on|sync-login` the extension speaks arrive as `api` with the editor flag.

use crate::model::api::{Client, Reply};
use crate::model::cli::{
    CliError, Outcome, Parsed, Stream, Style, exit, info, interactive, out, paint, print_json,
    success, warn,
};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

use crate::sync::crypto::show_code;
use crate::sync::error::SyncError;
use crate::sync::watch::SIGNED_OUT_MESSAGE;

/// How long `sync now` waits for its round: another one may be running, and goes first.
const ROUND_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

const SUBCOMMANDS: [&str; 10] = [
    "on", "add", "status", "now", "off", "login", "watch", "keys", "approve", "deny",
];

impl From<SyncError> for CliError {
    fn from(error: SyncError) -> Self {
        let message = error.to_string();
        match error {
            SyncError::Cancelled => Self::new(exit::INTERRUPTED, message),
            SyncError::Off => Self::usage(message).with_hint("`cdeck sync on` turns it on."),
            SyncError::SignedOut(_) | SyncError::Local(_) | SyncError::Busy => Self::usage(message),
            SyncError::Unreachable(_) | SyncError::Drive(_) => Self::new(exit::NETWORK, message),
            SyncError::Api(inner) => Self::from(inner),
            _ => Self::internal(message),
        }
    }
}

/// The subcommand, its names and whether it speaks the editor's channel.
struct Words<'a> {
    sub: &'a str,
    names: Vec<String>,
    editor: bool,
}

fn words(parsed: &Parsed) -> Result<Words<'_>, CliError> {
    if parsed.command == "api" {
        let verb = parsed.arg(0).unwrap_or_default();
        let names: Vec<String> = parsed.args.iter().skip(1).cloned().collect();
        return match verb {
            "sync-on" => Ok(Words {
                sub: "on",
                names,
                editor: true,
            }),
            "sync-login" => Ok(Words {
                sub: "login",
                names,
                editor: true,
            }),
            other => Err(CliError::usage(format!(
                "`cdeck api {other}` is not a sync verb."
            ))),
        };
    }
    let sub = parsed.arg(0).unwrap_or("status");
    if !SUBCOMMANDS.contains(&sub) {
        return Err(
            CliError::usage(format!("`cdeck sync {sub}` is not a command."))
                .with_hint(format!("One of: {}.", SUBCOMMANDS.join(", "))),
        );
    }
    Ok(Words {
        sub,
        names: parsed.args.iter().skip(1).cloned().collect(),
        editor: parsed.flag("editor"),
    })
}

/// The `cdeck sync` command (and the legacy editor verbs).
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let words = words(parsed)?;
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    match words.sub {
        "status" => status(&home, parsed.flag("json")),
        "now" => now(&home, env),
        "off" => off(&home, env, parsed),
        "approve" => approve(
            &home,
            env,
            words.names.first().map(String::as_str),
            parsed.flag("yes"),
        ),
        "deny" => deny(&home, env, words.names.first().map(String::as_str)),
        "on" => crate::sync::on::command(
            &home,
            env,
            parsed.value("callbackPort"),
            parsed.flag("noBrowser") || parsed.flag("paste"),
            words.editor,
        ),
        "login" => crate::sync::login_cmd::command(
            &home,
            env,
            &words.names,
            parsed.flag("replace"),
            words.editor,
        ),
        "add" => crate::sync::add::command(&home, env, &words.names, parsed.flag("noLogin")),
        "watch" => watch(&home, env),
        _ => keys(&home, env),
    }
}

/// A call to the daemon, or `local` when it is not running.
fn via(
    home: &Home,
    remote: impl FnOnce(Client) -> Reply,
    local: impl FnOnce() -> Result<Value, SyncError>,
) -> Result<Value, CliError> {
    match Client::connect(home) {
        Ok(client) => remote(client).map_err(CliError::from),
        Err(_) => local().map_err(CliError::from),
    }
}

fn status(home: &Home, as_json: bool) -> Outcome {
    let summary = via(home, |c| c.get("sync"), || crate::sync::ops::status(home))?;
    if as_json {
        print_json(&summary);
        return Ok(exit::OK);
    }
    print_view(&summary);
    Ok(exit::OK)
}

fn grey(text: &str) -> String {
    paint(text, Style::Grey, Stream::Stdout)
}

/// `sync status` as a view: off, signed out or on as whom, this machine, the last round, and who waits to join.
fn print_view(summary: &Value) {
    let text = |p: &str| summary.pointer(p).and_then(Value::as_str);
    let on = summary.get("enabled").and_then(Value::as_bool) == Some(true);
    let state = text("/state").unwrap_or("off");
    let title = if on {
        format!("Sync on · {}", text("/email").unwrap_or_default())
    } else if state == "signed_out" {
        "Sync signed out".to_owned()
    } else {
        "Sync off".to_owned()
    };
    out(&paint(&title, Style::Bold, Stream::Stdout));
    if on {
        let id = text("/machine/id").unwrap_or_default();
        out(&format!(
            "  machine  {} {}",
            text("/machine/label").unwrap_or_default(),
            grey(id.get(..8).unwrap_or(id))
        ));
    }
    if let Some(last) = text("/lastSync") {
        let keys = summary.get("keys").and_then(Value::as_u64).unwrap_or(0);
        out(&format!(
            "  last     {last} {}",
            grey(&format!("· {keys} items in step"))
        ));
    }
    for one in summary
        .get("pending")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let get = |n: &str| one.get(n).and_then(Value::as_str).unwrap_or_default();
        out(&format!(
            "  joining  {} {}  -> cdeck sync approve {}",
            get("label"),
            grey(&format!("code {}", show_code(get("code")))),
            get("machine")
        ));
    }
    for one in summary
        .get("conflicts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let get = |n: &str| one.get(n).and_then(Value::as_str).unwrap_or_default();
        out(&format!(
            "  conflict  {}  {}  ({} kept as the file)",
            get("path"),
            grey(get("file")),
            get("kept")
        ));
    }
    let last_error = text("/lastError");
    if state == "signed_out" {
        out(&format!("  ! {}", last_error.unwrap_or(SIGNED_OUT_MESSAGE)));
    }
    if state == "waiting" {
        out(&last_error.map_or_else(
            || "  the last round did not finish; it tries again after a pause".to_owned(),
            |why| format!("  ! the last round failed: {why}; it tries again after a pause"),
        ));
    }
    out(&grey(if on {
        "Sync now: `cdeck sync now` · stop: `cdeck sync off`"
    } else if state == "signed_out" {
        "Sign in again: `cdeck sync on`"
    } else {
        "Turn it on: `cdeck sync on` (sign in with Google; the first machine sets a recovery passphrase)"
    }));
}

/// What a round did, as the terminal says it.
pub fn report_round(result: &Value) {
    let list = |name: &str| {
        result
            .get(name)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    for line in list("applied") {
        info(&format!("  {}", line.as_str().unwrap_or_default()));
    }
    let pushed = list("pushed").len();
    if pushed > 0 {
        info(&format!(
            "  sent {pushed} change{} from this machine",
            if pushed == 1 { "" } else { "s" }
        ));
    }
    for key in list("conflicts") {
        warn(&format!(
            "  {} changed here and on another machine; this machine's change was kept",
            key.as_str().unwrap_or_default()
        ));
    }
    let names: Vec<_> = list("machines")
        .iter()
        .map(|name| name.as_str().unwrap_or_default().to_owned())
        .collect();
    success(&if names.is_empty() {
        "In step; no other machine has joined this vault yet.".to_owned()
    } else {
        format!("In step with {}.", names.join(", "))
    });
}

fn now(home: &Home, env: &Env) -> Outcome {
    let result = via(
        home,
        |c| c.with_timeout(ROUND_WAIT).post("sync/now", &json!({})),
        || crate::sync::ops::now(home, env).map(|o| crate::sync::api::outcome_value(&o)),
    )?;
    report_round(&result);
    Ok(exit::OK)
}

fn off(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    let (erase, forget) = (parsed.flag("erase"), parsed.flag("forget"));
    let mut yes = parsed.flag("yes");
    if erase && !yes {
        if !interactive() {
            return Err(CliError::usage(
                "Erasing the vault for every machine needs --yes.",
            ));
        }
        let question = "Delete the vault from Drive? Every machine stops syncing, and profiles stay as they are on each.";
        let answer =
            crate::ui::wizard::choose(question, &[("Delete it", "yes"), ("Keep it", "no")], "no")?;
        if answer != "yes" {
            return Ok(exit::OK);
        }
        yes = true;
    }
    let body = json!({ "erase": erase, "forget": forget, "yes": yes });
    let result = via(
        home,
        |c| c.post("sync/off", &body),
        || {
            let options = crate::sync::ops::OffOptions { erase, forget, yes };
            crate::sync::ops::off(home, env, options).map(|left| {
                json!({ "erased": left.erased, "journalDeleted": left.journal_deleted, "warnings": left.warnings })
            })
        },
    )?;
    for warning in result
        .get("warnings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        warn(warning.as_str().unwrap_or_default());
    }
    if result.get("erased").and_then(Value::as_bool) == Some(true) {
        info("The vault was deleted from Drive.");
    }
    if result.get("journalDeleted").and_then(Value::as_bool) == Some(true) {
        info("This machine's journal was deleted from the vault.");
    }
    success("Sync is off on this machine; its profiles stay as they are.");
    Ok(exit::OK)
}

fn approve(home: &Home, env: &Env, wanted: Option<&str>, yes: bool) -> Outcome {
    let listed = via(
        home,
        |c| c.get("sync/requests"),
        || {
            crate::sync::ops::requests(home, env)
                .map(|r| Value::Array(r.iter().map(request_json).collect()))
        },
    )?;
    let waiting = listed.as_array().cloned().unwrap_or_default();
    let text = |one: &Value, n: &str| {
        one.get(n)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let request = match wanted {
        Some(name) => waiting
            .iter()
            .find(|one| text(one, "machine") == name || text(one, "label") == name),
        None => waiting.first(),
    };
    let Some(request) = request else {
        info(&wanted.map_or_else(
            || "No machine is asking to join.".to_owned(),
            |w| format!("No request from {w} is waiting."),
        ));
        return Ok(exit::OK);
    };
    if wanted.is_none() && waiting.len() > 1 {
        let names: Vec<String> = waiting
            .iter()
            .map(|one| format!("{} ({})", text(one, "label"), show_code(&text(one, "code"))))
            .collect();
        warn(&format!(
            "{} machines are asking: {}. Name the one to approve.",
            waiting.len(),
            names.join(", ")
        ));
        return Ok(exit::USAGE);
    }
    let (label, code) = (text(request, "label"), show_code(&text(request, "code")));
    if !yes {
        if !interactive() {
            return Err(CliError::usage(
                "Approving needs a terminal to confirm the code, or --yes.",
            ));
        }
        let yes = format!("Yes, it shows {code}");
        let answer = crate::ui::wizard::choose(
            &format!("Let \"{label}\" sync your profiles? Its screen must show {code}."),
            &[(yes.as_str(), "yes"), ("No", "no")],
            "no",
        )?;
        if answer != "yes" {
            return Ok(exit::OK);
        }
    }
    let body = json!({ "name": text(request, "machine"), "requestId": text(request, "requestId") });
    let answer = via(
        home,
        |c| c.post("sync/approve", &body),
        || {
            crate::sync::ops::approve_request(
                home,
                env,
                Some(&text(request, "machine")),
                Some(&text(request, "requestId")),
            )
            .map(|a| approved_json(&a))
        },
    )?;
    match answer.get("result").and_then(Value::as_str) {
        Some("granted") => success(&format!(
            "{label} is approved; it syncs within a few seconds."
        )),
        Some("already") => warn(&format!("{label} was already approved.")),
        Some("changed") => warn(&format!(
            "{label} asked again with another key; run `cdeck sync status` and compare the new code."
        )),
        Some("expired") => warn(&format!(
            "{label}'s request ran out of time (15 minutes); it can ask again."
        )),
        _ => warn(&format!(
            "{label}'s request is gone: it was refused, or it ran out of time."
        )),
    }
    Ok(exit::OK)
}

fn request_json(request: &crate::sync::devices::Pending) -> Value {
    json!({
        "machine": request.machine, "label": request.label, "code": request.code,
        "at": request.at, "requestId": request.request_id,
    })
}

fn approved_json(approved: &crate::sync::ops::Approved) -> Value {
    use crate::sync::devices::Approval;
    use crate::sync::ops::Approved;
    match approved {
        Approved::Done(answer, _) => json!({
            "result": match answer {
                Approval::Granted => "granted",
                Approval::Already => "already",
                Approval::Gone => "gone",
                Approval::Changed => "changed",
                Approval::Expired => "expired",
            }
        }),
        Approved::Nobody => json!({ "result": "nobody" }),
        Approved::Several(_) => json!({ "result": "several" }),
    }
}

fn deny(home: &Home, env: &Env, machine: Option<&str>) -> Outcome {
    let Some(machine) = machine else {
        return Err(CliError::usage("Which machine?").with_hint("cdeck sync deny <machine>"));
    };
    let result = via(
        home,
        |c| c.post("sync/deny", &json!({ "name": machine })),
        || {
            crate::sync::ops::deny_request(home, env, machine)
                .map(|removed| json!({ "removed": removed }))
        },
    )?;
    info(
        &if result.get("removed").and_then(Value::as_bool) == Some(true) {
            format!("{machine}'s request was refused.")
        } else {
            format!("No request from {machine} is waiting.")
        },
    );
    Ok(exit::OK)
}

/// `sync watch`: what the background job runs. It ends (exit 0) when sync is turned off, so the
/// service manager leaves it down until `sync on` starts it again.
fn watch(home: &Home, env: &Env) -> Outcome {
    crate::sync::run::run_watch(home, env).map_err(CliError::from)?;
    Ok(exit::OK)
}

/// `sync keys`: what the keys agent's job runs: in the desktop session, where the Keychain
/// answers, it serves sync's secrets to commands in an SSH session until a minute passes idle.
fn keys(home: &Home, env: &Env) -> Outcome {
    crate::sync::keys_agent::run_keys_agent(home, env)?;
    Ok(exit::OK)
}
