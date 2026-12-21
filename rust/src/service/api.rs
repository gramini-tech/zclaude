//! The calls this area answers (`GET router`, `POST router/on`, `GET setup`,
//! `POST renew`, ...). Each does what its command-line twin does through the
//! same code; the daemon announces every write on `api/events`.

use std::time::Duration;

use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::paths::Home;
use crate::model::route_table::RouteTable;
use serde_json::{Value, json};

use crate::service::busy::system_ps;
use crate::service::defs::{self, Def};
use crate::service::keychain::SystemKeychain;
use crate::service::lineage::{Machine, TOKEN_URL};
use crate::service::manager::SystemRun;
use crate::service::models::{ANTHROPIC_MODELS_URL, Lister, Sources};
use crate::service::system::Parts;
use crate::service::{renew, routing, setup};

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
        ["setup"] if call.method == "GET" => Ok(with_manager(ctx.home, ctx, |m| {
            setup::status_value(m, ctx.home, crate::model::time::now_js())
        })),
        ["setup", "services"] => services(ctx, call, None),
        ["setup", "services", name] => services(ctx, call, Some(name)),
        ["setup", "renewal"] => renewal(ctx, call),
        ["setup", "listen"] => listen(ctx, call),
        ["setup", "restart"] if call.method == "POST" => Ok(restart(ctx)),
        ["renew"] if call.method == "POST" => run_renewal(ctx, call),
        ["router" | "renew", ..] | ["setup", "services" | "renewal" | "listen" | "restart", ..] => {
            wrong_method(call)
        }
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
    let summary = matches!(call.query("summary"), Some("1" | "true"));
    let wanted = call
        .query("n")
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(50);
    let limit = if summary { usize::MAX } else { wanted };
    let entries = crate::router::ledger::read_recent(home.root(), limit);
    if summary {
        return routing::summarise(&entries.into_iter().rev().collect::<Vec<_>>());
    }
    json!({ "entries": entries })
}

fn set_route(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let class = call
        .field("class")
        .ok_or_else(|| ApiError::invalid("which class of model?"))?;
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
    routing::set_route(ctx.home, class, &to)?;
    (ctx.emit)(json!({ "kind": "router", "route": class }));
    Ok(json!({ "klass": class, "to": to }))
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
    let keychain = SystemKeychain::new(env);
    let cwd = std::env::current_dir().unwrap_or_default();
    let machine = Machine {
        home,
        env,
        keychain: &keychain,
        ps: &system_ps,
        token_url: TOKEN_URL,
        cwd: cwd.clone(),
    };
    let zai = crate::router::machine::Machine::new(home.clone(), env.clone(), cwd);
    let base = env
        .pick("ZCLAUDE_BASE_URL")
        .unwrap_or("https://api.z.ai")
        .trim_end_matches('/')
        .to_owned();
    let zai_key = crate::router::attempt::Logins::zai_key(&zai, None).ok();
    let lister = Lister {
        home,
        machine: &machine,
        sources: Sources {
            anthropic_url: ANTHROPIC_MODELS_URL,
            zai_url: format!("{base}/api/coding/paas/v4/models"),
            zai_docs_url: env
                .pick("ZCLAUDE_ZAI_DOCS_URL")
                .unwrap_or(crate::service::models::ZAI_DOCS_URL)
                .to_owned(),
            zai_key,
        },
        now_ms: crate::model::time::now_js(),
    };
    let mut out = serde_json::Map::new();
    for catalogue in lister.list_all(force) {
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
    Ok(json!({ "id": crate::service::models::context_key(id), "contextWindow": window }))
}

/// The service a path names; the daemon's own is only ever left as it is from inside the daemon.
fn services(ctx: &Ctx<'_>, call: &Call, name: Option<&&str>) -> Reply {
    let defs: Vec<&Def> = match name {
        None => vec![&defs::ROUTER],
        Some(&"all") => defs::SERVICES.to_vec(),
        Some(name) => vec![
            defs::find(name)
                .ok_or_else(|| ApiError::not_found(format!("`{name}` is not a service")))?,
        ],
    };
    match call.method.as_str() {
        "GET" => {
            let all = setup::status_value(
                &Parts::new(ctx.home, ctx.env).manager(&SystemRun),
                ctx.home,
                crate::model::time::now_js(),
            );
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
                            "Run `zclaude setup services` in a terminal: it restarts the daemon.",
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
                .with_hint("Run `zclaude setup services --remove` in a terminal."));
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

// The closures name `Manager`'s methods through a higher-ranked borrow, which a method path cannot.
#[allow(clippy::redundant_closure_for_method_calls)]
fn renewal(ctx: &Ctx<'_>, call: &Call) -> Reply {
    match call.method.as_str() {
        "GET" => Ok(with_manager(ctx.home, ctx, |m| {
            setup::renewal_value(m, ctx.home, crate::model::time::now_js())
        })),
        "POST" => {
            let registry = crate::model::registry::Registry::read(
                &ctx.home.registry(),
                &std::env::current_dir().unwrap_or_default(),
            )
            .0;
            if routing::anthropic_names(&registry).is_empty() && !call.flag("force") {
                return Ok(json!({ "installed": false, "skipped": "no-profiles" }));
            }
            let scheduled = with_manager(ctx.home, ctx, |m| m.install_renewal());
            (ctx.emit)(json!({ "kind": "setup" }));
            Ok(json!({
                "installed": scheduled.installed,
                "mechanism": scheduled.mechanism,
                "path": scheduled.path.map(|p| p.display().to_string()),
                "detail": scheduled.detail,
                "manual": scheduled.manual,
            }))
        }
        "DELETE" => {
            let removed = with_manager(ctx.home, ctx, |m| m.remove_renewal());
            (ctx.emit)(json!({ "kind": "setup" }));
            Ok(json!({ "removed": removed }))
        }
        _ => wrong_method(call),
    }
}

/// `GET setup/listen`: whether the daemon listens on every interface (the default) or this machine only.
/// `PUT setup/listen {listen: "all" | "local"}` writes `ZCLAUDE_LISTEN`; the daemon binds once, so a
/// change applies when it restarts (`POST setup/restart`).
fn listen(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let current = |home: &Home| {
        let settings = crate::model::settings::read(home);
        match crate::router::server::Listen::from_setting(settings.get("ZCLAUDE_LISTEN")) {
            crate::router::server::Listen::All => "all",
            crate::router::server::Listen::Local => "local",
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
            crate::model::settings::set_value(ctx.home, "ZCLAUDE_LISTEN", value).map_err(|e| {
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
    let (home, env) = (ctx.home.clone(), ctx.env.clone());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        let _ = crate::service::system::restart_daemon(&home, &env);
    });
    json!({ "restart": "scheduled" })
}

fn run_renewal(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let report = renew::run_now(ctx.home, ctx.env, call.flag("force"), &|_| {})
        .map_err(|why| ApiError::new(crate::model::api::ErrorKind::Upstream, why))?;
    (ctx.emit)(json!({ "kind": "renewal" }));
    Ok(report.to_value())
}

/// How long the command line waits for a daemon it started.
pub const DAEMON_WAIT: Duration = Duration::from_secs(5);
