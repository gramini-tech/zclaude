//! `zclaude router on|off|status|log|open|route|models|config` (Node's
//! router-commands.js) from the daemon's API. In Rust the daemon runs for as
//! long as zclaude is on and `router on|off` switches routing (the route
//! table's `enabled`), so nothing here starts or stops a process; `router on`
//! only makes sure the daemon is there to switch. Reads fall back to the same
//! handlers run in this process when the daemon is down.

use std::io::{BufRead as _, Write as _};

use crate::model::api::{ApiError, Call, Client, Ctx, Reply};
use crate::model::cli::{self, CliError, Outcome, Parsed, Stream, Style, paint};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::router_state::RouterState;
use serde_json::{Value, json};

use crate::model::view::{self, Row};
use crate::service::api::{DAEMON_WAIT, api};
use crate::service::models::{Catalogue, Model, Source, resolve_model};
use crate::service::routing::{self, TERMS_URL};

const SUBCOMMANDS: [&str; 8] = [
    "status", "on", "off", "route", "models", "log", "open", "config",
];

fn grey(text: &str) -> String {
    paint(text, Style::Grey, Stream::Stdout)
}

fn home_of(env: &Env) -> Result<Home, CliError> {
    Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))
}

/// One call, to the daemon when it answers, else the same handler run here.
pub fn ask(
    home: &Home,
    env: &Env,
    method: &str,
    path: &str,
    query: &[(&str, &str)],
    body: &Value,
) -> Reply {
    if let Ok(client) = Client::connect(home) {
        let suffix = if query.is_empty() {
            String::new()
        } else {
            format!(
                "?{}",
                query
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("&")
            )
        };
        return client.call(
            method,
            &format!("{path}{suffix}"),
            (!body.is_null()).then_some(body),
        );
    }
    let mut call = Call::new(method, path, body.clone());
    call.query = query
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let ctx = Ctx {
        home,
        env,
        emit: &|_| {},
    };
    api(&ctx, &call).unwrap_or_else(|| Err(ApiError::not_found(format!("no such call: {path}"))))
}

/// The `zclaude router ...` commands (`serve` and `snapshot` are the binary's own).
pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let home = home_of(env)?;
    let sub = parsed.arg(0).unwrap_or("status");
    match sub {
        "status" => status(&home, env, parsed),
        "on" => on(&home, env, parsed),
        "off" => off(&home, env),
        "route" => route(&home, env, parsed),
        "models" => models(&home, env, parsed),
        "log" => crate::service::router_log::run(&home, env, parsed),
        "open" => open(&home, parsed),
        "config" => config(&home, env, parsed),
        other => Err(
            CliError::usage(format!("`zclaude router {other}` is not a command."))
                .with_hint(format!("One of: {}.", SUBCOMMANDS.join(", "))),
        ),
    }
}

// ------------------------------------------------------------------- status

fn ago(at: u64, now: u64) -> String {
    let seconds = now.saturating_sub(at) / 1000;
    if seconds < 90 {
        format!("{seconds} s ago")
    } else {
        format!("{} min ago", (seconds + 30) / 60)
    }
}

/// The accounts and alternates answering now, one line each.
fn serving_lines(serving: &Value, now: u64) -> Vec<String> {
    let mut lines = Vec::new();
    let text = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    for one in serving
        .get("accounts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let session = one.get("session").and_then(Value::as_str);
        let account = text(one, "account");
        let moved = session.is_some_and(|s| s != account);
        let whose = session.map_or_else(|| "sessions".to_owned(), |s| format!("{s}'s sessions"));
        let place = match (moved, session) {
            (true, Some(s)) => format!("on {account} (moved off {s})"),
            _ => format!("on {account}"),
        };
        let at = one.get("at").and_then(Value::as_u64).unwrap_or(0);
        lines.push(format!(
            "{whose} {place}, {} {}",
            text(one, "klass"),
            ago(at, now)
        ));
    }
    for one in serving
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let at = one.get("at").and_then(Value::as_u64).unwrap_or(0);
        let model = one.get("model").and_then(Value::as_str).unwrap_or("?");
        lines.push(format!(
            "{} work on {}{}, {}",
            text(one, "klass"),
            text(one, "via"),
            grey(&format!(" ({model})")),
            ago(at, now)
        ));
    }
    if lines.is_empty() {
        let minutes = serving.get("windowMs").and_then(Value::as_u64).unwrap_or(0) / 60_000;
        lines.push(grey(&format!("nothing answered in the last {minutes} min")));
    }
    lines
}

