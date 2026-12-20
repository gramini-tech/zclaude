//! The jobs sync runs in the background: the watch, and one round for a caller that wants one.

use std::time::Duration;

use crate::model::env::Env;
use crate::model::paths::Home;

use crate::model::api::Client;
use crate::sync::drive::Drive;
use crate::sync::error::Result;
use crate::sync::ops::{connect, round_on};
use crate::sync::watch::{Deps, TICK_MS, Watch, notify_join};

/// Run the watch until sync is turned off (`zclaude sync watch`). Ends with `Ok` when sync is off,
/// so the service manager leaves the job down until `sync on` starts it again.
pub fn run_watch(home: &Home, env: &Env) -> Result<()> {
    let label = crate::model::router_state::hostname();
    if !crate::sync::state::read(home, &label)?.is_on() {
        return Ok(());
    }
    let connect_now = || -> Result<Option<Box<dyn Drive>>> {
        Ok(connect(home, env)?.map(|c| Box::new(c.drive) as Box<dyn Drive>))
    };
    let round = |drive: &dyn Drive| round_on(drive, home, env);
    let now = crate::model::time::now_ms;
    // A person is asked in two places: a system notification, and every open console and the editor, told now.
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
    while let Some(ms) = watch.next_wake_ms(TICK_MS) {
        std::thread::sleep(Duration::from_millis(u64::try_from(ms).unwrap_or(0)));
        watch.wake();
    }
    Ok(())
}
