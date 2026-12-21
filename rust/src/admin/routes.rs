//! The API calls this area answers: `self`, `self/update`, `self/doctor`, `setup/editor`.

use crate::model::api::{ApiError, Call, Ctx, Reply};
use serde_json::json;

use crate::admin::editor::Editors as _;
use crate::admin::update::Outcome;
use crate::admin::{doctor, editor, ops};

const PATHS: [&str; 4] = ["self", "self/update", "self/doctor", "setup/editor"];
/// Long enough for the reply to leave before the daemon restarts under it.
const RESTART_DELAY: std::time::Duration = std::time::Duration::from_millis(1500);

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
        ("DELETE", "setup/editor") => Ok(editors(ctx).uninstall_all()),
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

/// Replace the binary now and restart the daemon a moment after this reply is sent.
fn update(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let report = ops::perform_update(ctx.home, ctx.env, call.flag("force"))?;
    let updated = report.outcome == Outcome::Updated;
    if updated {
        (ctx.emit)(json!({ "kind": "self", "version": report.to }));
        let (home, env) = (ctx.home.clone(), ctx.env.clone());
        std::thread::spawn(move || {
            std::thread::sleep(RESTART_DELAY);
            let _ = crate::service::system::restart_daemon(&home, &env);
        });
    }
    Ok(json!({
        "outcome": if updated { "updated" } else { "upToDate" },
        "from": report.from,
        "to": report.to,
        "path": report.path,
        "restart": if updated { "scheduled" } else { "none" },
    }))
}