fn helper_rows(status: &Value) -> Vec<Row> {
    let helpers = status
        .get("alternates")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if helpers.is_empty() {
        return vec![Row::new(
            "helper",
            grey("none yet"),
            Some("zclaude account add <name> --provider vllm --url <url>"),
        )];
    }
    helpers
        .iter()
        .map(|one| {
            let down = if one.get("up") == Some(&Value::Bool(false)) {
                format!("  {}", paint("unreachable", Style::Red, Stream::Stdout))
            } else {
                String::new()
            };
            let name = one.get("name").and_then(Value::as_str).unwrap_or_default();
            let detail = one
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Row::new("helper", format!("{name}  {}{down}", grey(detail)), None)
        })
        .collect()
}

/// The order the daemon routes by now (`api/state`'s `ranking`); `None` when it is not running.
fn live_ranking(home: &Home) -> Option<Value> {
    let state = Client::connect(home)
        .ok()?
        .call("GET", "state", None)
        .ok()?;
    state.get("ranking").filter(|r| !r.is_null()).cloned()
}

/// A local clock time: `14:20` today or tomorrow, `Tue 14:20` further out.
fn clock(at_ms: u64, now_ms: u64) -> String {
    let Some(at) = i64::try_from(at_ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
    else {
        return String::new();
    };
    let format = if at_ms.saturating_sub(now_ms) < 86_400_000 {
        "%H:%M"
    } else {
        "%a %H:%M"
    };
    at.with_timezone(&chrono::Local).format(format).to_string()
}

/// The ranking as lines: classes in the same order share one, each account with the time
/// its perishable room must start being spent; then who sits out, and the next re-rank.
#[must_use]
pub fn ranking_lines(ranking: &Value, now_ms: u64) -> Vec<String> {
    let mut lines: Vec<(String, Vec<String>)> = Vec::new();
    for class in ["fable", "opus", "sonnet", "haiku"] {
        let accounts: Vec<String> = ranking
            .pointer(&format!("/classes/{class}"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let name = row.get("name").and_then(Value::as_str)?;
                Some(match row.get("deadline").and_then(Value::as_u64) {
                    Some(at) => format!(
                        "{name} {}",
                        grey(&format!("(spend by {})", clock(at, now_ms)))
                    ),
                    None => name.to_owned(),
                })
            })
            .collect();
        let order = if accounts.is_empty() {
            grey("no account has room")
        } else {
            accounts.join(&format!(" {} ", grey("then")))
        };
        match lines.iter_mut().find(|(o, _)| *o == order) {
            Some((_, classes)) => classes.push(class.to_owned()),
            None => lines.push((order, vec![class.to_owned()])),
        }
    }
    let mut out: Vec<String> = lines
        .into_iter()
        .map(|(order, classes)| format!("{} {} {order}", classes.join(", "), grey("→")))
        .collect();
    for sitting in ranking
        .get("sittingOut")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = sitting.get("name").and_then(Value::as_str).unwrap_or("?");
        let until = sitting.get("until").and_then(Value::as_u64).unwrap_or(0);
        let why = sitting.get("why").and_then(Value::as_str).unwrap_or("");
        out.push(format!(
            "{name} sits out until {} {}",
            clock(until, now_ms),
            grey(&format!("({why})"))
        ));
    }
    if let Some(at) = ranking.get("nextEvent").and_then(Value::as_u64) {
        out.push(grey(&format!(
            "re-ranks at {} (a reset, an expiry or a penalty's end)",
            clock(at, now_ms)
        )));
    }
    out
}

