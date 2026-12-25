//! The daemon's ranker (owner, 20 Dec 2026: "set internal reset timers that fire whenever a
//! reset event happens on any of the profiles ... not just a periodic check", and "all the
//! events should update the internal state which is what the cli or vscode extensions should
//! show as live data"). Every request reads the snapshot this keeps; `api/state` and the
//! `ranking` event on `api/events` show it.

use std::sync::Arc;

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::router::machine::Machine;
use crate::router::server::Router;

/// The longest the ranker waits between looks at the wall clock: the monotonic clock
/// stands still while the Mac sleeps, so a timer set for a reset hours away is checked
/// against the wall clock, and a wake from sleep re-ranks at once.
const WALL_CHECK: std::time::Duration = std::time::Duration::from_secs(60);
/// Without a platform file watcher the ranker re-reads the machine this often.
const NO_WATCHER: std::time::Duration = std::time::Duration::from_secs(30);
/// Past a timed event by this much before re-ranking, so the event has happened.
const PAST: u64 = 50;

/// The ranker (owner, 20 Dec 2026: re-rank on events, never on a poll). It re-reads the
/// machine and re-ranks when a file the ranking reads changes (the watcher's wake), when a
/// penalty starts, when the next window resets, a refresh token expires or a penalty ends,
/// and after a wake from sleep. Each pass stores the snapshot every request reads, reloads
/// the route table when its file changed, and announces a changed standing on `api/events`.
pub async fn run(router: Arc<Router>, machine: Arc<Machine>, home: Home, watching: bool) {
    let mut table_mtime = None;
    let mut files = None;
    let mut announced = serde_json::Value::Null;
    loop {
        let mtime = modified(&home.route_table());
        // A state file written outside the API (the sync job, another cdeck) changes what the
        // pages show without moving the ranking: announce it, so no client has to poll for it.
        let now_files = state_files(&home);
        if files.as_ref().is_some_and(|before| *before != now_files) {
            router
                .control
                .events
                .emit(serde_json::json!({ "kind": "files" }));
        }
        files = Some(now_files);
        if mtime != table_mtime {
            table_mtime = mtime;
            let loaded = crate::model::route_table::RouteTable::load(&home.route_table());
            router
                .routing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .table = loaded.table;
        }
        let reader = Arc::clone(&machine);
        let mut due = None;
        if let Ok(snapshot) = tokio::task::spawn_blocking(move || reader.snapshot()).await {
            let now = crate::model::time::now_ms().unsigned_abs();
            let mut view = {
                let mut routing = router
                    .routing
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                routing.snapshot = snapshot;
                crate::router::server::ranking(&routing, now)
            };
            due = view.get("nextEvent").and_then(serde_json::Value::as_u64);
            let at = view.as_object_mut().and_then(|v| v.remove("at"));
            if view != announced {
                announced = view.clone();
                if let (Some(fields), Some(at)) = (view.as_object_mut(), at) {
                    fields.insert("kind".into(), "ranking".into());
                    fields.insert("at".into(), at);
                }
                router.control.events.emit(view);
            }
        }
        wait(&router, due, watching).await;
    }
}

fn modified(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// When each state file the pages show last changed: the route table, the registry, the off
/// marker, the account choice (`None`: absent).
fn state_files(home: &Home) -> [Option<std::time::SystemTime>; 4] {
    [
        modified(&home.route_table()),
        modified(&home.registry()),
        modified(&home.off_marker()),
        modified(&crate::model::active::file(home)),
    ]
}

/// Until the next reason to re-rank: a wake, the timed event `due` (wall-clock ms), or a
/// wake from sleep (the wall clock ran ahead of the monotonic one).
async fn wait(router: &Router, due: Option<u64>, watching: bool) {
    let cap = if watching { WALL_CHECK } else { NO_WATCHER };
    loop {
        let now = crate::model::time::now_ms().unsigned_abs();
        let left = due.map_or(cap, |at| {
            std::time::Duration::from_millis(at.saturating_sub(now) + PAST).min(cap)
        });
        let started = std::time::Instant::now();
        tokio::select! {
            () = router.rerank.notified() => return,
            () = tokio::time::sleep(left) => {}
        }
        let after = crate::model::time::now_ms().unsigned_abs();
        let slept = after.saturating_sub(now);
        let ran = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if !watching || due.is_some_and(|at| after >= at) || slept > ran + 5_000 {
            return;
        }
    }
}

/// One watcher: every sharing profile follows the global settings and links, and a change
/// to a file the ranking reads wakes the ranker; then the ranker and the keeper start.
#[must_use]
pub fn start(
    router: &Arc<Router>,
    machine: Arc<Machine>,
    home: &Home,
) -> Option<std::thread::JoinHandle<()>> {
    let wake = Arc::clone(&router.rerank);
    let following = crate::accounts::follow::start(
        home.clone(),
        &Env::process(),
        Box::new(move || wake.notify_one()),
    );
    tokio::spawn(run(
        Arc::clone(router),
        Arc::clone(&machine),
        home.clone(),
        following.is_some(),
    ));
    tokio::spawn(keep(Arc::clone(router), machine, home.clone()));
    following
}

/// What the router keeps outside the ranking: the conversations' cache affinity saved every
/// 30 s, the accounts' model lists every 6 h (a new account's within minutes).
async fn keep(router: Arc<Router>, machine: Arc<Machine>, home: Home) {
    let mut tick: u64 = 0;
    loop {
        let reader = Arc::clone(&machine);
        let whole = tick.is_multiple_of(720);
        if whole || tick.is_multiple_of(10) {
            let wake = Arc::clone(&router.rerank);
            tokio::task::spawn_blocking(move || {
                let mut came = reader.refresh_catalogues(!whole);
                reader.refresh_model_facts();
                came |= reader.refresh_account_models(!whole);
                if came {
                    wake.notify_one();
                }
            });
        }
        if tick.is_multiple_of(10) {
            machine.refresh_harness_usage();
            // Every 5 min: usage polled by the daemon itself, then the ranking woken to read it.
            let (home_now, env_now, wake) = (
                home.clone(),
                crate::model::env::Env::process(),
                Arc::clone(&router.rerank),
            );
            tokio::task::spawn_blocking(move || {
                crate::ops::usage::poll_for_ranking(&home_now, &env_now);
                wake.notify_one();
            });
        }
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        // Serialized under the routing lock every request takes; written outside it, off the runtime.
        let bindings = router
            .routing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .affinity
            .changed();
        let file = home.router_dir().join("affinity.json");
        let saver = Arc::clone(&machine);
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(text) = bindings {
                crate::router::affinity::write(&file, &text);
            }
            saver.save_pace();
        })
        .await;
        tick += 1;
    }
}

#[cfg(test)]
#[path = "ranker_tests.rs"]
mod tests;
