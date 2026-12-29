//! An agent elsewhere that speaks A2A (`Agent2Agent`, by its versions 1.0 and 0.3), taken as a server
//! with one tool: so it is approved, signed in to, found and called like any other. What it is asked
//! runs there as a task. That is looked after by asking how it stands, so nothing depends on a line
//! that stays open, and a task that takes longer than a call goes on.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;
use tokio::time::Instant;
use url::Url;

use super::inbox::{Inbox, Said};
use super::server::Http;
use super::web::{Headers, Web, whole};
use super::{Host, McpError};
use task::Task;
use words::{Interface, Words};

mod task;
#[cfg(test)]
#[cfg(unix)]
mod tests;
mod words;

/// How its state is asked for: soon at first, then ever less often.
const SOON: Duration = Duration::from_millis(500);
const SELDOM: Duration = Duration::from_secs(10);
/// So many times in a row it may not answer before it is said that it is lost.
const LOST: usize = 5;
/// What the person is asked under when it needs something of theirs.
const GRANT: &str = "grant";

pub struct Remote {
    name: String,
    about: Http,
    host: Arc<dyn Host>,
    inbox: Arc<Inbox>,
    /// How long one call may wait for it.
    limit: Duration,
    known: OnceCell<Arc<Known>>,
}

/// An agent whose card was read.
struct Known {
    web: Web,
    speaks: Interface,
    tool: Value,
    next: AtomicU64,
}

/// A task that somebody waits for. It is called off when they do not any more.
struct Going {
    agent: Arc<Known>,
    task: Option<String>,
}

/// What a call wants of the agent.
struct Asked {
    /// Nothing where the person was asked for something: that is not said twice.
    message: Option<String>,
    context: Option<String>,
    task: Option<String>,
    /// What the person said, if they were asked.
    is_granted: Option<bool>,
}

impl Asked {
    fn of(params: &Value) -> Self {
        let granted = params.pointer(&format!("/inputResponses/{GRANT}/action"));
        let is_granted = granted.map(|action| action == "accept");
        let input = params.get("arguments").unwrap_or(&Value::Null);
        let thread = params.get("requestState").or_else(|| input.get("thread"));
        let text = |of: Option<&Value>, key: &str| Some(of?.get(key)?.as_str()?.to_owned());
        Self {
            message: text(Some(input), "message").filter(|_| is_granted.is_none()),
            context: text(thread, "context"),
            task: text(thread, "task"),
            is_granted,
        }
    }
}

impl Drop for Going {
    fn drop(&mut self) {
        let here = tokio::runtime::Handle::try_current();
        if let (Some(task), Ok(here)) = (self.task.take(), here) {
            let agent = Arc::clone(&self.agent);
            here.spawn(async move { agent.about(|words| words.cancel, &task).await });
        }
    }
}

impl Remote {
    /// `limit` is that of a call, which has to end before whoever waits for it gives it up.
    pub fn new(
        name: &str,
        about: &Http,
        limit: Duration,
        host: Arc<dyn Host>,
        inbox: Arc<Inbox>,
    ) -> Self {
        Self {
            name: name.to_owned(),
            about: about.clone(),
            host,
            inbox,
            limit: limit.mul_f32(0.9),
            known: OnceCell::new(),
        }
    }

    /// The answer to a request, as a server of tools gives it.
    pub async fn ask(&self, request: &Value) -> Said {
        let known = self.known.get_or_try_init(|| self.met()).await?;
        match request.get("method").and_then(Value::as_str) {
            Some("server/discover" | "initialize") => {
                Ok(json!({ "capabilities": { "tools": {} } }))
            }
            Some("tools/list") => Ok(json!({ "tools": [known.tool] })),
            Some("tools/call") => {
                let params = request.get("params").unwrap_or(&Value::Null);
                Arc::clone(known).called(params, self.limit).await
            }
            _ => Err(McpError::Said {
                code: -32601,
                message: "an agent offers no such thing".to_owned(),
            }),
        }
    }

    fn web(&self, about: &Http) -> Result<Web, McpError> {
        let (host, inbox) = (Arc::clone(&self.host), Arc::clone(&self.inbox));
        Web::new(&self.name, about, None, host, inbox)
    }