fn moves_rows(status: &Value) -> Vec<Row> {
    let Some(last) = status.pointer("/moves/last").filter(|l| !l.is_null()) else {
        return Vec::new();
    };
    let at = last.get("at").and_then(Value::as_i64).unwrap_or(0);
    let when = chrono::DateTime::from_timestamp_millis(at)
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default();
    let code = last.get("status").and_then(Value::as_u64).unwrap_or(0);
    let ok = (200..300).contains(&code);
    let result = if ok {
        "worked".to_owned()
    } else {
        paint(&format!("failed ({code})"), Style::Red, Stream::Stdout)
    };
    let worked = status
        .pointer("/moves/worked")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let failed = status
        .pointer("/moves/failed")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let tally = if failed > 0 {
        format!(
            "{worked} worked, {}",
            paint(&format!("{failed} failed"), Style::Red, Stream::Stdout)
        )
    } else {
        format!("{worked} worked")
    };
    let session = last
        .get("session")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let account = last
        .get("account")
        .and_then(Value::as_str)
        .unwrap_or_default();
    vec![Row::new(
        "cross-org",
        format!(
            "{tally} {} {result}",
            grey(&format!("· last {when}: {session} → {account}"))
        ),
        None,
    )]
}

fn process_row(status: &Value) -> Row {
    let Some(running) = status.get("running").filter(|r| !r.is_null()) else {
        return Row::new(
            "process",
            grey("not running; `zclaude setup services` installs and starts it"),
            None,
        );
    };
    let port = running.get("port").and_then(Value::as_u64).unwrap_or(0);
    if running.get("live") == Some(&Value::Bool(true)) {
        let pid = running.get("pid").and_then(Value::as_u64).unwrap_or(0);
        let served = running
            .pointer("/health/served")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return Row::new(
            "process",
            format!(
                "http://127.0.0.1:{port} {}",
                grey(&format!("· pid {pid} · {served} served"))
            ),
            None,
        );
    }
    Row::new(
        "process",
        paint(
            &format!("recorded at http://127.0.0.1:{port} but not answering"),
            Style::Red,
            Stream::Stdout,
        ),
        None,
    )
}

