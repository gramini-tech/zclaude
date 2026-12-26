//! The jobs sync runs in the background: the watch, and one round for a caller that wants one.
//! The watch owns the vault's writes from this machine (one writer), so the watcher of the
//! synced configuration lives here too: a local change runs a config-only round about two
//! seconds after the last edit, under the same lock as every other round.

use crate::model::api::Client;
use crate::model::env::Env;
use crate::model::keychain::SystemKeychain;
use crate::model::paths::Home;

use crate::sync::config::watch::Watcher;
use crate::sync::drive::Drive;
use crate::sync::error::Result;
use crate::sync::ops::{connect, round_on};
use crate::sync::watch::{Deps, TICK_MS, Watch, notify_join};

/// How long the watch waits before it asks a shut secure store again.
const SECRETS_PAUSE: std::time::Duration = std::time::Duration::from_secs(30);

/// Run the watch until sync is turned off (`cdeck sync watch`). Ends with `Ok` when sync is off,
/// so the service manager leaves the job down until `sync on` starts it again.
pub fn run_watch(home: &Home, env: &Env) -> Result<()> {
    let label = crate::model::router_state::hostname();
    if !crate::sync::state::read(home, &label)?.is_on() {
        return Ok(());
    }
    crate::former::adopt::await_secrets(home, env, &SystemKeychain, SECRETS_PAUSE);
    let connect_now = || -> Result<Option<Box<dyn Drive>>> {
        Ok(connect(home, env)?.map(|c| Box::new(c.drive) as Box<dyn Drive>))
    };
    let round = |drive: &dyn Drive| round_on(drive, home, env);
    let now = crate::model::time::now_ms;
    // A person is asked in two places: a system notification, and every open console and the
    // editor, told now.
    let announce = |label: &str, code: &str| {
        notify_join(label, code);
        if let Ok(client) = Client::connect(home) {
            let _ = client.post("sync/changed", &serde_json::json!({}));
        }
    };
    let mut watch = Watch::resume(Deps {
        home,
        env,
        connect: &connect_now,
        round: &round,
        now: &now,
        notify: &announce,
        label,
    })?;
    watch.send(crate::sync::watch::Event::Start);
    let config = Watcher::start(env);
    loop {
        let Some(ms) = watch.next_wake_ms(TICK_MS) else {
            if watch.stopped() {
                return Ok(());
            }
            std::thread::sleep(crate::sync::config::watch::SLICE);
            continue;
        };
        let mut waited = 0_u64;
        while waited < u64::try_from(ms).unwrap_or(0) {
            std::thread::sleep(crate::sync::config::watch::SLICE);
            waited += u64::try_from(crate::sync::config::watch::SLICE.as_millis()).unwrap_or(250);
            if let Some(config) = &config
                && config.due(crate::model::time::now_ms())
            {
                config.done();
                match crate::sync::config::config_changed(home, env) {
                    Ok(outcome) if !outcome.is_empty() => tracing::info!(
                        applied = outcome.applied.len(),
                        pushed = outcome.pushed,
                        "configuration change sent"
                    ),
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(%error, "the configuration round failed; the next tick carries it");
                    }
                }
            }
        }
        watch.wake();
    }
}
