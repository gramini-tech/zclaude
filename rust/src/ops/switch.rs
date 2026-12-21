//! The kill switch: `off` puts every claude on the machine back on Claude
//! Code's own default login, `on` puts back what it took away (Node's
//! kill-switch.js).
//!
//! The marker file comes first, which every shim and `zclaude exec` honour
//! before anything else, so the switch holds even for a shim this run cannot
//! remove. Then routing is turned off (the router serves the sessions still
//! pointed at it and stops by itself) and the shims, their PATH line and the
//! editors' process wrapper setting go. Profiles, logins, the renewal job and
//! sync stay: none of them changes which login a claude starts on.

use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::kill_switch::{self, OffRecord};
use crate::model::launch::invalidate_launch_table;
use crate::model::route_table::{AnthropicMode, RouteTable};
use serde_json::{Value, json};

use crate::ops::shims;

fn io_error(what: &str, error: &std::io::Error) -> ApiError {
    ApiError::internal(format!("{what}: {error}"))
}

/// The record's fields, as Node spreads them into the reply (nothing for a hand-made marker).
fn record_fields(record: Option<&OffRecord>) -> serde_json::Map<String, Value> {
    let mut fields = serde_json::Map::new();
    if let Some(r) = record {
        fields.insert("at".into(), r.at.clone().into());
        fields.insert("routing".into(), r.routing.into());
        fields.insert("anthropic".into(), r.anthropic.clone().into());
        fields.insert("shims".into(), r.shims.into());
    }
    fields
}

fn shims_installed(ctx: &Ctx<'_>) -> bool {
    shims::status(ctx).get("installed") == Some(&Value::Bool(true))
}

/// `POST off`. Idempotent: a second run keeps the first run's record and
/// removes whatever override has reappeared since. `?detail=1` adds the rc
/// files the PATH line came out of, for the command's report.
pub(crate) fn off(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let loaded = RouteTable::load(&ctx.home.route_table()).table;
    let marked = kill_switch::is_off(ctx.home);
    let mut record = kill_switch::off_record(ctx.home);
    // A hand-made marker has nothing to restore and is left as it is.
    if !marked {
        let fresh = OffRecord {
            at: crate::model::time::iso_js(crate::model::time::now_js()),
            routing: loaded.enabled,
            anthropic: match loaded.anthropic {
                AnthropicMode::Sticky => "sticky",
                AnthropicMode::Balanced => "balanced",
            }
            .to_owned(),
            shims: shims_installed(ctx),
        };
        // The marker before anything else: from this write on, a shim still on disk passes through.
        kill_switch::write_off(ctx.home, &fresh)
            .map_err(|e| io_error("could not write the off marker", &e))?;
        record = Some(fresh);
    }
    if loaded.enabled {
        let mut table = loaded;
        table.enabled = false;
        table
            .write(ctx.home)
            .map_err(|e| io_error("could not turn routing off", &e))?;
    }
    let removed = shims::uninstall(ctx)?;
    invalidate_launch_table(ctx.home)
        .map_err(|e| io_error("could not drop the launch table", &e))?;
    tracing::info!(?record, "zclaude is off");
    (ctx.emit)(json!({ "kind": "off", "off": true }));
    let mut body = serde_json::Map::new();
    body.insert("off".into(), true.into());
    body.extend(record_fields(record.as_ref()));
    if call.query("detail") == Some("1") {
        body.insert(
            "removed".into(),
            removed.get("rc").cloned().unwrap_or_else(|| json!([])),
        );
    }
    Ok(Value::Object(body))
}

/// `POST on`: put back what `off` turned off, then remove the marker. Routing
/// comes back only if it was on, in the mode it was in.
pub(crate) fn on(ctx: &Ctx<'_>) -> Reply {
    if !kill_switch::is_off(ctx.home) {
        return Ok(json!({ "off": false }));
    }
    let record = kill_switch::off_record(ctx.home);
    if record.as_ref().is_some_and(|r| r.shims) {
        shims::install(ctx)?;
    }
    kill_switch::clear_off(ctx.home)
        .map_err(|e| io_error("could not remove the off marker", &e))?;
    invalidate_launch_table(ctx.home)
        .map_err(|e| io_error("could not drop the launch table", &e))?;
    if let Some(r) = record.as_ref().filter(|r| r.routing) {
        let balanced = r.anthropic == "balanced";
        // The record of an `off` is the consent: routing was on before the switch.
        let turn_on = Call::new("POST", "router/on", json!({ "balanced": balanced }));
        if let Some(Err(error)) = crate::service::api(ctx, &turn_on) {
            return Err(error);
        }
    }
    tracing::info!(?record, "zclaude is on");
    (ctx.emit)(json!({ "kind": "off", "off": false }));
    Ok(json!({ "off": false, "restored": Value::Object(record_fields(record.as_ref())) }))
}

