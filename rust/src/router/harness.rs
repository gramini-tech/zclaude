//! A research subagent served by an agent of its own: the router does not forward the request,
//! it hands the subagent's whole task to the login's agent in a session, and answers Claude Code
//! with what that session says as one Anthropic message.
//!
//! The terms of such a plan allow the unmodified program as a subagent of another harness and
//! forbid a raw model proxy, so this never relays call by call: Claude Code's tool definitions
//! are not forwarded, the agent uses its own tools and may only read, and one request becomes
//! one turn (one ledger row). The reply streams while the turn runs, with a `ping` on each quiet
//! heartbeat so the connection is not taken for dead.
//!
//! The session is one like any other: it is on the deck, and its log is all there is to know of
//! it. A follow-up of the same subagent (the same `x-claude-code-agent-id`) goes on in it.
//!
//! Before the first output the task may be refused (no such login, a working directory that is
//! not on this machine, a sign-in needed, the agent dying): the attempt loop then moves to the
//! next target. After output began there is no hand-off, and a failure is an `error` event.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderValue};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::harness::agent::{HarnessLogin, is_signed_out};
use crate::model::api::ApiError;
use crate::model::paths::Home;
use crate::model::pool::blocking;
use crate::providers::Unsupported;
use crate::providers::translate::{Blocks, Usage, frame, stream_error};
use crate::router::attempt::{EventStream, Upstream};
use crate::router::sessions::http::off;
use crate::router::sessions::{Following, Given, Open, Piece, Sessions};
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Event, Fault, Part, Stop, TurnEnd};
use crate::session::ground::Ground;
use crate::session::ids::{ItemId, OrderId, SessionId};
use crate::session::live::{Delta, DeltaOf};
use crate::session::log;
use crate::session::options::MODE;
use crate::session::order::What;

/// Claude Code's subagent id header.
pub const AGENT_HEADER: &str = "x-claude-code-agent-id";
/// Who gives the orders, as the session's log names them.
const AT: &str = "router";
/// A refused login sits out this long when it needs the owner (a sign-in), or this long when
/// the agent could not be run.
const SIGN_IN_SIT_OUT_MS: u64 = 600_000;
const DOWN_SIT_OUT_MS: u64 = 60_000;

/// What a task needs of the machine.
pub struct Host {
    pub home: Home,
    pub machine: String,
    /// The directory a task runs in when the request names none.
    pub cwd: PathBuf,
    pub sessions: Arc<Sessions>,
    /// How long a task may be quiet before the client is told that it is still at work.
    pub heartbeat: Duration,
}

/// Why a task was not started, and for how long the login sits out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub why: String,
    pub sit_out_ms: Option<u64>,
}

impl Refused {
    fn plain(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            sit_out_ms: None,
        }
    }

    fn down(why: impl Into<String>, ms: u64) -> Self {
        Self {
            why: why.into(),
            sit_out_ms: Some(ms),
        }
    }

    /// The task came to nothing before it said anything.
    fn failed(login: &str, fault: &Fault) -> Self {
        let ms = if is_signed_out(fault) {
            SIGN_IN_SIT_OUT_MS
        } else {
            DOWN_SIT_OUT_MS
        };
        Self::down(format!("login {login}: {} {}", fault.what, fault.next), ms)
    }
}

impl From<ApiError> for Refused {
    fn from(error: ApiError) -> Self {
        Self::down(error.message, DOWN_SIT_OUT_MS)
    }
}

impl Host {
    #[must_use]
    pub fn new(home: Home, cwd: PathBuf, sessions: Arc<Sessions>) -> Self {
        Self {
            home,
            machine: crate::model::router_state::hostname(),
            cwd,
            sessions,
            heartbeat: Duration::from_secs(15),
        }
    }

    /// The session a subagent's task runs in on a login. Named by both, so that it is found again
    /// with nothing stored.
    pub(crate) fn session_of(subagent: &str, login: &HarnessLogin) -> SessionId {
        let name = json!([subagent, login.agent, login.profile]).to_string();
        let digest = crate::model::paths::hex(&Sha256::digest(name));
        SessionId::from(digest.get(..32).unwrap_or(&digest))
    }

