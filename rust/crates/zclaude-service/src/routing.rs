//! The route table and what the router has been doing, as data (Node's
//! router-commands.js, router/table.js, serving.js, report.js): the status the
//! API serves, the validation every write goes through, and the writes. The
//! command line and the console print from these; neither re-derives them.

use std::collections::BTreeMap;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value, json};
use zclaude_core::api::ApiError;
use zclaude_core::paths::Home;
use zclaude_core::registry::{Kind, Provider, Registry};
use zclaude_core::route_table::{AnthropicMode, ROUTE_CLASSES, RouteTable, Target};
use zclaude_core::router_state::{RouterState, pid_alive};
use zclaude_router::ledger;

pub const TERMS_URL: &str = "https://code.claude.com/docs/en/legal-and-compliance";

/// What passthrough routing risks (Node's `PASSTHROUGH_RISK`, the consent text a front end shows).
#[must_use]
pub fn passthrough_risk() -> Vec<String> {
    vec![
        "Routing sends your sessions' requests through a small proxy in zclaude's process on this machine. Requests for Anthropic carry your session's own login unchanged; zclaude does not read, store or refresh it.".into(),
        format!("Anthropic's terms say third parties \"may not collect, store, or intermediate Claude.ai credentials or session tokens\": {TERMS_URL}. Whether a proxy of your own Claude Code on your own machine counts is not something zclaude can tell you."),
        "Sonnet- and haiku-class requests that one of your alternates (your own model servers, Z.ai) answers never reach Anthropic at all.".into(),
        "When a session's own account is full (95% of a window, or its quota spent), its requests move to your account with the most room: zclaude then reads that account's login and sends them with it, as balancing does, until the session's own account has room again.".into(),
    ]
}

/// What balancing risks: zclaude reads and injects your accounts' logins.
#[must_use]
pub fn balanced_risk() -> Vec<String> {
    vec![
        "Balancing puts your Claude subscription logins (Pro, Max, Team) behind a local proxy: zclaude reads each account's login and sends requests to Anthropic with it, from zclaude's process, not from Claude Code.".into(),
        format!("Anthropic's terms say third parties \"may not collect, store, or intermediate Claude.ai credentials or session tokens\" or \"route requests through Free, Pro, Max, or Ultra plan credentials\": {TERMS_URL}"),
        "better-ccflare, a proxy that does the same thing, warns that Anthropic bans subscription accounts used outside Claude Code. zclaude cannot tell you whether your own use is allowed, and an account it gets actioned is yours.".into(),
        "Routes that only send work to Z.ai use a Z.ai key and are not affected. Launching a profile without the router runs the unmodified claude and is not affected either.".into(),
    ]
}

/// The mode's consent text.
#[must_use]
pub fn risk(balanced: bool) -> Vec<String> {
    if balanced {
        balanced_risk()
    } else {
        passthrough_risk()
    }
}

pub const SERVING_WINDOW_MS: u64 = 300_000;

pub fn anthropic_word(table: &RouteTable) -> &'static str {
    match table.anthropic {
        AnthropicMode::Sticky => "sticky",
        AnthropicMode::Balanced => "balanced",
    }
}

/// How a target reads in a chain, short enough to fit several on a line.
#[must_use]
pub fn describe_target(name: &str, target: &Target, table: &RouteTable) -> String {
    match target {
        Target::Zai { model, .. } => format!("zai:{model}"),
        Target::Session if table.anthropic == AnthropicMode::Balanced => {
            "your accounts (balanced)".into()
        }
        Target::Session => "own login".into(),
        Target::Alternates => "alternates".into(),
        Target::Anthropic { profile, .. } if profile == "auto" => "auto".into(),
        Target::Anthropic { profile, .. } => {
            let _ = name;
            profile.clone()
        }
    }
}

/// A class's candidate targets in order, whether it is pinned (one candidate, nowhere to fall back to) and what is missing.
#[must_use]
pub fn candidates_for<'a>(
    table: &'a RouteTable,
    class: &str,
) -> (Vec<(&'a str, &'a Target)>, bool, Option<String>) {
    let wanted = if ROUTE_CLASSES.contains(&class) {
        class
    } else {
        "unknown"
    };
    let names = match table.route(wanted) {
        [] => table.route("unknown"),
        found => found,
    };
    let mut targets = Vec::new();
    let mut missing = Vec::new();
    for name in names {
        match table.targets.iter().find(|(n, _)| n == name) {
            Some((n, t)) => targets.push((n.as_str(), t)),
            None => missing.push(name.as_str()),
        }
    }
    let detail = (!missing.is_empty()).then(|| format!("{} no longer exists", missing.join(", ")));
    (targets.clone(), targets.len() == 1, detail)
}