#[cfg(test)]
mod tests {
    use crate::model::env::Env;
    use crate::model::paths::Home;

    use super::*;

    const NODE_MARKER: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/goldens/ops/off"));

    fn run(home: &Home, method: &str, path: &str) -> Reply {
        // The shims, their PATH line and the editors' settings are looked for under this HOME.
        let env = Env::from_pairs([("HOME", home.root().to_str().unwrap())]);
        let emit = |_: Value| {};
        let ctx = Ctx {
            home,
            env: &env,
            emit: &emit,
        };
        crate::ops::api(&ctx, &Call::new(method, path, Value::Null)).unwrap()
    }

    #[test]
    fn off_records_what_to_restore_and_on_removes_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(
            home.route_table(),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/ops/router.before-off.json"
            )),
        )
        .unwrap();
        let said = run(&home, "POST", "off").unwrap();
        assert_eq!(said.get("off"), Some(&json!(true)));
        assert_eq!(said.get("routing"), Some(&json!(true)));
        assert_eq!(said.get("anthropic"), Some(&json!("balanced")));
        assert!(kill_switch::is_off(&home));
        let table = RouteTable::load(&home.route_table()).table;
        assert!(!table.enabled, "off turns routing off in the route table");
        let again = run(&home, "POST", "off").unwrap();
        assert_eq!(
            again.get("at"),
            said.get("at"),
            "a second off keeps the first record"
        );
        let restored = run(&home, "POST", "on");
        assert!(!kill_switch::is_off(&home));
        assert_eq!(
            restored.unwrap().pointer("/restored/routing"),
            Some(&json!(true))
        );
        assert_eq!(run(&home, "POST", "on").unwrap(), json!({"off": false}));
    }

    #[test]
    fn the_marker_is_node_s_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let record = OffRecord {
            at: "2026-12-20T09:00:00.000Z".into(),
            routing: true,
            anthropic: "balanced".into(),
            shims: false,
        };
        kill_switch::write_off(&home, &record).unwrap();
        assert_eq!(
            std::fs::read_to_string(home.off_marker()).unwrap(),
            NODE_MARKER
        );
    }

    #[test]
    fn off_rewrites_a_class_keyed_route_table_as_tiers_with_the_bytes_written() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(
            home.route_table(),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/ops/router.before-off.json"
            )),
        )
        .unwrap();
        run(&home, "POST", "off").unwrap();
        assert_eq!(
            std::fs::read_to_string(home.route_table()).unwrap(),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/ops/router.after-off.json"
            ))
        );
        let marker: Value =
            serde_json::from_str(&std::fs::read_to_string(home.off_marker()).unwrap()).unwrap();
        assert_eq!(marker.get("routing"), Some(&json!(true)));
        assert_eq!(marker.get("anthropic"), Some(&json!("balanced")));
    }

    #[test]
    fn a_hand_made_marker_is_kept_and_restores_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(home.off_marker(), "").unwrap();
        assert_eq!(run(&home, "POST", "off").unwrap(), json!({"off": true}));
        assert_eq!(std::fs::read_to_string(home.off_marker()).unwrap(), "");
        let restored = run(&home, "POST", "on").unwrap();
        assert_eq!(restored, json!({"off": false, "restored": {}}));
    }

    #[test]
    fn off_without_routing_leaves_the_route_table_alone() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        run(&home, "POST", "off").unwrap();
        assert!(!home.route_table().exists());
    }

    /// `off` takes the shims' PATH line off the HOME in the environment it is handed, and
    /// `on` puts it back there: never the HOME of the process it runs in (the guard in
    /// `process_vars` panics if this path reaches it again).
    #[test]
    #[cfg(unix)]
    fn off_and_on_act_on_the_home_they_are_handed() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let rc = dir.path().join(".zshrc");
        std::fs::write(&rc, "alias a=b\n").unwrap();
        let env = Env::from_pairs([("HOME", dir.path().to_str().unwrap())]);
        let emit = |_: Value| {};
        let ctx = Ctx {
            home: &home,
            env: &env,
            emit: &emit,
        };
        crate::ops::shims::install(&ctx).unwrap();
        assert!(std::fs::read_to_string(&rc).unwrap().contains("zclaude"));
        run(&home, "POST", "off").unwrap();
        assert_eq!(std::fs::read_to_string(&rc).unwrap(), "alias a=b\n");
        run(&home, "POST", "on").unwrap();
        assert!(
            std::fs::read_to_string(&rc).unwrap().contains("zclaude"),
            "on puts back what off took"
        );
    }
}