    /// Run the request's task on the login called `name` and answer it as a streamed Anthropic
    /// message.
    ///
    /// # Errors
    ///
    /// The task could not be started or came to nothing before it said anything; no byte has
    /// gone to the client.
    pub async fn serve(
        &self,
        name: &str,
        body: Option<&Value>,
        headers: &HeaderMap,
    ) -> Result<Upstream, Refused> {
        let body = body.ok_or_else(|| Refused::plain("the request body is not JSON"))?;
        if body.get("stream").and_then(Value::as_bool) != Some(true) {
            return Err(Refused::plain("a harness answers streamed requests only"));
        }
        let subagent = headers
            .get(AGENT_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|subagent| !subagent.is_empty());
        let seat = Seat {
            home: self.home.clone(),
            machine: self.machine.clone(),
            login: name.to_owned(),
            follows: subagent.filter(|_| turns(body) > 1).map(str::to_owned),
        };
        let (login, goes_on) = blocking(move || seat.find()).await?;
        let prompt = prompt_of(body, goes_on)
            .ok_or_else(|| Refused::plain("the request carries no task text"))?;
        let cwd = match crate::providers::google::rule::working_dir(body) {
            Some(dir) if PathBuf::from(&dir).is_dir() => PathBuf::from(dir),
            Some(dir) => {
                return Err(Refused::plain(format!(
                    "the working directory {dir} is not on this machine"
                )));
            }
            None => self.cwd.clone(),
        };
        let prompt_tokens = estimate(prompt.len());
        let id = subagent.map_or_else(SessionId::fresh, |name| Self::session_of(name, &login));
        let mut task = self.start(id, &login, cwd, prompt).await?;
        task.begun()
            .await
            .map_err(|fault| Refused::failed(name, &fault))?;
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        headers.insert(
            http::header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        );
        Ok(Upstream::Events {
            status: http::StatusCode::OK,
            headers,
            body: answer(task, &login.agent, prompt_tokens),
        })
    }

    /// Open the session, or find it as it is, and give it the task.
    async fn start(
        &self,
        id: SessionId,
        login: &HarnessLogin,
        cwd: PathBuf,
        prompt: String,
    ) -> Result<Task, Refused> {
        let open = Open {
            id: id.clone(),
            ground: Ground::at(&cwd),
            harness: Some(login.agent.clone()),
            profile: Some(login.profile.clone()),
            tier: None,
            born: None,
            begun: None,
            title: None,
            image: Some(crate::session::container::NONE.to_owned()),
            path: None,
            room: None,
            // It reads; a change or a command is refused without asking anyone.
            set: [(MODE.to_owned(), json!("plan"))].into(),
        };
        let sessions = Arc::clone(&self.sessions);
        let shown = off(move || sessions.open(open)).await?;
        let seq = shown.pointer("/now/seq").and_then(Value::as_u64);
        let heard = self
            .sessions
            .hear(&id, seq.unwrap_or_default(), self.heartbeat)?;
        let item = ItemId::fresh();
        let task = Task {
            sessions: Arc::clone(&self.sessions),
            id: id.clone(),
            item: item.clone(),
            heard,
            passed_on: HashMap::new(),
            ready: VecDeque::new(),
            cut_short: false,
            is_over: false,
        };
        let say = Given {
            id: OrderId::from(item.as_str()),
            at: AT.to_owned(),
            what: What::Say {
                content: vec![Block::text(prompt)],
            },
        };
        match self.sessions.order(&id, by(), say).await? {
            Some(Ok(_)) => Ok(task),
            Some(Err(refused)) => Err(Refused::plain(refused.to_string())),
            None => Err(Refused::down("its session did not start", DOWN_SIT_OUT_MS)),
        }
    }
}

/// What a task is to sit on.
struct Seat {
    home: Home,
    machine: String,
    /// The login's name.
    login: String,
    /// The subagent, where the request goes on with an earlier one of its.
    follows: Option<String>,
}

