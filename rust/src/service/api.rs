//! The calls this area answers (`GET router`, `POST router/on`, `GET setup`, ...). Each does what its command-line twin does through the
//! same code; the daemon announces every write on `api/events`.

use std::time::Duration;

use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::paths::Home;
use crate::model::route_table::RouteTable;
use serde_json::{Value, json};

use crate::model::runner::SystemRun;
use crate::service::defs::{self, Def};
use crate::service::system::Parts;
use crate::service::{routing, setup};

fn wrong_method(call: &Call) -> Reply {
    Err(ApiError::new(
        crate::model::api::ErrorKind::Invalid,
        format!("{} is not a call of /{}", call.method, call.path),
    ))
}

/// The API calls this area answers; `None` when the path is not this area's.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    let segments = call.segments();
    let reply = match segments.as_slice() {
        ["router"] => match call.method.as_str() {
            "GET" => Ok(routing::status(ctx.home)),
            _ => wrong_method(call),
        },
        ["router", "on"] if call.method == "POST" => router_on(ctx, call),
        ["router", "off"] if call.method == "POST" => router_off(ctx),
        ["router", "log"] if call.method == "GET" => Ok(router_log(ctx.home, call)),
        ["router", "routes"] if call.method == "PUT" => set_route(ctx, call),
        ["router", "models"] if call.method == "GET" => Ok(models(ctx, call)),
        ["router", "models", "context"] if call.method == "PUT" => set_context(ctx, call),
        ["router", "config"] => router_config(ctx, call),
        ["setup"] if call.method == "GET" => Ok(with_manager(ctx.home, ctx, setup::status_value)),
        ["setup", "services"] => services(ctx, call, None),
        ["setup", "services", name] => services(ctx, call, Some(name)),
        ["setup", "listen"] => listen(ctx, call),
        ["setup", "restart"] if call.method == "POST" => Ok(restart(ctx)),
        ["router", ..] | ["setup", "services" | "listen" | "restart", ..] => wrong_method(call),
        _ => return None,
    };
    Some(reply)
}

fn with_manager<T>(
    home: &Home,
    ctx: &Ctx<'_>,
    work: impl FnOnce(&crate::service::manager::Manager<'_>) -> T,
) -> T {
    let parts = Parts::new(home, ctx.env);
    work(&parts.manager(&SystemRun))
}

fn router_on(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let table = routing::turn_on(ctx.home, call.flag("balanced"))?;
    (ctx.emit)(json!({ "kind": "router", "enabled": true }));
    Ok(json!({ "enabled": table.enabled, "anthropic": routing::anthropic_word(&table) }))
}

fn router_off(ctx: &Ctx<'_>) -> Reply {
    routing::turn_off(ctx.home)?;
    (ctx.emit)(json!({ "kind": "router", "enabled": false }));
    Ok(json!({ "enabled": false }))
}

fn router_log(home: &Home, call: &Call) -> Value {
    let wanted = call
        .query("n")
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(50);
    let entries: Vec<Value> = crate::router::ledger::newest_first(home.root())
        .take(wanted)
        .collect();
    json!({ "entries": entries })
}

fn set_route(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let tier = call
        .field("tier")
        .ok_or_else(|| ApiError::invalid("which tier of work?"))?;
    let tier = routing::parse_tier(tier)?;
    let to: Vec<String> = call
        .body
        .get("to")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if to.is_empty() {
        return Err(ApiError::invalid("`to` names the targets, in order."));
    }
    routing::set_route(ctx.home, tier.as_str(), &to)?;
    (ctx.emit)(json!({ "kind": "router", "route": tier.as_str() }));
    Ok(json!({ "tier": tier.as_str(), "to": to }))
}

fn router_config(ctx: &Ctx<'_>, call: &Call) -> Reply {
    match call.method.as_str() {
        "GET" => {
            let loaded = RouteTable::load(&ctx.home.route_table());
            Ok(json!({
                "config": loaded.table.to_value(),
                "path": ctx.home.route_table().display().to_string(),
                "exists": loaded.exists,
                "ok": loaded.ok,
                "warnings": loaded.warnings,
            }))
        }
        "POST" => {
            let (written, reason) = routing::init_config(ctx.home, call.flag("force"))?;
            if written {
                (ctx.emit)(json!({ "kind": "router" }));
            }
            Ok(
                json!({ "written": written, "path": ctx.home.route_table().display().to_string(), "reason": reason }),
            )
        }
        _ => wrong_method(call),
    }
}

/// The model catalogue of both providers, read with a login's own token (never refreshed).
#[must_use]
pub fn catalogue(home: &Home, env: &crate::model::env::Env, force: bool) -> Value {
    let cwd = std::env::current_dir().unwrap_or_default();
    let zai_key = crate::router::machine::Machine::new(home.clone(), env.clone(), cwd)
        .zai_key(None)
        .ok();
    let mut out = serde_json::Map::new();
    for catalogue in crate::service::models::read(home, env, zai_key, force) {
        out.insert(catalogue.provider.to_owned(), catalogue.to_value());
    }
    Value::Object(out)
}

fn models(ctx: &Ctx<'_>, call: &Call) -> Value {
    catalogue(
        ctx.home,
        ctx.env,
        matches!(call.query("force"), Some("1" | "true")),
    )
}

/// `PUT router/models/context {id, contextWindow}`: one model's context window by hand,
/// over what its provider or Z.ai's published table says; `null` goes back to those.
fn set_context(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let id = call
        .field("id")
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| ApiError::invalid("which model?"))?;
    let window = match call.body.get("contextWindow") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .filter(|n| (1_000..=100_000_000).contains(n))
                .ok_or_else(|| {
                    ApiError::invalid(
                        "contextWindow is a token count, from 1000 to 100000000, or null",
                    )
                })?,
        ),
    };
    crate::service::models::set_context_override(ctx.home, id, window)?;
    (ctx.emit)(json!({ "kind": "router", "models": id }));
    Ok(json!({ "id": crate::providers::catalog::context_key(id), "contextWindow": window }))
}