    /// Read its card, at the address that was given or where such a card usually is.
    async fn met(&self) -> Result<Arc<Known>, McpError> {
        let own = words::address(&self.about.url)?;
        let usual = own.join(words::CARD).map(String::from);
        let usual = usual.unwrap_or_default();
        let card = match self.card(&self.about.url).await {
            Ok(card) => card,
            // What was wrong at the address that the person gave says more.
            Err(why) => self.card(&usual).await.map_err(|_| why)?,
        };
        let speaks = Interface::of(&card)?;
        self.may_go_to(&speaks.url, &own)?;
        let there = Http {
            url: speaks.url.clone(),
            ..self.about.clone()
        };
        Ok(Arc::new(Known {
            web: self.web(&there)?,
            tool: words::tool(&card),
            speaks,
            next: AtomicU64::new(1),
        }))
    }

    /// Whether what the person gave for `own` may be sent to the address on the card.
    fn may_go_to(&self, url: &str, own: &Url) -> Result<(), McpError> {
        let has_key = !self.about.headers.is_empty() || self.about.helper.is_some();
        if has_key && words::address(url)?.origin() != own.origin() {
            return Err(McpError::Gone(format!(
                "its card sends calls to {url}, and a key for {own} goes nowhere else"
            )));
        }
        Ok(())
    }

    async fn card(&self, at: &str) -> Said {
        let web = self.web(&self.about)?;
        let ask = || web.client.get(at).header("accept", "application/json");
        let response = web.sent(&ask, &Headers::new()).await?;
        let status = response.status();
        let body = whole(response).await?;
        let card = serde_json::from_slice(&body).ok();
        let card = card.filter(|card| status.is_success() && Interface::of(card).is_ok());
        card.ok_or_else(|| McpError::Gone(format!("there is no card of an agent at {at}")))
    }
}

impl Known {
    async fn rpc(&self, method: &str, mut params: Map<String, Value>) -> Said {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let tenant = self.speaks.tenant.as_ref();
        params.extend(tenant.map(|tenant| ("tenant".to_owned(), tenant.as_str().into())));
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let version = self.speaks.words.version.to_owned();
        let headers = [("a2a-version".to_owned(), version)].into();
        self.web.ask(id, &message, &headers).await
    }

    /// Something about a task: how it stands, or that it is called off.
    async fn about(&self, what: fn(&Words) -> &'static str, task: &str) -> Result<Task, McpError> {
        let params = Map::from_iter([("id".to_owned(), task.into())]);
        let said = self.rpc(what(self.speaks.words), params).await?;
        Ok(Task::of(said))
    }

    /// Have it do what `params` say, and wait until it is done or needs something.
    async fn called(self: Arc<Self>, params: &Value, limit: Duration) -> Said {
        let asked = Asked::of(params);
        if let (Some(false), Some(task)) = (asked.is_granted, &asked.task) {
            let _ = self.about(|words| words.cancel, task).await;
            return Ok(task::refused());
        }
        let is_granted = asked.is_granted.is_some();
        let now = self.begun(asked).await?;
        self.awaited(now, is_granted, limit).await
    }

    /// Say what there is to say, else look how the task stands.
    async fn begun(&self, asked: Asked) -> Result<Task, McpError> {
        match (asked.message, asked.task) {
            (Some(message), task) => {
                let said = self.speaks.words.said(&message, asked.context, task);
                Ok(Task::of(self.rpc(self.speaks.words.send, said).await?))
            }
            (None, Some(task)) => self.about(|words| words.get, &task).await,
            (None, None) => Err(McpError::Said {
                code: -32602,
                message: "say something in `message`".to_owned(),
            }),
        }
    }

    /// Wait until the task is done or needs something. Whoever stops waiting calls it off.
    async fn awaited(self: Arc<Self>, now: Task, is_granted: bool, limit: Duration) -> Said {
        let (until, mut wait, mut lost) = (Instant::now() + limit, SOON, 0);
        let mut now = now;
        let mut going = Going {
            agent: Arc::clone(&self),
            task: now.id.clone(),
        };
        while let Some(task) = now.at_work(is_granted) {
            if Instant::now() + wait > until {
                break;
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(SELDOM);
            match self.about(|words| words.get, task).await {
                Ok(newer) => (now, lost) = (newer, 0),
                Err(why) if lost + 1 == LOST => {
                    going.task = None;
                    return Ok(now.lost(&why));
                }
                Err(_) => lost += 1,
            }
        }
        going.task = None;
        Ok(now.told(is_granted))
    }
}
