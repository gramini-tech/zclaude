//! A server that runs: what it offers, and calls of it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::task::JoinSet;

use super::card::{Card, RESOURCE, RESOURCES, offer, prompt, resource_tools};
use super::inbox::Said;
use super::server::Server;
use super::streams::{listen, open_door};
use super::talk::{Era, Talk, Waiting, Wire, hello};
use super::web::Web;
use super::{CALL, Host, LEGACY, MODERN_ERRORS, McpError, PROBE, Person, START, locked};
use crate::native::cancel::Cancel;

/// A server that never ends a list, or never stops asking, is cut off.
const ROUNDS: usize = 50;

pub struct Client {
    talk: Talk,
    /// How long a call may take.
    limit: Duration,
    /// What it says that it can do.
    can: Value,
    card: Mutex<Card>,
    /// What listens to it, for as long as this is there.
    tasks: JoinSet<()>,
}

impl Client {
    /// Start `server` and learn what it offers.
    pub async fn start(server: &Server, host: Arc<dyn Host>) -> Result<Self, McpError> {
        let mut talk = Talk::open(server, host).await?;
        let mut tasks = JoinSet::new();
        let mut about = greet(&mut talk, &mut tasks).await?;
        let words = about.get("instructions").and_then(Value::as_str);
        let card = Card {
            instructions: words.unwrap_or_default().to_owned(),
            ..Card::default()
        };
        let can = about.get_mut("capabilities").map(Value::take);
        let mut client = Self {
            talk,
            limit: server.limit.unwrap_or(CALL),
            can: can.unwrap_or_default(),
            card: Mutex::new(card),
            tasks,
        };
        client.learn().await?;
        client.listen();
        Ok(client)
    }

    /// What it offers, as it said last.
    #[must_use]
    pub fn card(&self) -> Card {
        locked(&self.card).clone()
    }

    /// Hear from it when what it offers changes.
    fn listen(&mut self) {
        let wanted = changes(&self.can);
        if wanted.is_empty() {
            return;
        }
        let asks = (self.talk.era == Era::Modern).then(|| {
            let params = json!({ "notifications": wanted });
            self.talk.message("subscriptions/listen", params).1
        });
        match (&self.talk.wire, asks) {
            (Wire::Pipes(pipes), Some(asks)) => pipes.say(&asks),
            (Wire::Web(web), asks) if !web.place.is_sse() => {
                let asks = asks.map(|asks| {
                    let headers = self.talk.headers(&asks, None);
                    (asks, headers)
                });
                self.tasks.spawn(listen(Arc::clone(web), asks));
            }
            _ => {}
        }
    }

    /// Ask what it offers; whether that is something else than before.
    pub async fn learn(&self) -> Result<bool, McpError> {
        let has = |what: &str| self.can.get(what).is_some();
        let tools = match self.all("tools/list", "tools").await {
            Err(McpError::Said { .. }) if !has("tools") => vec![],
            tools => tools?,
        };
        let prompts = if has("prompts") {
            self.all("prompts/list", "prompts").await
        } else {
            Ok(vec![])
        };
        let mut new = Card {
            tools: tools.iter().filter_map(offer).collect(),
            prompts: prompts.iter().flatten().filter_map(prompt).collect(),
            instructions: locked(&self.card).instructions.clone(),
        };
        if has("resources") {
            let ours = resource_tools().into_iter();
            let ours: Vec<_> = ours.filter(|t| new.tool(&t.name).is_none()).collect();
            new.tools.extend(ours);
        }
        let old = std::mem::replace(&mut *locked(&self.card), new.clone());
        Ok(old != new)
    }

    /// Every page of a list.
    async fn all(&self, method: &str, what: &str) -> Result<Vec<Value>, McpError> {
        let mut all = Vec::new();
        let mut params = json!({});
        for _ in 0..ROUNDS {
            let mut page = self.talk.ask(method, params, START).await?;
            if let Some(Value::Array(some)) = page.get_mut(what).map(Value::take) {
                all.extend(some);
            }
            match page.get("nextCursor") {
                None | Some(Value::Null) => break,
                Some(cursor) => params = json!({ "cursor": cursor }),
            }
        }
        Ok(all)
    }

    /// Call one of its tools; the whole result.
    pub async fn call(
        &self,
        tool: &str,
        input: &Value,
        cancel: &Cancel,
        person: &dyn Person,
    ) -> Said {
        let offer = locked(&self.card).tool(tool).cloned();
        let asks = offer.as_ref().and_then(|offer| offer.asks.as_deref());
        if asks == Some(RESOURCES) {
            let resources = self.all(RESOURCES, "resources").await?;
            let made = self.all("resources/templates/list", "resourceTemplates");
            let made = made.await.unwrap_or_default();
            return Ok(json!({ "resources": resources, "templates": made }));
        }
        let waiting = self.waits(cancel, person);
        if let Some(method) = asks {
            return wanted(&self.talk, method, input.clone(), None, &waiting).await;
        }
        let params = json!({ "name": tool, "arguments": input });
        let schema = offer.as_ref().map(|offer| &offer.input);
        wanted(&self.talk, "tools/call", params, schema, &waiting).await
    }