/// What is wrong with a proposed table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

/// Node's `validateRouteTable`: every problem, not the first, and nothing applied.
#[must_use]
pub fn validate(table: &RouteTable, profiles: &[String]) -> Vec<Problem> {
    let mut errors = Vec::new();
    let mut at = |path: String, message: &str| {
        errors.push(Problem {
            path,
            message: message.to_owned(),
        });
    };
    if table.targets.is_empty() {
        at("targets".into(), "at least one target is needed");
    }
    for (name, target) in &table.targets {
        let name_ok = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
        if !name_ok {
            at(
                format!("targets.{name}"),
                "a target name is letters, digits, dots, dashes, underscores",
            );
        }
        match target {
            Target::Zai { model, .. } if model.trim().is_empty() => at(
                format!("targets.{name}.model"),
                "a Z.ai target needs a model, such as latest or latest:fast",
            ),
            Target::Anthropic { profile, .. }
                if profile != "auto" && !profiles.is_empty() && !profiles.contains(profile) =>
            {
                at(
                    format!("targets.{name}.profile"),
                    &format!("there is no profile named \"{profile}\""),
                );
            }
            _ => {}
        }
    }
    for (class, to) in &table.routes {
        if !ROUTE_CLASSES.contains(&class.as_str()) {
            at(
                format!("routes.{class}"),
                &format!(
                    "not a class zclaude routes; expected one of {}",
                    ROUTE_CLASSES.join(", ")
                ),
            );
            continue;
        }
        if to.is_empty() {
            at(
                format!("routes.{class}.to"),
                "an ordered list of target names is needed",
            );
            continue;
        }
        for (index, name) in to.iter().enumerate() {
            if table.target(name).is_none() {
                at(
                    format!("routes.{class}.to[{index}]"),
                    &format!("there is no target named \"{name}\""),
                );
            }
        }
        let distinct: std::collections::BTreeSet<&String> = to.iter().collect();
        if distinct.len() != to.len() {
            at(
                format!("routes.{class}.to"),
                "the same target is listed twice",
            );
        }
    }
    if !table.routes.iter().any(|(c, _)| c == "unknown") {
        at(
            "routes.unknown".into(),
            "a route for unrecognised models is needed",
        );
    }
    errors
}

/// The Anthropic profile names, for validation.
#[must_use]
pub fn anthropic_names(registry: &Registry) -> Vec<String> {
    registry
        .profiles
        .iter()
        .filter(|p| {
            matches!(
                p.kind,
                Kind::Login {
                    provider: Provider::Anthropic,
                    ..
                }
            )
        })
        .map(|p| p.name.clone())
        .collect()
}

fn refusal(problems: &[Problem], what: &str, hint: String) -> ApiError {
    let detail: Vec<String> = problems
        .iter()
        .map(|p| format!("{}: {}", p.path, p.message))
        .collect();
    ApiError::invalid(format!("{what} {}", detail.join("; "))).with_hint(hint)
}

fn registry(home: &Home) -> Registry {
    Registry::read(
        &home.registry(),
        &std::env::current_dir().unwrap_or_default(),
    )
    .0
}

fn io_error(error: &std::io::Error) -> ApiError {
    ApiError::internal(error.to_string())
}

/// Turn routing on in a mode. Refused, with every problem named, when the
/// table is broken: the failure would otherwise appear inside somebody's next
/// session as a 503. The consent to the risk is the caller's (the CLI asks,
/// the extension asks); this is the write.
pub fn turn_on(home: &Home, balanced: bool) -> Result<RouteTable, ApiError> {
    let mut table = RouteTable::load(&home.route_table()).table;
    table.enabled = true;
    table.anthropic = if balanced {
        AnthropicMode::Balanced
    } else {
        AnthropicMode::Sticky
    };
    let problems = validate(&table, &anthropic_names(&registry(home)));
    if !problems.is_empty() {
        return Err(refusal(
            &problems,
            "The route table has problems, so routing was not turned on:",
            format!("Edit {}.", home.route_table().display()),
        ));
    }
    table.write(home).map_err(|e| io_error(&e))?;
    Ok(table)
}

/// Turn routing off: new sessions start unrouted on the account in use. The daemon keeps running.
pub fn turn_off(home: &Home) -> Result<(), ApiError> {
    let mut table = RouteTable::load(&home.route_table()).table;
    table.enabled = false;
    table.write(home).map_err(|e| io_error(&e))
}

