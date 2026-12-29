//! One MCP server of a session: what it offers, and the program when it runs.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde_json::Value;

use super::locked;
use super::way::Way;
use crate::model::pool::blocking;
use crate::native::cancel::Cancel;
use crate::native::files;
use crate::native::gate::act::real;
use crate::native::mcp::{Card, Client, Host, McpError, Person, Server, mark};

/// A server that nobody has asked for this long is stopped.
const IDLE: Duration = Duration::from_secs(600);
/// How often that is looked at.
const LOOK: Duration = Duration::from_secs(30);

pub struct Slot {
    pub server: Server,
    way: Arc<Way>,
    /// Where what it offers is remembered.
    remembered: PathBuf,
    pub card: Mutex<Option<Card>>,
    /// Held while it starts, so that it starts once.
    pub client: tokio::sync::Mutex<Option<Arc<Client>>>,
    trouble: Mutex<Option<McpError>>,
}

/// What a server offers, as it was remembered in `cache`.
#[must_use]
pub fn remembered(server: &Server, cache: &std::path::Path) -> Option<Card> {
    let bytes = std::fs::read(file(server, cache)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn file(server: &Server, cache: &std::path::Path) -> PathBuf {
    cache.join(format!("{}.json", mark(server)))
}

impl Slot {
    /// One that was never seen starts at once, beside everything else.
    #[must_use]
    pub fn new(server: Server, way: Arc<Way>) -> Arc<Self> {
        let card = remembered(&server, &way.cache);
        let is_new = card.is_none();
        let slot = Arc::new(Self {
            remembered: file(&server, &way.cache),
            server,
            way,
            card: Mutex::new(card),
            client: tokio::sync::Mutex::default(),
            trouble: Mutex::default(),
        });
        if is_new {
            slot.begin();
        }
        slot
    }

    /// Start it beside everything else.
    fn begin(self: &Arc<Self>) {
        let slot = Arc::clone(self);
        tokio::spawn(async move { slot.client().await.map(|_| ()) });
    }

    /// Start it anew, whatever stood in its way; what it offers now, or why it does not run.
    pub async fn again(self: &Arc<Self>) -> Result<Card, McpError> {
        *self.client.lock().await = None;
        Ok(self.client().await?.card())
    }

    /// Whether the person has to sign in to it.
    pub fn wants_sign_in(&self) -> bool {
        matches!(&*locked(&self.trouble), Some(McpError::SignIn))
    }

    /// They may have signed in since: look, beside everything else.
    pub fn look_again(self: &Arc<Self>) {
        if self.wants_sign_in() {
            self.begin();
        }
    }

    pub fn stands(&self) -> String {
        if let Some(trouble) = &*locked(&self.trouble) {
            return trouble.to_string();
        }
        match &*locked(&self.card) {
            Some(card) => format!("{} tools", card.tools.len()),
            None => "starting".to_owned(),
        }
    }

    /// The running server, for a call. A stop is heard also while it starts.
    pub async fn ready(self: &Arc<Self>, cancel: &Cancel) -> Result<Arc<Client>, McpError> {
        let client = self.client();
        tokio::select! {
            client = client => client,
            () = cancel.cancelled() => Err(McpError::Stopped),
        }
    }

    /// Call a tool of it. One that has ended since it was used is started again, once.
    pub async fn call(
        self: &Arc<Self>,
        tool: &str,
        input: &Value,
        cancel: &Cancel,
        person: &dyn Person,
    ) -> Result<Value, McpError> {
        let mut said = Err(McpError::Stopped);
        for _ in 0..2 {
            let client = self.ready(cancel).await?;
            said = client.call(tool, input, cancel, person).await;
            if !matches!(said, Err(McpError::Gone(_))) || cancel.is_cancelled() {
                break;
            }
        }
        if said == Err(McpError::SignIn) {
            *locked(&self.trouble) = Some(McpError::SignIn);
        }
        said
    }

    /// The running server, started if need be.
    async fn client(self: &Arc<Self>) -> Result<Arc<Client>, McpError> {
        let mut client = self.client.lock().await;
        if let Some(running) = client.as_ref().filter(|c| !c.is_gone()) {
            return Ok(Arc::clone(running));
        }
        *client = None;
        let host: Arc<dyn Host> = Arc::clone(&self.way) as _;
        let started = match Client::start(&self.server, host).await {
            Ok(started) => Arc::new(started),
            Err(error) => {
                *locked(&self.trouble) = Some(error.clone());
                return Err(error);
            }
        };
        *locked(&self.trouble) = None;
        self.remember(started.card()).await;
        *client = Some(Arc::clone(&started));
        drop(client);
        tokio::spawn(look_after(Arc::downgrade(self), Arc::downgrade(&started)));
        Ok(started)
    }

    async fn remember(&self, card: Card) {
        if locked(&self.card).as_ref() == Some(&card) {
            return;
        }
        let at = self.remembered.clone();
        *locked(&self.card) = Some(card.clone());
        let write = move || {
            let bytes = serde_json::to_vec(&card)?;
            std::fs::create_dir_all(at.parent().unwrap_or(&at))?;
            files::write(&real(&at), &bytes)
        };
        if let Err(error) = blocking(write).await {
            tracing::debug!(%error, "what a server offers is not remembered");
        }
    }

    /// Stop it when nobody has used it for long; whether it stopped, or another runs by now.
    async fn is_over(&self, looked_after: &Weak<Client>) -> bool {
        let mut client = self.client.lock().await;
        let Some(running) = client.as_ref() else {
            return true;
        };
        if !std::ptr::eq(Arc::as_ptr(running), looked_after.as_ptr()) {
            return true;
        }
        // In use by a call that runs, or used just now.
        let is_used = Arc::strong_count(running) > 1 || running.idle() < IDLE;
        if !is_used {
            *client = None;
        }
        !is_used
    }
}

/// Learn anew what a server offers when it says that this has changed, and stop it when nobody
/// uses it any more.
async fn look_after(slot: Weak<Slot>, client: Weak<Client>) {
    loop {
        let Some(running) = client.upgrade() else {
            return;
        };
        let has_changed = tokio::time::timeout(LOOK, running.changed()).await.is_ok();
        let learned = has_changed && running.learn().await == Ok(true);
        let card = learned.then(|| running.card());
        drop(running);
        let Some(slot) = slot.upgrade() else { return };
        if let Some(card) = card {
            slot.remember(card).await;
        }
        if slot.is_over(&client).await {
            return;
        }
    }
}
