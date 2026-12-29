//! A plan that only its maker's program may use, spent by a session of our own. The program gets
//! our system text and our tools and passes requests on: it runs nothing. What it calls is given
//! back as a part of the reply, and what came of it goes in as the answer.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;

use super::program::{self, Program};
use super::{text, word_of};
use crate::harness::{Delta, DeltaOf, Live};
use crate::launch::{AGENT, SESSION, WHY};
use crate::model::paths::{Home, hex};
use crate::native::cancel::Cancel;
use crate::native::commands;
use crate::native::drive::Wish;
use crate::native::model::{Broken, NoReply, Reader, Reply, Step, words_only};
use crate::native::shell_env;
use crate::native::tools::shell::ShellEnv;
use crate::session::container::wire::Wire;
use crate::session::event::{Fault, Kept, Part, Stop, calls};
use crate::session::ids::{ItemId, SessionId};

mod search;

/// Without a word for this long, the program is given up.
const SILENCE: Duration = Duration::from_secs(300);
/// Our tools are one server to it, which speaks over the same lines; it puts this before a name.
const SERVER: &str = "cdeck";
const PREFIX: &str = "mcp__cdeck__";
/// What it would add to our requests, or do beside them, and waits that are ours to end.
const SET: [(&str, &str); 17] = [
    ("CLAUDE_CODE_ENTRYPOINT", "cdeck"),
    ("ENABLE_TOOL_SEARCH", "false"),
    ("DISABLE_AUTO_COMPACT", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
    ("CLAUDE_CODE_DISABLE_ENVIRONMENT_INFO", "1"),
    ("CLAUDE_CODE_DISABLE_CURRENT_DATE", "1"),
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    ("CLAUDE_CODE_DISABLE_ATTACHMENTS", "1"),
    ("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK", "1"),
    ("CLAUDE_CODE_NO_MODEL_FALLBACK", "1"),
    ("CLAUDE_CODE_DISABLE_MCP_TASK_BACKGROUND", "1"),
    ("CLAUDE_CODE_DISABLE_BUNDLED_SKILLS", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("MCP_TOOL_TIMEOUT", "604800000"),
    ("CLAUDE_CODE_SDK_MCP_TOOL_IDLE_TIMEOUT", "604800000"),
    ("MAX_MCP_OUTPUT_TOKENS", "1000000"),
    ("CLAUDE_CODE_MAX_MCP_DESCRIPTION_LENGTH", "100000"),
];

/// Where a session's programs are started.
#[derive(Debug, Clone)]
pub struct Place {
    /// This program, which starts the other one on an account.
    pub cdeck: PathBuf,
    pub env: Arc<ShellEnv>,
    pub cwd: PathBuf,
    /// The session's own folder.
    pub folder: PathBuf,
    /// The session it works for.
    pub id: SessionId,
    pub home: Home,
}

/// Who starts them: this process, or the one outside the container that it is in.
#[derive(Debug, Clone)]
pub enum Reach {
    Here(Place),
    /// With cdeck's folder as it is in here.
    Outside(Arc<Wire>, Home),
}

impl Reach {
    #[must_use]
    pub const fn home(&self) -> &Home {
        match self {
            Self::Here(place) => &place.home,
            Self::Outside(_, home) => home,
        }
    }
}

/// What a program is started for.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Wanted {
    pub plan: String,
    pub wish: Wish,
    /// The prefix, encoded as a request holds it.
    pub system: String,
    pub tools: String,
    /// Go on from this reply.
    pub from: Option<Kept>,
    /// What it asks for, where that is no turn of the session's own.
    pub why: Option<String>,
    /// The kind of session it works for; see [`crate::harness::Models::agent`].
    #[serde(default)]
    pub agent: Option<String>,
    /// It is to search the web, with the tool of its own for that.
    #[serde(default)]
    pub searches: bool,
}

/// The program at work.
pub struct PlanProgram {
    program: Program,
    /// The tools as it is told them.
    tools: Value,
    by: String,
    wish: Wish,
    session: String,
    /// Its name for the last reply.
    at: Option<String>,
    /// The calls of the last reply that wait for what came of them.
    open: Vec<String>,
    /// What it asked us to run, by call: the request to answer.
    asked: HashMap<String, (Value, Value)>,
    /// What came of a call that it has not asked for yet.
    results: HashMap<String, Value>,
    /// Whether a word of a reply has come since it started.
    has_spoken: bool,
}

/// The system text as a file, named by what is in it.
fn written(place: &Place, system: &str) -> std::io::Result<PathBuf> {
    let text = joined(system);
    let name: String = hex(&Sha256::digest(&text)).chars().take(16).collect();
    let file = place.folder.join(format!("system-{name}.txt"));
    std::fs::write(&file, text)?;
    Ok(file)
}

/// The conversation that it opens, or goes on with.
fn goes_on<'a>(session: &'a str, wanted: &'a Wanted) -> Vec<&'a str> {
    let Some(kept) = &wanted.from else {
        return vec!["--session-id", session];
    };
    let mut args = vec!["--resume", session, "--resume-session-at", &kept.at];
    // The conversation goes on without what was asked beside it.
    if wanted.why.as_deref() == Some(commands::ASIDE) {
        args.push("--fork-session");
    }
    args
}

/// The tools it has and may use: none but ours, unless it is there to search.
const fn tools_of(wanted: &Wanted) -> [&'static str; 6] {
    let (own, allowed) = if wanted.searches {
        (search::TOOL, search::TOOL)
    } else {
        ("", "mcp__cdeck")
    };
    [
        "--tools",
        own,
        "--allowedTools",
        allowed,
        "--strict-mcp-config",
        "--mcp-config",
    ]
}

/// What starts it. `session`: its own name for the conversation.
pub(crate) async fn command_for(
    place: &Place,
    session: &str,
    wanted: &Wanted,
) -> Result<Command, String> {
    let vars = shell_env::wait(&place.env)
        .await
        .ok_or("the shell does not say its variables")?;
    let system = written(place, &wanted.system).map_err(|error| error.to_string())?;
    let model = word_of(&place.home, &wanted.wish.tier);
    let mut command = Command::new(&place.cdeck);
    command
        .args(program::through(&place.cdeck, Some(&wanted.plan)))
        .args(program::STREAMS)
        .arg("--system-prompt-file")
        .arg(&system)
        .args(tools_of(wanted))
        .arg(json!({ "mcpServers": { SERVER: { "type": "sdk", "name": SERVER } } }).to_string())
        .args(["--setting-sources", ""])
        .args(model.map_or(vec![], |w| vec!["--model".into(), w]))
        .args(
            wanted
                .wish
                .effort
                .iter()
                .flat_map(|effort| ["--effort", effort]),
        )
        .args(goes_on(session, wanted))
        .current_dir(&place.cwd)
        .env_clear()
        .envs(vars.iter().map(|(name, value)| (name, value)))
        .envs(SET)
        .env(SESSION, place.id.as_str())
        .envs(wanted.why.iter().map(|why| (WHY, why)))
        .envs(wanted.agent.iter().map(|agent| (AGENT, agent)));
    Ok(command)
}

impl PlanProgram {
    /// Start it, once the person's shell has said its variables.
    pub async fn start(reach: &Reach, wanted: Wanted) -> Result<Self, Fault> {
        let not = |why: String| Fault::new(format!("Claude Code could not be started: {why}"));
        let (session, at) = match &wanted.from {
            Some(kept) => (kept.session.clone(), Some(kept.at.clone())),
            None => (super::uuid_of(ItemId::fresh().as_str()), None),
        };
        let program = match reach {
            Reach::Here(place) => {
                let command = command_for(place, &session, &wanted).await.map_err(not)?;
                Program::start(command).map_err(|error| not(error.to_string()))?
            }
            Reach::Outside(wire, _) => wire.start(&session, &wanted),
        };
        program.say(&json!({
            "type": "control_request",
            "request_id": "start",
            "request": { "subtype": "initialize", "hooks": null, "sdkMcpServers": [SERVER] },
        }));
        Ok(Self {
            program,
            tools: offered(&wanted.tools),
            by: wanted.plan,
            wish: wanted.wish,
            session,
            at,
            open: Vec::new(),
            asked: HashMap::new(),
            results: HashMap::new(),
            has_spoken: false,
        })
    }

    /// Whether the last thing it knows is this reply.
    #[must_use]
    pub fn stands_at(&self, kept: &Kept) -> bool {
        self.by == kept.by && self.session == kept.session && self.at.as_ref() == Some(&kept.at)
    }

    /// Whether it was started for that model, to think that hard.
    #[must_use]
    pub fn is_for(&self, wish: &Wish) -> bool {
        self.wish == *wish
    }

    /// Give it the next user message, as blocks.
    pub fn say(&mut self, content: Vec<Value>) {
        let open = std::mem::take(&mut self.open);
        let (results, words): (Vec<Value>, Vec<Value>) = content
            .into_iter()
            .partition(|block| open.iter().any(|id| id == text(block, "tool_use_id")));
        // What it is told while it waits for a call it reads together with what came of that.
        if !words.is_empty() {
            self.program.say(&json!({
                "type": "user",
                "message": { "role": "user", "content": words },
                "parent_tool_use_id": null,
                "session_id": self.session,
            }));
        }
        for block in results {
            let call = text(&block, "tool_use_id").to_owned();
            let result = result_of(&block);
            match self.asked.remove(&call) {
                Some(request) => self.answer(&request, &result),
                None => {
                    self.results.insert(call, result);
                }
            }
        }
    }

    /// Wait for its reply: until it calls something, or has nothing left to say.
    pub async fn reply(
        &mut self,
        item: &ItemId,
        live: &Live,
        cancel: &Cancel,
    ) -> Result<Reply, NoReply> {
        let mut whole: Option<Reply> = None;
        let mut reader = Reader::default();
        let mut until = Instant::now() + SILENCE;
        let tell = |of| {
            live.send(Delta {
                item: item.clone(),
                of,
            });
        };
        loop {
            let heard = tokio::select! {
                heard = tokio::time::timeout_at(until, self.program.heard.recv()) => heard,
                () = cancel.cancelled() => {
                    self.interrupt();
                    let mut parts = words_only(whole.map(|r| r.parts).unwrap_or_default());
                    parts.extend(reader.so_far());
                    return Err(NoReply::Cancelled(parts));
                }
            };
            let Ok(heard) = heard else {
                return Err(failed("Claude Code said nothing for five minutes."));
            };
            let Some(heard) = heard else {
                let words = self.program.last_words();
                return Err(failed(&format!("Claude Code ended. {words}")));
            };
            let Ok(mut told) = serde_json::from_str::<Value>(&heard) else {
                continue;
            };
            let is_ours = told.get("parent_tool_use_id").is_none_or(Value::is_null);
            match text(&told, "type") {
                "control_request" => self.asks(&told),
                "assistant" if is_ours => self.at = Some(text(&told, "uuid").to_owned()),
                "stream_event" if is_ours => {
                    let mut event = told.get_mut("event").map(Value::take).unwrap_or_default();
                    plain_name(&mut event);
                    if text(&event, "type") == "message_start" {
                        if reader.has_begun() {
                            tell(DeltaOf::Again("the reply broke off".to_owned()));
                        }
                        reader = Reader::default();
                        self.has_spoken = true;
                    }
                    match reader.take(&event) {
                        Ok(Step::Nothing) => continue,
                        Ok(Step::Content(of)) => of.into_iter().for_each(tell),
                        Ok(Step::End(reply)) => {
                            reader = Reader::default();
                            let reply = after(whole.take(), reply);
                            if reply.stop == Stop::Calls {
                                return Ok(self.kept(reply));
                            }
                            whole = Some(reply);
                        }
                        // It asks again by itself.
                        Err(Broken::Cut(why) | Broken::Away(why)) => {
                            reader = Reader::default();
                            tell(DeltaOf::Again(why));
                        }
                        Err(Broken::Full(fault)) => return Err(NoReply::Failed(fault)),
                        Err(Broken::For(why)) => return Err(why),
                    }
                    until = Instant::now() + SILENCE;
                }
                "result" => {
                    if told.get("queued_turn_count").and_then(Value::as_u64) > Some(0) {
                        continue;
                    }
                    let is_error = told.get("is_error").and_then(Value::as_bool) == Some(true);
                    return match whole {
                        Some(reply) if !is_error || reply.stop == Stop::Refused => {
                            Ok(self.kept(reply))
                        }
                        _ => Err(refusal(&told)),
                    };
                }
                _ => {}
            }
        }
    }

    /// Whether it ended because it does not know the reply it was to go on from: a program that
    /// is killed right after a reply has not written it down.
    #[must_use]
    pub fn has_forgotten(&self, why: &NoReply) -> bool {
        let NoReply::Failed(fault) = why else {
            return false;
        };
        let says = ["No message found", "No conversation found"];
        !self.has_spoken && says.iter().any(|says| fault.what.contains(says))
    }

    fn kept(&mut self, reply: Reply) -> Reply {
        self.open = calls(&reply.parts).map(|call| call.id.0.clone()).collect();
        let kept = self.at.as_ref().map(|at| Kept {
            by: self.by.clone(),
            session: self.session.clone(),
            at: at.clone(),
        });
        Reply { kept, ..reply }
    }

    /// It is to stop what it does; it ends once it is dropped.
    fn interrupt(&self) {
        self.program.say(&json!({
            "type": "control_request",
            "request_id": "stop",
            "request": { "subtype": "interrupt" },
        }));
    }

    /// It speaks to our tools' server.
    fn asks(&mut self, line: &Value) {
        let message = line.pointer("/request/message").unwrap_or(&Value::Null);
        let field = |of: &Value, name: &str| of.get(name).cloned().unwrap_or_default();
        let request = (field(line, "request_id"), field(message, "id"));
        let params = field(message, "params");
        let result = match text(message, "method") {
            "initialize" => json!({
                "protocolVersion": params.get("protocolVersion"),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
            }),
            "tools/list" => json!({ "tools": self.tools }),
            "tools/call" => {
                let id = params
                    .pointer("/_meta/claudecode~1toolUseId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let Some(result) = self.results.remove(id) else {
                    self.asked.insert(id.to_owned(), request);
                    return;
                };
                result
            }
            _ => json!({}),
        };
        self.answer(&request, &result);
    }

    fn answer(&self, (request, id): &(Value, Value), result: &Value) {
        // A notice has no id, and its answer is read by nobody.
        let id = if id.is_null() { &json!(0) } else { id };
        self.program.say(&json!({
            "type": "control_response",
            "response": {
                "subtype": "success",
                "request_id": request,
                "response": { "mcp_response": { "jsonrpc": "2.0", "id": id, "result": result } },
            },
        }));
    }
}

fn failed(why: &str) -> NoReply {
    NoReply::Failed(Fault::new(why.trim()).with_next("Say anything to try again."))
}

/// The texts of an encoded system prompt.
fn joined(system: &str) -> String {
    let blocks: Vec<Value> = serde_json::from_str(system).unwrap_or_default();
    let texts: Vec<&str> = blocks.iter().map(|b| text(b, "text")).collect();
    texts.join("\n\n")
}

/// Our tools as a server lists them.
fn offered(tools: &str) -> Value {
    let tools: Vec<Value> = serde_json::from_str(tools).unwrap_or_default();
    let one = |tool: &Value| {
        json!({
            "name": tool.get("name"),
            "description": tool.get("description"),
            "inputSchema": tool.get("input_schema"),
            "_meta": { "anthropic/alwaysLoad": true },
        })
    };
    tools.iter().map(one).collect()
}

/// A tool's name as we know it.
fn plain_name(event: &mut Value) {
    if let Some(name) = event.pointer_mut("/content_block/name")
        && let Some(plain) = name.as_str().and_then(|name| name.strip_prefix(PREFIX))
    {
        *name = json!(plain);
    }
}

/// What came of a call, as a server says it.
fn result_of(block: &Value) -> Value {
    let one = |part: &Value| match text(part, "type") {
        "image" => {
            let source = part.get("source").unwrap_or(&Value::Null);
            json!({ "type": "image", "data": source.get("data"), "mimeType": source.get("media_type") })
        }
        _ => part.clone(),
    };
    let content = match block.get("content") {
        Some(Value::Array(parts)) => parts.iter().map(one).collect(),
        Some(Value::String(said)) => vec![json!({ "type": "text", "text": said })],
        _ => vec![],
    };
    json!({ "content": content, "isError": block.get("is_error").and_then(Value::as_bool) })
}

/// It goes on by itself where a reply reached its limit: both are one reply.
fn after(before: Option<Reply>, reply: Reply) -> Reply {
    let Some(before) = before else { return reply };
    // A call that was cut there was not made.
    let mut parts = before.parts;
    parts.retain(|part| !matches!(part, Part::Call(_)));
    parts.extend(reply.parts);
    Reply { parts, ..reply }
}

/// What a turn that ended in an error means.
fn refusal(line: &Value) -> NoReply {
    let mut words = vec![text(line, "result")];
    let errors = line.get("errors").and_then(Value::as_array);
    words.extend(errors.into_iter().flatten().filter_map(Value::as_str));
    words.retain(|says| !says.trim().is_empty());
    let says = words.join("\n");
    if says.to_lowercase().contains("prompt is too long") {
        return NoReply::TooLong;
    }
    if says.is_empty() {
        return failed("Claude Code gave no reply.");
    }
    failed(&says)
}
