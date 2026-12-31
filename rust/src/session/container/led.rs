//! A session's container from the outside: what is said in the session while it is made ready.

use std::sync::Arc;

use tokio::sync::mpsc::unbounded_channel;

use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::daemon::Daemon;
use crate::session::event::{Body, Fault, Opened};
use crate::session::ids::SessionId;
use crate::session::worker::{Dial, open};

/// Lead the session's container, and say in the session what takes long meanwhile.
pub async fn led(
    home: &Home,
    opened: &Opened,
    dial: &Dial,
    env: &Env,
) -> anyhow::Result<Option<Fault>> {
    let (tell, mut told) = unbounded_channel();
    let ahead = async {
        while let Some(text) = told.recv().await {
            let done = tell_ahead(home, &opened.id, dial, text).await;
            let _ = done.inspect_err(|error| tracing::warn!(%error, "it was not told"));
        }
    };
    let (led, ()) = tokio::join!(super::lead(home, opened, dial, env, tell), ahead);
    led
}

/// Say something in the session before its worker runs: only whoever holds the log can.
async fn tell_ahead(home: &Home, id: &SessionId, dial: &Dial, text: String) -> anyhow::Result<()> {
    let journal = open(home, id).await?;
    journal.append(Body::Told {
        key: "box".to_owned(),
        value: serde_json::Value::Null,
        text,
        quoted: None,
    })?;
    // Its worker takes the orders that come.
    let (daemon, _) = Daemon::of(Arc::new(journal));
    tokio::join!(daemon.clone().stay(dial.clone()), daemon.leave());
    Ok(())
}