impl Seat {
    /// The login, and whether the subagent's session on it goes on. Reads the session's log.
    fn find(self) -> Result<(HarnessLogin, bool), Refused> {
        let logins = crate::harness::agent::logins::read(&self.home, &self.machine);
        let name = &self.login;
        let login = logins.iter().find(|l| l.profile == *name).ok_or_else(|| {
            Refused::down(
                format!("login {name} is not in the harness login store on this machine"),
                DOWN_SIT_OUT_MS,
            )
        })?;
        let Some(subagent) = &self.follows else {
            return Ok((login.clone(), false));
        };
        let goes_on = self.began(subagent, login);
        match logins.iter().find(|other| self.began(subagent, other)) {
            Some(other) if !goes_on => Err(Refused::plain(format!(
                "the subagent's session lives on login {}",
                other.profile
            ))),
            _ => Ok((login.clone(), goes_on)),
        }
    }

    /// Whether a login's agent ever answered this subagent.
    fn began(&self, subagent: &str, login: &HarnessLogin) -> bool {
        let events = log::read(&self.home, &Host::session_of(subagent, login), 0);
        let answered = |event: &Event| matches!(event.body, Body::Replied { .. });
        events.is_ok_and(|events| events.iter().any(answered))
    }
}

fn by() -> Author {
    Author::Owner { at: AT.to_owned() }
}

/// A task under way in its session.
struct Task {
    sessions: Arc<Sessions>,
    id: SessionId,
    item: ItemId,
    heard: Following,
    /// How much of each reply was passed on while it was written; `None` once all of it was.
    passed_on: HashMap<ItemId, Option<usize>>,
    ready: VecDeque<News>,
    /// Its last reply ended at the model's limit.
    cut_short: bool,
    is_over: bool,
}

/// What a task brings.
enum News {
    Words(String),
    /// It works on something, or waits for an answer.
    Working,
    Quiet,
    Over(Result<&'static str, Fault>),
}

impl Task {
    async fn next(&mut self) -> News {
        loop {
            if let Some(news) = self.ready.pop_front() {
                return news;
            }
            match self.heard.next().await {
                Some(Piece::Quiet) => return News::Quiet,
                Some(Piece::Word(word)) => self.word(word),
                Some(Piece::Events(lines)) => {
                    for (_, line) in lines {
                        if let Ok(event) = serde_json::from_slice::<Event>(&line) {
                            self.event(event.body);
                        }
                    }
                }
                None => {
                    let fault = Fault::new("its session can no longer be read");
                    return News::Over(Err(fault));
                }
            }
        }
    }

    /// Wait for the first sign of work. What it said is kept for the reply.
    async fn begun(&mut self) -> Result<(), Fault> {
        loop {
            match self.next().await {
                News::Quiet => {}
                News::Over(Err(fault)) => return Err(fault),
                News::Over(Ok(_)) => return Err(Fault::new("the agent returned no text")),
                news => {
                    self.ready.push_front(news);
                    return Ok(());
                }
            }
        }
    }

    fn word(&mut self, word: Delta) {
        let DeltaOf::Text(text) = word.of else { return };
        // Words may come after the event that has them all.
        if let Some(so_far) = self.passed_on.entry(word.item).or_insert(Some(0)) {
            *so_far += text.len();
            self.ready.push_back(News::Words(text));
        }
    }