/// Point a class at an ordered list of targets. Nothing is applied on a
/// partial failure: a half-written table routes some classes and strands
/// others, which is harder to diagnose than a refusal.
pub fn set_route(home: &Home, class: &str, to: &[String]) -> Result<RouteTable, ApiError> {
    if !ROUTE_CLASSES.contains(&class) {
        return Err(
            ApiError::invalid(format!("\"{class}\" is not a class zclaude routes."))
                .with_hint(format!("One of: {}.", ROUTE_CLASSES.join(", "))),
        );
    }
    let mut table = RouteTable::load(&home.route_table()).table;
    match table.routes.iter_mut().find(|(c, _)| c == class) {
        Some(slot) => slot.1 = to.to_vec(),
        None => table.routes.push((class.to_owned(), to.to_vec())),
    }
    let problems = validate(&table, &anthropic_names(&registry(home)));
    if !problems.is_empty() {
        return Err(refusal(
            &problems,
            "The route table was not changed:",
            "Name targets the table has.".into(),
        ));
    }
    table.write(home).map_err(|e| io_error(&e))?;
    Ok(table)
}

/// `router config --init`: write the defaults; a file already there is left alone unless forced.
pub fn init_config(home: &Home, force: bool) -> Result<(bool, Option<&'static str>), ApiError> {
    if !force && home.route_table().exists() {
        return Ok((false, Some("it already exists")));
    }
    RouteTable::default()
        .write(home)
        .map_err(|e| io_error(&e))?;
    Ok((true, None))
}

// ----------------------------------------------------------------- the ledger

fn tail_of(path: &Path, bytes: u64) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let size = file.metadata().map_or(0, |m| m.len());
    let start = size.saturating_sub(bytes);
    let mut buffer = Vec::new();
    if file.seek(SeekFrom::Start(start)).is_err() || file.read_to_end(&mut buffer).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buffer).into_owned();
    if start == 0 {
        text
    } else {
        text.split_once('\n')
            .map(|(_, rest)| rest.to_owned())
            .unwrap_or_default()
    }
}

/// About a thousand entries, more than the busiest five minutes on record.
const TAIL_BYTES: u64 = 262_144;

/// Entries since `since_ms`, oldest first, from the end of the ledger (and its rotated copy when the current file is short).
#[must_use]
pub fn recent_entries(home: &Home, since_ms: u64) -> Vec<Value> {
    let path = ledger::ledger_path(home.root());
    let mut rotated = path.clone().into_os_string();
    rotated.push(".1");
    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
    let older = if size < TAIL_BYTES {
        tail_of(Path::new(&rotated), TAIL_BYTES)
    } else {
        String::new()
    };
    let mut entries: Vec<Value> = format!("{older}\n{}", tail_of(&path, TAIL_BYTES))
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| {
            e.get("at")
                .and_then(Value::as_u64)
                .is_some_and(|at| at >= since_ms)
        })
        .collect();
    entries.sort_by_key(|e| e.get("at").and_then(Value::as_u64).unwrap_or(0));
    entries
}

fn text<'a>(entry: &'a Value, key: &str) -> Option<&'a str> {
    entry
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn answered(entry: &Value) -> bool {
    entry
        .get("status")
        .and_then(Value::as_u64)
        .is_some_and(|s| (200..300).contains(&s))
}

/// Which account and which model are answering now (Node's `servingFrom`): only
/// answered requests count, and a row without a `kind` predates these fields.
#[must_use]
pub fn serving(entries: &[Value], now_ms: u64) -> Value {
    let mut accounts: Vec<(String, Value)> = Vec::new();
    let mut models: Vec<(String, Value)> = Vec::new();
    let from = now_ms.saturating_sub(SERVING_WINDOW_MS);
    for entry in entries.iter().filter(|e| {
        e.get("at")
            .and_then(Value::as_u64)
            .is_some_and(|at| at >= from)
            && answered(e)
    }) {
        if text(entry, "kind").is_none() {
            continue;
        }
        let klass = entry.get("klass").cloned().unwrap_or(Value::Null);
        let at = entry.get("at").cloned().unwrap_or(Value::Null);
        if let Some(account) = text(entry, "account") {
            let session = text(entry, "session");
            let key = session.map_or_else(|| format!("account:{account}"), str::to_owned);
            let row = json!({ "session": session, "account": account, "klass": klass, "at": at });
            match accounts.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = row,
                None => accounts.push((key, row)),
            }
        } else if matches!(text(entry, "kind"), Some("endpoint" | "zai"))
            && let Some(via) = text(entry, "via")
        {
            let class = text(entry, "klass").unwrap_or_default().to_owned();
            let row =
                json!({ "klass": klass, "via": via, "model": text(entry, "model"), "at": at });
            match models.iter_mut().find(|(k, _)| *k == class) {
                Some(slot) => slot.1 = row,
                None => models.push((class, row)),
            }
        }
    }
    json!({
        "windowMs": SERVING_WINDOW_MS,
        "accounts": accounts.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
        "models": models.into_iter().map(|(_, v)| v).collect::<Vec<_>>(),
    })
}