/// The service a path names; the daemon's own is only ever left as it is from inside the daemon.
fn services(ctx: &Ctx<'_>, call: &Call, name: Option<&&str>) -> Reply {
    let defs: Vec<&Def> = match name {
        None => vec![&defs::ROUTER],
        Some(&"all") => defs::EVERY.to_vec(),
        Some(name) => vec![
            defs::find(name)
                .ok_or_else(|| ApiError::not_found(format!("`{name}` is not a service")))?,
        ],
    };
    match call.method.as_str() {
        "GET" => {
            let all = setup::status_value(&Parts::new(ctx.home, ctx.env).manager(&SystemRun));
            Ok(all.get("services").cloned().unwrap_or(Value::Null))
        }
        "POST" => {
            let mut out = Vec::new();
            for def in defs {
                let stale = with_manager(ctx.home, ctx, |m| {
                    m.installed(def) && !m.status(def).current
                });
                if def.name == "router" && stale {
                    // Reloading the daemon from inside the daemon would cut this very reply.
                    return Err(
                        ApiError::conflict("the daemon's service file is out of date").with_hint(
                            "Run `cdeck setup services` in a terminal: it restarts the daemon.",
                        ),
                    );
                }
                let result = crate::service::system::install(ctx.home, ctx.env, def);
                out.push(json!({ "name": def.name, "installed": result.installed, "mechanism": result.mechanism, "detail": result.detail, "unchanged": result.unchanged }));
            }
            (ctx.emit)(json!({ "kind": "setup" }));
            Ok(json!({ "services": out }))
        }
        "DELETE" => {
            if defs.iter().any(|d| d.name == "router") {
                return Err(ApiError::conflict(
                    "the daemon cannot remove its own service while it serves this call",
                )
                .with_hint("Run `cdeck setup services --remove` in a terminal."));
            }
            let removed: Vec<&str> = with_manager(ctx.home, ctx, |m| {
                defs.iter()
                    .filter(|d| m.uninstall(d))
                    .map(|d| d.name)
                    .collect()
            });
            (ctx.emit)(json!({ "kind": "setup" }));
            Ok(json!({ "removed": removed }))
        }
        _ => wrong_method(call),
    }
}

/// `GET setup/listen`: whether the daemon listens on every interface (the default) or this machine only.
/// `PUT setup/listen {listen: "all" | "local"}` writes `CDECK_LISTEN`; the daemon binds once, so a
/// change applies when it restarts (`POST setup/restart`).
fn listen(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let current = |home: &Home| {
        let settings = crate::model::settings::read(home);
        match crate::router::listen::Listen::from_setting(settings.get("CDECK_LISTEN")) {
            crate::router::listen::Listen::All => "all",
            crate::router::listen::Listen::Local => "local",
        }
    };
    match call.method.as_str() {
        "GET" => Ok(json!({ "listen": current(ctx.home) })),
        "PUT" => {
            let wanted = call.field("listen").unwrap_or_default();
            let value = match wanted {
                "all" => None,
                "local" => Some("local"),
                _ => {
                    return Err(
                        ApiError::invalid(format!("\"{wanted}\" is not a listen mode."))
                            .with_hint("One of: all, local."),
                    );
                }
            };
            crate::model::settings::set_value(ctx.home, "CDECK_LISTEN", value).map_err(|e| {
                ApiError::internal(format!("could not write the settings file: {e}"))
            })?;
            (ctx.emit)(json!({ "kind": "setup", "listen": wanted }));
            Ok(json!({ "listen": current(ctx.home), "applies": "when the daemon restarts" }))
        }
        _ => wrong_method(call),
    }
}

/// `POST setup/restart`: restart the daemon a moment after this reply is sent (the page's session ends with it).
fn restart(ctx: &Ctx<'_>) -> Value {
    crate::service::system::restart_daemon_soon(ctx.home, ctx.env);
    json!({ "restart": "scheduled" })
}

/// How long the command line waits for a daemon it started.
pub const DAEMON_WAIT: Duration = Duration::from_secs(5);