    fn event(&mut self, body: Body) {
        let end = body.end_of(&self.item).cloned();
        match body {
            Body::Replied {
                id, parts, stop, ..
            } => {
                self.cut_short = stop == Stop::Length;
                let words: String = parts
                    .iter()
                    .filter_map(|part| match part {
                        Part::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                let so_far = self.passed_on.insert(id, None).flatten().unwrap_or(0);
                if let Some(rest) = words.get(so_far..).filter(|rest| !rest.is_empty()) {
                    self.ready.push_back(News::Words(rest.to_owned()));
                }
                if parts.iter().any(|part| matches!(part, Part::Call(_))) {
                    self.ready.push_back(News::Working);
                }
            }
            Body::Asked(_) => self.ready.push_back(News::Working),
            Body::Shown { id, blocks, .. } if id == self.item => {
                self.ready.push_back(News::Words(say_all(&blocks)));
            }
            _ => {}
        }
        if let Some(how) = end {
            self.is_over = true;
            self.ready.push_back(News::Over(match how {
                TurnEnd::Done if self.cut_short => Ok("max_tokens"),
                TurnEnd::Done => Ok("end_turn"),
                TurnEnd::Refused => Ok("refusal"),
                TurnEnd::Stopped => Err(Fault::new("the agent's task was stopped")),
                TurnEnd::Failed(fault) => Err(fault),
            }));
        }
    }
}

impl Drop for Task {
    /// Nobody waits for the answer any more, so the turn ends.
    fn drop(&mut self) {
        if self.is_over {
            return;
        }
        let (sessions, id) = (Arc::clone(&self.sessions), self.id.clone());
        let stop = Given {
            id: OrderId::fresh(),
            at: AT.to_owned(),
            what: What::Stop,
        };
        tokio::spawn(async move { sessions.order(&id, by(), stop).await.map(|_| ()) });
    }
}

/// Tokens in `bytes` of text, by the usual four a token (the agent reports none over ACP).
fn estimate(bytes: usize) -> u64 {
    u64::try_from(bytes.div_ceil(4)).unwrap_or(u64::MAX)
}

/// The streamed reply: `message_start`, the task's words as deltas, a `ping` on each quiet
/// heartbeat, then the closing events (or an `error` event if the task failed after output began).
fn answer(task: Task, model: &str, prompt_tokens: u64) -> EventStream {
    struct State {
        task: Task,
        blocks: Blocks,
        pending: VecDeque<Bytes>,
        chars: usize,
        usage: Usage,
        done: bool,
    }
    let usage = Usage {
        input_tokens: prompt_tokens,
        ..Usage::default()
    };
    let mut blocks = Blocks::new(model, format!("msg_{}", crate::model::time::now_ms()));
    let state = State {
        task,
        pending: blocks.start(usage).into(),
        blocks,
        chars: 0,
        usage,
        done: false,
    };
    Box::pin(futures_util::stream::unfold(state, |mut st| async move {
        loop {
            if let Some(frame) = st.pending.pop_front() {
                return Some((Ok(frame), st));
            }
            if st.done {
                return None;
            }
            match st.task.next().await {
                News::Words(text) => {
                    st.chars += text.len();
                    st.pending.extend(st.blocks.text(&text));
                }
                News::Working => {}
                News::Quiet => st
                    .pending
                    .push_back(frame("ping", &json!({ "type": "ping" }))),
                News::Over(end) => {
                    st.done = true;
                    match end {
                        Ok(reason) => {
                            st.usage.output_tokens = estimate(st.chars);
                            st.pending.extend(st.blocks.end(reason, st.usage));
                        }
                        Err(fault) => {
                            let why = Unsupported(fault.to_string());
                            st.pending.push_back(stream_error(&why));
                        }
                    }
                }
            }
        }
    }))
}

// ---------------------------------------------------------------------------------------
// What the request says.

/// How many conversation turns the request carries.
fn turns(body: &Value) -> usize {
    body.get("messages")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// The text of one message's content that is the person's (or the main agent's) words: a
/// string, or the text blocks that are not Claude Code's injected `<system-reminder>` context.
fn words_of(content: &Value) -> String {
    let texts: Vec<&str> = match content {
        Value::String(text) => vec![text.as_str()],
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect(),
        _ => Vec::new(),
    };
    texts
        .into_iter()
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.starts_with("<system-reminder>"))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The task: the first user message's words, or for a follow-up the last user message's (what
/// the main agent said to continue it). `None` when there are none.
fn prompt_of(body: &Value, follow_up: bool) -> Option<String> {
    let mut users = body
        .get("messages")?
        .as_array()?
        .iter()
        .filter(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .map(|m| words_of(m.get("content").unwrap_or(&Value::Null)))
        .filter(|text| !text.is_empty());
    if follow_up {
        users.next_back()
    } else {
        users.next()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_is_the_subagents_prompt_without_claude_codes_injected_context() {
        let body = json!({"messages": [
            {"role": "user", "content": [
                {"type": "text", "text": "<system-reminder>\nCLAUDE.md\n</system-reminder>"},
                {"type": "text", "text": "Find every caller of rank()."}]},
            {"role": "assistant", "content": "Searching."},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "x"}]},
            {"role": "user", "content": "Now the tests too."},
        ]});
        assert_eq!(
            prompt_of(&body, false).as_deref(),
            Some("Find every caller of rank().")
        );
        assert_eq!(
            prompt_of(&body, true).as_deref(),
            Some("Now the tests too."),
            "a follow-up continues with the latest words"
        );
        assert_eq!(prompt_of(&json!({"messages": []}), false), None);
        assert_eq!(turns(&body), 4);
    }
}