fn status(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    let mut status = ask(home, env, "GET", "router", &[], &Value::Null)?;
    let ranking = live_ranking(home);
    if let (Some(fields), Some(ranking)) = (status.as_object_mut(), &ranking) {
        fields.insert("ranking".into(), ranking.clone());
    }
    if parsed.flag("json") {
        cli::print_json(&status);
        return Ok(cli::exit::OK);
    }
    let on = status.get("enabled") == Some(&Value::Bool(true));
    let anthropic = status
        .get("anthropic")
        .and_then(Value::as_str)
        .unwrap_or("sticky");
    let mode = if anthropic == "balanced" {
        "every request on the account whose room runs out first"
    } else {
        "each session keeps its own login until its account is full"
    };
    let mut rows = vec![if on {
        Row::new("mode", mode, Some("zclaude router off"))
    } else {
        Row::new(
            "mode",
            grey("sessions go straight to Anthropic"),
            Some("zclaude router on"),
        )
    }];
    rows.extend(helper_rows(&status));
    let now = crate::model::time::now_ms().unsigned_abs();
    for (i, line) in serving_lines(status.get("serving").unwrap_or(&Value::Null), now)
        .into_iter()
        .enumerate()
    {
        rows.push(Row::new(if i == 0 { "lately" } else { "" }, line, None));
    }
    rows.extend(moves_rows(&status));
    if let Some(ranking) = &ranking {
        let now = crate::model::time::now_ms().unsigned_abs();
        for (i, line) in ranking_lines(ranking, now).into_iter().enumerate() {
            rows.push(Row::new(if i == 0 { "order" } else { "" }, line, None));
        }
    }
    let routes = status.get("routes").cloned().unwrap_or(Value::Null);
    for (i, (chain, classes)) in routing::chains(&routes).into_iter().enumerate() {
        rows.push(Row::new(
            if i == 0 { "routes" } else { "" },
            format!("{} {} {chain}", classes.join(", "), grey("→")),
            None,
        ));
    }
    rows.push(process_row(&status));
    let path = status
        .pointer("/config/path")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let defaults = if status.pointer("/config/exists") == Some(&Value::Bool(true)) {
        String::new()
    } else {
        grey(" (defaults)")
    };
    rows.push(Row::new(
        "table",
        format!("{path}{defaults}"),
        Some("zclaude router config"),
    ));
    let mut notes: Vec<String> = status
        .pointer("/config/warnings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|w| w.as_str().map(str::to_owned))
        .collect();
    for class in crate::model::route_table::ROUTE_CLASSES {
        if let Some(detail) = routes
            .pointer(&format!("/{class}/detail"))
            .and_then(Value::as_str)
        {
            notes.push(format!("{class}: {detail}"));
        }
    }
    let title = if on {
        format!("Router on · {anthropic}")
    } else {
        "Router off".to_owned()
    };
    let hint = format!(
        "Log: `zclaude router log --summary` · page: `zclaude router open` · requests pass through a local proxy ({TERMS_URL})"
    );
    view::print(Some(&title), &rows, &notes, Some(&hint));
    Ok(cli::exit::OK)
}

// ----------------------------------------------------------------- on / off

/// A yes from a terminal, defaulting to no.
fn confirm(question: &str) -> bool {
    let _ = write!(std::io::stderr(), "{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).is_ok()
        && matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
}

/// Say what routing risks and take a yes before turning it on. A terminal is
/// asked, defaulting to no; a script has to pass `--yes`, which is the record
/// that somebody read this.
fn accept_risk(parsed: &Parsed, balanced: bool) -> Result<(), CliError> {
    let lines = routing::risk(balanced);
    let mut shown = lines.iter();
    if let Some(first) = shown.next() {
        cli::warn(first);
    }
    for line in shown {
        cli::info(&format!("  {line}"));
    }
    if parsed.flag("yes") {
        return Ok(());
    }
    if !cli::interactive() {
        return Err(CliError::usage("Routing was not turned on.")
            .with_hint("Pass --yes to turn it on having read the above."));
    }
    if confirm("Turn routing on for your Anthropic accounts anyway?") {
        Ok(())
    } else {
        Err(CliError::new(
            cli::exit::INTERRUPTED,
            "Routing was left off.",
        ))
    }
}

fn on(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    let balanced = parsed.flag("balanced");
    accept_risk(parsed, balanced)?;
    if !crate::service::system::ensure_daemon(home, env, DAEMON_WAIT) {
        cli::warn(
            "The daemon is not answering yet (`zclaude setup services` installs it); the table was written and it applies when the daemon starts.",
        );
    }
    ask(
        home,
        env,
        "POST",
        "router/on",
        &[],
        &json!({ "balanced": balanced }),
    )?;
    cli::success(if balanced {
        "Routing is on, balanced: the main agent goes to whichever of your accounts has the most room, and each conversation stays where its cache is."
    } else {
        "Routing is on, sticky: each session stays on its own account, and sonnet- and haiku-class work goes to your alternates first."
    });
    cli::info("New sessions use it; open editor sessions move over at their next turn boundary.");
    cli::info(
        "`zclaude router status` shows the alternates; `zclaude account add <name> --provider vllm` adds a server of your own.",
    );
    Ok(cli::exit::OK)
}

fn off(home: &Home, env: &Env) -> Outcome {
    ask(home, env, "POST", "router/off", &[], &Value::Null)?;
    cli::success(
        "Routing is off. New sessions start without the router; open editor sessions move over at their next turn boundary.",
    );
    if RouterState::read(home).is_some() {
        cli::info(
            "The daemon keeps running: it serves the console and the API, and sessions still pointed at it keep working. `zclaude router on` turns routing back on.",
        );
    }
    Ok(cli::exit::OK)
}

// -------------------------------------------------------------------- route

fn route(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    let rest = parsed.shifted();
    let Some(class) = rest.arg(0) else {
        return Err(CliError::usage("Which class of model?").with_hint(format!(
            "zclaude router route sonnet glm   (of: {})",
            crate::model::route_table::ROUTE_CLASSES.join(", ")
        )));
    };
    let names: Vec<&str> = rest.args.iter().skip(1).map(String::as_str).collect();
    if names.is_empty() {
        let status = ask(home, env, "GET", "router", &[], &Value::Null)?;
        let chain = status
            .pointer(&format!("/routes/{class}/to"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(&grey(" then "))
            })
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| grey("nowhere"));
        cli::out(&format!("{class} {} {chain}", grey("→")));
        return Ok(cli::exit::OK);
    }
    ask(
        home,
        env,
        "PUT",
        "router/routes",
        &[],
        &json!({ "class": class, "to": names }),
    )?;
    cli::success(&format!("{class} now goes to {}.", names.join(", then ")));
    if let [only] = names.as_slice() {
        cli::info(&format!(
            "That pins {class}: when {only} is spent, those requests wait and then fail rather than move."
        ));
    }
    if parsed.flag("json") {
        cli::print_json(&json!({ "klass": class, "to": names }));
    }
    Ok(cli::exit::OK)
}

// ------------------------------------------------------------------- models

fn catalogue_from(value: &Value, provider: &'static str) -> Catalogue {
    let models = value
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| {
            Some(Model {
                id: m.get("id")?.as_str()?.to_owned(),
                label: m
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                context_window: None,
                max_output: None,
                released_at: None,
                fast: m.get("fast") == Some(&Value::Bool(true)),
            })
        })
        .collect();
    Catalogue {
        provider,
        models,
        source: Source::Live,
        fetched_at: 0.0,
        detail: None,
    }
}