/// Sessions moved to an account in another organization: how many moves worked and failed, and the last.
#[must_use]
pub fn cross_org_moves(entries: &[Value]) -> Value {
    let moved: Vec<&Value> = entries
        .iter()
        .filter(|e| e.get("moved").is_some_and(|m| m != &Value::Bool(false)))
        .collect();
    let failed = moved.iter().filter(|e| !answered(e)).count();
    json!({ "worked": moved.len() - failed, "failed": failed, "last": moved.last() })
}

/// Where the requests went, added up: per class, per answerer, per model.
#[must_use]
pub fn summarise(entries: &[Value]) -> Value {
    #[derive(Default)]
    struct Row {
        requests: u64,
        failed: u64,
        moved: u64,
        input: u64,
        output: u64,
        cache_read: u64,
        ms: u64,
    }
    let mut rows: Vec<((String, String, String), Row)> = Vec::new();
    for entry in entries {
        let by = text(entry, "via")
            .or_else(|| text(entry, "target"))
            .unwrap_or("(nobody)");
        let key = (
            text(entry, "klass").unwrap_or_default().to_owned(),
            by.to_owned(),
            text(entry, "model").unwrap_or_default().to_owned(),
        );
        let at = if let Some(at) = rows.iter().position(|(k, _)| *k == key) {
            at
        } else {
            rows.push((key, Row::default()));
            rows.len() - 1
        };
        let Some((_, row)) = rows.get_mut(at) else {
            continue;
        };
        let count = |path: &str| entry.pointer(path).and_then(Value::as_u64).unwrap_or(0);
        row.requests += 1;
        row.failed += u64::from(!answered(entry));
        row.moved += u64::from(entry.get("attempts").and_then(Value::as_u64).unwrap_or(1) > 1);
        row.input += count("/usage/input");
        row.output += count("/usage/output");
        row.cache_read += count("/usage/cacheRead");
        row.ms += entry.get("ms").and_then(Value::as_u64).unwrap_or(0);
    }
    let rank = |class: &str| {
        ["fable", "opus", "sonnet", "haiku", "unknown"]
            .iter()
            .position(|c| *c == class)
    };
    rows.sort_by(|a, b| {
        let key = |r: &((String, String, String), Row)| {
            (
                rank(&r.0.0).map_or(0, |i| i + 1),
                std::cmp::Reverse(r.1.requests),
            )
        };
        key(a).cmp(&key(b))
    });
    let mut answered_by: Vec<&str> = Vec::new();
    for ((_, by, _), _) in &rows {
        if !answered_by.contains(&by.as_str()) {
            answered_by.push(by);
        }
    }
    json!({
        "requests": entries.len(),
        "failed": rows.iter().map(|(_, r)| r.failed).sum::<u64>(),
        "answeredBy": answered_by,
        "rows": rows.iter().map(|((klass, by, model), r)| json!({
            "klass": klass,
            "answeredBy": by,
            "model": if model.is_empty() { Value::Null } else { Value::from(model.as_str()) },
            "requests": r.requests,
            "failed": r.failed,
            "moved": r.moved,
            "input": r.input,
            "output": r.output,
            "cacheRead": r.cache_read,
            "ms": r.ms,
        })).collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------- the status

/// The alternates as they stand now: each local server (asked whether it answers, at once) and each Z.ai profile.
#[must_use]
pub fn alternates(registry: &Registry) -> Vec<Value> {
    let servers: Vec<_> = registry
        .profiles
        .iter()
        .filter_map(|p| match &p.kind {
            Kind::Local {
                url,
                network,
                model,
                equivalent,
            } => Some((
                p.name.clone(),
                url.clone(),
                network.clone(),
                model.clone(),
                equivalent.clone(),
            )),
            Kind::Login { .. } => None,
        })
        .collect();
    let probes: Vec<_> = servers
        .iter()
        .map(|(_, url, ..)| {
            let url = format!("{url}/v1/models");
            std::thread::spawn(move || probe_up(&url))
        })
        .collect();
    let mut out: Vec<Value> = servers
        .iter()
        .zip(probes)
        .map(|((name, url, network, model, equivalent), probe)| {
            let network_text = if network == "internet" {
                "over the internet".to_owned()
            } else {
                let place = match network.as_str() {
                    "machine" => "this machine",
                    "lan" => "LAN",
                    "vpn" => "VPN",
                    other => other,
                };
                format!("local ({place})")
            };
            let notes = [
                model.context_window.map(|w| format!("{w} tokens")),
                Some(if model.tools { "tools" } else { "no tools" }.to_owned()),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ");
            json!({
                "name": name,
                "kind": "local",
                "up": probe.join().unwrap_or(false),
                "detail": format!("{network_text} at {url}: {} as {equivalent} ({notes}) and below", model.id),
            })
        })
        .collect();
    for profile in &registry.profiles {
        if matches!(
            profile.kind,
            Kind::Login {
                provider: Provider::Zai,
                ..
            }
        ) {
            out.push(json!({
                "name": format!("glm.{}", profile.name),
                "kind": "zai",
                "up": null,
                "detail": "Z.ai GLM: latest for sonnet, latest:fast for haiku",
            }));
        }
    }
    out
}

fn probe_up(url: &str) -> bool {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(2500))
        .build()
        .ok()
        .and_then(|c| c.get(url).send().ok())
        .is_some_and(|r| r.status().is_success())
}

/// The daemon's health, from its own `/__zclaude/healthz`.
#[must_use]
pub fn health(port: u16) -> Option<Value> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(1500))
        .build()
        .ok()?;
    let body: Value = client
        .get(format!("http://127.0.0.1:{port}/__zclaude/healthz"))
        .send()
        .ok()?
        .json()
        .ok()?;
    (body.get("ok") == Some(&Value::Bool(true))).then_some(body)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

/// `router status --json`, which is also the extension's `api router`: on or
/// off and the mode, the consent text, the alternates, who answered lately, the
/// table and the daemon.
#[must_use]
pub fn status(home: &Home) -> Value {
    let loaded = RouteTable::load(&home.route_table());
    let table = &loaded.table;
    let registry = registry(home);
    let running = RouterState::read(home).filter(|s| pid_alive(s.pid)).map(|state| {
        let health = health(state.port);
        json!({ "pid": state.pid, "port": state.port, "live": health.is_some(), "health": health })
    });
    let routes: Map<String, Value> = ROUTE_CLASSES
        .iter()
        .map(|class| {
            let (targets, pinned, detail) = candidates_for(table, class);
            let to: Vec<String> = targets
                .iter()
                .map(|(n, t)| describe_target(n, t, table))
                .collect();
            (
                (*class).to_owned(),
                json!({ "to": to, "pinned": pinned, "detail": detail }),
            )
        })
        .collect();
    let now = now_ms();
    let all = ledger::read_recent(home.root(), usize::MAX);
    let recent = recent_entries(home, now.saturating_sub(SERVING_WINDOW_MS));
    let chronological: Vec<Value> = all.into_iter().rev().collect();
    json!({
        "enabled": table.enabled,
        "anthropic": anthropic_word(table),
        "risk": { "sticky": passthrough_risk(), "balanced": balanced_risk() },
        "config": { "path": home.route_table().display().to_string(), "exists": loaded.exists, "warnings": loaded.warnings },
        "running": running,
        "alternates": alternates(&registry),
        "serving": serving(&recent, now),
        "moves": cross_org_moves(&chronological),
        "targets": table.to_value().get("targets"),
        "routes": routes,
    })
}

/// The class chains grouped as the status prints them: classes that go the same way share a line.
#[must_use]
pub fn chains(routes: &Value) -> Vec<(String, Vec<String>)> {
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for class in ROUTE_CLASSES {
        let to: Vec<&str> = routes
            .pointer(&format!("/{class}/to"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let chain = if to.is_empty() {
            "nowhere".to_owned()
        } else {
            to.join(" then ")
        };
        if !grouped.contains_key(&chain) {
            order.push(chain.clone());
        }
        grouped.entry(chain).or_default().push(class.to_owned());
    }
    order
        .into_iter()
        .map(|c| {
            let classes = grouped.remove(&c).unwrap_or_default();
            (c, classes)
        })
        .collect()
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;
