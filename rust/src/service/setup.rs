//! What cdeck has put on the machine, as data: the services and the renewal
//! schedule (Node's `setup` status, renew-commands.js `scheduleProblems`).

use crate::model::paths::Home;
use crate::model::time::iso_ms;
use serde_json::{Value, json};

use crate::model::renew_state::RenewState;
use crate::service::defs::{EVERY, RENEW_INTERVAL_MS};
use crate::service::manager::{Manager, Status};
use crate::service::schedule::ScheduleStatus;

fn service_value(status: &Status) -> Value {
    json!({
        "name": status.name,
        "label": status.label,
        "mechanism": status.mechanism,
        "installed": status.installed,
        "loaded": status.loaded,
        "running": status.running,
        "current": status.current,
        "path": status.path.as_ref().map(|p| p.display().to_string()),
    })
}

/// What is wrong with the renewal: a schedule in place whose command this installation
/// would not write (an older cdeck's, or one that leans on `PATH`), or no run for two
/// intervals, by the daemon or the schedule. Each is a sentence for a warning.
#[must_use]
pub fn schedule_problems(
    schedule: &ScheduleStatus,
    state: &RenewState,
    home: &Home,
    now_ms: f64,
) -> Vec<String> {
    let mut problems = Vec::new();
    if schedule.installed && !schedule.current {
        problems.push(
            "The schedule runs a command that is not this installation's. `cdeck setup renewal` rewrites it."
                .to_owned(),
        );
    }
    // What has never run is timed from when it was scheduled, so a fresh schedule is not a problem yet.
    // With no login to keep and no schedule there is nothing to run for.
    let is_wanted = schedule.installed || !state.results.is_empty();
    let reference = state.last_run.clone().or_else(|| schedule.since.clone());
    if is_wanted
        && let Some(at) = reference.as_deref().and_then(iso_ms)
        && now_ms - at > 2.0 * RENEW_INTERVAL_MS
    {
        let since = state
            .last_run
            .clone()
            .unwrap_or_else(|| format!("it was scheduled ({})", reference.unwrap_or_default()));
        problems.push(format!(
            "The renewal has not run since {since}. The logs: {}.",
            home.root().join("logs").display()
        ));
    }
    problems
}

#[must_use]
pub fn renewal_value(manager: &Manager<'_>, home: &Home, now_ms: f64) -> Value {
    let schedule = manager.renewal_status();
    let state = RenewState::read(home);
    let problems = schedule_problems(&schedule, &state, home, now_ms);
    json!({
        "schedule": {
            "installed": schedule.installed,
            "mechanism": schedule.mechanism,
            "path": schedule.path.as_ref().map(|p| p.display().to_string()),
            "loaded": schedule.loaded,
            "current": schedule.current,
            "since": schedule.since,
        },
        "lastRun": state.last_run,
        "results": state.results,
        "quarantined": state.quarantined,
        "rotates": state.rotates,
        "problems": problems,
    })
}

/// `GET setup`: every part this area owns.
#[must_use]
pub fn status_value(manager: &Manager<'_>, home: &Home, now_ms: f64) -> Value {
    let services: Vec<Value> = EVERY
        .iter()
        .map(|d| service_value(&manager.status(d)))
        .collect();
    json!({ "services": services, "renewal": renewal_value(manager, home, now_ms) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schedule(current: bool, since: Option<&str>) -> ScheduleStatus {
        ScheduleStatus {
            installed: true,
            mechanism: "launchd",
            path: None,
            loaded: Some(true),
            current,
            since: since.map(str::to_owned),
        }
    }

    #[test]
    fn a_fresh_schedule_is_no_problem_and_a_silent_one_is() {
        let home = Home::at("/h");
        let now = iso_ms("2026-12-20T12:00:00.000Z").unwrap();
        let state = RenewState::default();
        assert_eq!(
            schedule_problems(
                &schedule(true, Some("2026-12-20T11:30:00.000Z")),
                &state,
                &home,
                now
            )
            .len(),
            0
        );
        let old = schedule_problems(
            &schedule(true, Some("2026-12-01T00:00:00.000Z")),
            &state,
            &home,
            now,
        );
        assert!(
            old[0].contains("has not run since it was scheduled (2026-12-01"),
            "{old:?}"
        );
        let ran = RenewState {
            last_run: Some("2026-12-20T11:00:00.000Z".into()),
            ..RenewState::default()
        };
        assert_eq!(
            schedule_problems(
                &schedule(true, Some("2026-12-01T00:00:00.000Z")),
                &ran,
                &home,
                now
            )
            .len(),
            0
        );
    }

    #[test]
    fn a_stale_command_and_an_absent_schedule() {
        let home = Home::at("/h");
        let state = RenewState::default();
        let outdated = schedule_problems(&schedule(false, None), &state, &home, 0.0);
        assert!(outdated[0].contains("not this installation's"));
        let absent = ScheduleStatus {
            installed: false,
            ..schedule(false, None)
        };
        assert_eq!(schedule_problems(&absent, &state, &home, 0.0).len(), 0);
        // The daemon alone renews: silence of two hours is told, but only where there is a login.
        let mut ran = RenewState {
            last_run: Some("2026-12-20T11:00:00.000Z".into()),
            ..RenewState::default()
        };
        let later = iso_ms("2026-12-20T13:00:01.000Z").unwrap();
        assert_eq!(schedule_problems(&absent, &ran, &home, later).len(), 0);
        ran.results
            .insert("work".into(), json!({ "state": "fresh" }));
        let silent = schedule_problems(&absent, &ran, &home, later);
        assert!(silent[0].contains("has not run since"), "{silent:?}");
    }
}