fn models(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    let force = if parsed.flag("force") { "1" } else { "0" };
    let all = ask(
        home,
        env,
        "GET",
        "router/models",
        &[("force", force)],
        &Value::Null,
    )?;
    if parsed.flag("json") {
        cli::print_json(&all);
        return Ok(cli::exit::OK);
    }
    for (provider, catalogue) in all.as_object().into_iter().flatten() {
        let source = catalogue
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("fallback");
        let list = catalogue
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let note = match catalogue.get("detail").and_then(Value::as_str) {
            Some(detail) => format!("{source}: {detail}"),
            None => source.to_owned(),
        };
        cli::out(&format!(
            "{provider} {}",
            grey(&format!("({note}, {} models)", list.len()))
        ));
        for model in list.iter().take(8) {
            let fast = if model.get("fast") == Some(&Value::Bool(true)) {
                grey("  fast")
            } else {
                String::new()
            };
            cli::out(&format!(
                "  {}{fast}",
                model.get("id").and_then(Value::as_str).unwrap_or_default()
            ));
        }
    }
    resolve_targets(home, env, &all)
}

/// What each Z.ai target's selector resolves to today: the question somebody editing a route table actually has.
fn resolve_targets(home: &Home, env: &Env, all: &Value) -> Outcome {
    let config = ask(home, env, "GET", "router/config", &[], &Value::Null)?;
    let zai = catalogue_from(all.get("zai").unwrap_or(&Value::Null), "zai");
    let targets: Vec<(&String, &str)> = config
        .pointer("/config/targets")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, t)| t.get("kind").and_then(Value::as_str) == Some("zai"))
        .map(|(name, t)| {
            (
                name,
                t.get("model").and_then(Value::as_str).unwrap_or("latest"),
            )
        })
        .collect();
    if targets.is_empty() {
        return Ok(cli::exit::OK);
    }
    cli::out(&format!("\n{}", grey("targets resolve to")));
    for (name, selector) in targets {
        let resolved = resolve_model(selector, &zai);
        let id = resolved.id.unwrap_or_else(|| grey("nothing"));
        cli::out(&format!("  {name:<12} {selector:<14} {} {id}", grey("→")));
        if let Some(detail) = resolved.detail {
            cli::warn(&format!("  {detail}"));
        }
    }
    Ok(cli::exit::OK)
}

