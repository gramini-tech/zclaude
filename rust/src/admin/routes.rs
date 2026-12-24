//! The API calls this area answers: `self`, `self/update`, `self/doctor`, `setup/editor`.

use crate::model::api::{ApiError, Call, Ctx, Reply};
use serde_json::{Value, json};

use crate::admin::editor::Editors as _;
use crate::admin::update::Outcome;
use crate::admin::{doctor, editor, ops};
use crate::service::system;

const PATHS: [&str; 4] = ["self", "self/update", "self/doctor", "setup/editor"];

#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    if !PATHS.contains(&call.path.as_str()) {
        return None;
    }
    Some(match (call.method.as_str(), call.path.as_str()) {
        ("GET", "self") => Ok(ops::describe(
            ctx.home,
            ctx.env,
            call.query("check").is_some(),
        )),
        ("POST", "self/update") => update(ctx, call),
        ("GET", "self/doctor") => doctor_report(ctx),
        ("GET", "setup/editor") => Ok(editors(ctx).status()),
        ("POST", "setup/editor") => editors(ctx).install_all(ctx.home).map_err(ApiError::from),
        ("DELETE", "setup/editor") => Ok(editors(ctx).uninstall(editor::EXTENSION_ID)),
        (method, path) => Err(ApiError::invalid(format!(
            "{method} is not allowed on {path}"
        ))),
    })
}

fn editors<'a>(ctx: &Ctx<'a>) -> editor::Installed<'a> {
    editor::Installed { env: ctx.env }
}

fn doctor_report(ctx: &Ctx<'_>) -> Reply {
    let exe = ops::current_exe()?;
    // The daemon cannot ask itself which version it is, so it answers without that probe.
    let probe = doctor::Probe {
        run: &crate::service::manager::SystemRun,
        editors: &editors(ctx),
        daemon: None,
    };
    Ok(doctor::run_with(
        ctx.home,
        ctx.env,
        &exe,
        ops::VERSION,
        &probe,
    ))
}

/// The Windows shims an update relinked, left as copies or could not relink.
fn shims_json(shims: &crate::launch::shims::Refreshed) -> Value {
    json!({
        "relinked": shims.relinked.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        "copies": shims.copies.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        "failed": shims.failed,
    })
}

/// Replace the binary now and, a moment after this reply is sent, restart the services onto
/// it. `restart` says what will happen to the daemon: `scheduled` when its service runs it
/// (this daemon may be it), `manual` when it was started by hand and keeps the old version.
fn update(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let report = ops::perform_update(ctx.home, ctx.env, call.flag("force"))?;
    let updated = report.outcome == Outcome::Updated;
    if updated {
        (ctx.emit)(json!({ "kind": "self", "version": report.to }));
        let as_service = system::daemon_runs_as_service(ctx.home, ctx.env);
        system::restart_after_update_soon(ctx.home, ctx.env);
        return Ok(json!({
            "outcome": "updated",
            "from": report.from,
            "to": report.to,
            "path": report.path,
            "shims": shims_json(&report.shims),
            "restart": if as_service { "scheduled" } else { "manual" },
        }));
    }
    Ok(json!({
        "outcome": "upToDate",
        "from": report.from,
        "to": report.to,
        "path": report.path,
        "shims": shims_json(&report.shims),
        "restart": "none",
    }))
}