    const fn waits<'a>(&self, cancel: &'a Cancel, person: &'a dyn Person) -> Waiting<'a> {
        Waiting {
            limit: self.limit,
            cancel,
            person: Some(person),
        }
    }

    /// What a resource holds.
    pub async fn read(&self, uri: &str, cancel: &Cancel, person: &dyn Person) -> Said {
        let (params, waiting) = (json!({ "uri": uri }), self.waits(cancel, person));
        wanted(&self.talk, RESOURCE, params, None, &waiting).await
    }

    /// One of its prompts, with `given` for what it takes.
    pub async fn prompt(
        &self,
        name: &str,
        given: &Map<String, Value>,
        cancel: &Cancel,
        person: &dyn Person,
    ) -> Said {
        let params = json!({ "name": name, "arguments": given });
        let waiting = self.waits(cancel, person);
        wanted(&self.talk, "prompts/get", params, None, &waiting).await
    }

    /// How long nobody has asked it anything.
    #[must_use]
    pub fn idle(&self) -> Duration {
        self.talk.idle()
    }

    #[must_use]
    pub fn is_gone(&self) -> bool {
        self.talk.inbox.is_closed()
    }

    /// Until what it offers is something else than before.
    pub async fn changed(&self) {
        self.talk.inbox.changed.notified().await;
    }
}

/// Which changes of what it offers a server tells of, in the words by which they are asked for.
fn changes(can: &Value) -> Map<String, Value> {
    let known = [
        ("/tools/listChanged", "toolsListChanged"),
        ("/prompts/listChanged", "promptsListChanged"),
        ("/resources/listChanged", "resourcesListChanged"),
    ];
    let told = known
        .iter()
        .filter(|(at, _)| can.pointer(at) == Some(&Value::Bool(true)));
    told.map(|(_, word)| ((*word).to_owned(), true.into()))
        .collect()
}

/// Find out which way a server speaks; what it says about itself.
async fn greet(talk: &mut Talk, tasks: &mut JoinSet<()>) -> Result<Value, McpError> {
    if talk.web().is_none_or(|web| !web.place.is_sse()) {
        match talk.ask("server/discover", json!({}), PROBE).await {
            // A modern one that knows no `discover` says so in a modern way.
            Err(McpError::Said { code, .. }) if MODERN_ERRORS.contains(&code) => {
                return Ok(json!({ "capabilities": { "tools": {} } }));
            }
            said @ (Ok(_) | Err(McpError::Gone(_) | McpError::SignIn)) => return said,
            Err(_) => {}
        }
    }
    talk.era = Era::Legacy;
    let web = talk.web().cloned();
    let about = greeted(talk, web.as_ref(), tasks).await?;
    if let Some(web) = &web {
        let version = about.get("protocolVersion").and_then(Value::as_str);
        web.place.speaks(version.unwrap_or(LEGACY));
    }
    let message = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    talk.say(&message).await;
    Ok(about)
}

/// Greet a server of an older kind; over the stream of the oldest where it wants that.
async fn greeted(talk: &Talk, web: Option<&Arc<Web>>, tasks: &mut JoinSet<()>) -> Said {
    if let Some(web) = web {
        web.place.speaks(LEGACY);
        if web.place.is_sse() {
            open_door(web, tasks).await?;
        }
    }
    let about = talk.ask("initialize", hello(), START).await;
    // One that takes no messages at its address may be of the oldest kind.
    let is_older = matches!(
        about,
        Err(McpError::Http {
            status: 400 | 404 | 405,
            ..
        })
    );
    if let Some(web) = web.filter(|web| is_older && !web.place.is_sse())
        && open_door(web, tasks).await.is_ok()
    {
        return talk.ask("initialize", hello(), START).await;
    }
    about
}

/// Ask for something that the server may have questions about, until it has none.
async fn wanted(
    talk: &Talk,
    method: &str,
    params: Value,
    input: Option<&Value>,
    waiting: &Waiting<'_>,
) -> Said {
    let mut params = params;
    for _ in 0..ROUNDS {
        let said = talk.send(method, params.clone(), input, waiting).await?;
        if said.get("resultType").and_then(Value::as_str) != Some("input_required") {
            return Ok(said);
        }
        let answers = answers(talk, &said, waiting.person).await;
        if waiting.cancel.is_cancelled() {
            return Err(McpError::Stopped);
        }
        if let Some(again) = params.as_object_mut() {
            again.insert("inputResponses".to_owned(), answers.into());
            again.shift_remove("requestState");
            let state = said.get("requestState").cloned();
            again.extend(state.map(|state| ("requestState".to_owned(), state)));
        }
    }
    Err(McpError::Cut(format!(
        "it asked {ROUNDS} times and gave no answer"
    )))
}

/// The answers to all that a server wants to know before it goes on.
async fn answers(talk: &Talk, said: &Value, person: Option<&dyn Person>) -> Map<String, Value> {
    let mut answers = Map::new();
    let asked = said.get("inputRequests").and_then(Value::as_object);
    for (key, request) in asked.into_iter().flatten() {
        if let Some(person) = person {
            answers.insert(key.clone(), talk.answered(request, person).await);
        }
    }
    answers
}