// --------------------------------------------------------------------- open

/// A one-use link to the console from the running daemon; the router token proves this is the command line.
fn open(home: &Home, parsed: &Parsed) -> Outcome {
    let Some(state) = RouterState::read(home) else {
        return Err(CliError::usage("No daemon is running.").with_hint(
            "Start it with `zclaude setup services`, or run `zclaude router serve` in a terminal.",
        ));
    };
    let reply = reqwest::blocking::Client::new()
        .post(format!("http://127.0.0.1:{}/__zclaude/ticket", state.port))
        .bearer_auth(&state.token)
        .timeout(std::time::Duration::from_secs(3))
        .send()
        .ok()
        .filter(|r| r.status().is_success())
        .and_then(|r| r.json::<Value>().ok());
    let Some(url) = reply
        .as_ref()
        .and_then(|r| r.get("url"))
        .and_then(Value::as_str)
    else {
        return Err(CliError::usage("The daemon would not issue a link.")
            .with_hint("Try `zclaude router status`."));
    };
    let seconds = reply
        .as_ref()
        .and_then(|r| r.get("expiresInMs"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
        / 1000;
    // The link carries a single-use ticket rather than the router's token, so nothing long-lived lands in browser history.
    cli::info(&format!(
        "{url}  {}",
        grey(&format!("(single use, {seconds}s)"))
    ));
    if !parsed.flag("print") {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let _ = std::process::Command::new(opener).arg(url).status();
    }
    Ok(cli::exit::OK)
}

// ------------------------------------------------------------------- config

fn config(home: &Home, env: &Env, parsed: &Parsed) -> Outcome {
    if parsed.args.len() > 1 {
        return Err(
            CliError::usage("`zclaude router config` takes no subcommand.")
                .with_hint("It prints the route table; --init writes it to its file."),
        );
    }
    if parsed.flag("init") {
        let done = ask(
            home,
            env,
            "POST",
            "router/config",
            &[],
            &json!({ "force": parsed.flag("force") }),
        )?;
        let path = done.get("path").and_then(Value::as_str).unwrap_or_default();
        if done.get("written") == Some(&Value::Bool(true)) {
            cli::success(&format!("Wrote {path}."));
        } else {
            cli::info(&format!(
                "{path} was left alone: {}.",
                done.get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("it exists")
            ));
        }
        return Ok(cli::exit::OK);
    }
    let loaded = ask(home, env, "GET", "router/config", &[], &Value::Null)?;
    if parsed.flag("json") {
        cli::print_json(&loaded);
        return Ok(cli::exit::OK);
    }
    let path = loaded
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let note = if loaded.get("exists") == Some(&Value::Bool(true)) {
        String::new()
    } else {
        grey("  (defaults; not written yet)")
    };
    let table = serde_json::to_string_pretty(loaded.get("config").unwrap_or(&Value::Null))
        .unwrap_or_default();
    cli::out(&format!("{path}{note}\n{table}"));
    Ok(cli::exit::OK)
}

#[cfg(test)]
#[path = "router_cmd_tests.rs"]
mod tests;
