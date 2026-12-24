//! Claude Code as it is installed, with the person's own settings, hooks and skills. Without a
//! screen it speaks its stream-json protocol to the session's worker: prompts and answers go in,
//! asks come out, and what it did is read from the transcript it keeps anyway.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::{
    Asks, Can, Delta, DeltaOf, GateBy, Harness, Live, Place, Ready, Rewind, Running, Start, Steer,
};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::tiers::{Tier, Tiers};
use crate::session::ask::{Field, Want, deny};
use crate::session::block::Block;
use crate::session::event::{Author, Body, Fault, Opened, Part, TurnEnd, calls};
use crate::session::ids::{AskId, ItemId};
use crate::session::journal::Journal;
use crate::session::log::{self, LogError};
use crate::session::order::{Order, Refused, What};

mod asks;
mod program;
pub mod transcript;

use asks::Pending;
use program::Program;

/// How long its record may be behind what it says. A reply is there once it is whole.
const BEHIND: Duration = Duration::from_secs(2);
/// How long an ask waits for the reply it belongs to, while more of that reply is coming.
const SOON: Duration = Duration::from_millis(250);
/// How often the record is looked at while nothing is said.
const LOOK: Duration = Duration::from_millis(500);
/// How long an interrupt may take before the program is ended.
const STOPS: Duration = Duration::from_secs(5);
/// Tools that make it wake by itself later: its process then stays.
const WAKES: [&str; 3] = ["ScheduleWakeup", "CronCreate", "Monitor"];
/// Said to a session whose program was ended in the middle of a turn.
const GO_ON: &str = "The program you run in was ended in the middle of this turn and has started again. A command \
that was running then may or may not have had its effect: check before you repeat it. Go on.";

pub struct ClaudeCode;

impl Harness for ClaudeCode {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn ready(&self, _: Place, env: &Env) -> Result<Ready, Fault> {
        let home = Home::from_env(env).map_err(|error| Fault::new(error.to_string()))?;
        match crate::admin::claude::claude_code(env, &home) {
            (Some(_), version) => Ok(Ready {
                version,
                account: None,
            }),
            (None, _) => Err(Fault::new("Claude Code is not installed here.")
                .with_next(crate::launch::claude_bin::INSTALL_HINT)),
        }
    }

    fn can(&self, _: Place) -> Can {
        Can {
            steer: Steer::AtNextTool,
            rewind: Rewind::No,
            asks: Asks::All,
            compact: false,
            images: true,
            gate: GateBy::Them,
        }
    }

    fn options(&self, _: Place) -> Vec<Field> {
        vec![]
    }

    fn open(&self, start: Start) -> Result<Box<dyn Running>, Fault> {
        let opened = start.journal.opened();
        if !opened.cwd.is_dir() {
            return Err(Fault::new(format!(
                "The folder {} is not there.",
                opened.cwd.display()
            )));
        }
        let (orders, taken) = mpsc::unbounded_channel();
        let stays = Arc::new(AtomicBool::new(false));
        let journal = Arc::clone(&start.journal);
        let team =
            Team::new(start, Arc::clone(&stays)).map_err(|error| Fault::new(error.to_string()))?;
        let task = tokio::spawn(async move {
            if let Err(error) = team.lead(taken).await {
                // The log cannot be written: nothing may go on without it.
                tracing::error!(%error, "the session stops");
            }
        });
        Ok(Box::new(AtWork {
            journal,
            orders,
            stays,
            task,
        }))
    }

    fn transcript(&self, opened: &Opened, home: &Home, env: &Env) -> Option<PathBuf> {
        transcript::find(home, env, &opened.cwd, &uuid_of(opened.id.as_str()))
    }

    fn meaning(&self, line: &[u8]) -> Option<Body> {
        transcript::meaning(&serde_json::from_slice(line).ok()?)
    }
}

/// The name Claude Code knows a session or a prompt of ours by: the same each time, so that a
/// worker that starts again finds what the one before it began.
fn uuid_of(name: &str) -> String {
    let digest = Sha256::digest(format!("cdeck {name}"));
    let mut bytes = [0u8; 16];
    bytes
        .iter_mut()
        .zip(digest)
        .for_each(|(to, from)| *to = from);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = crate::model::paths::hex(&bytes);
    let mut out = String::with_capacity(36);
    for (at, c) in hex.chars().enumerate() {
        if [8, 12, 16, 20].contains(&at) {
            out.push('-');
        }
        out.push(c);
    }
    out
}

struct AtWork {
    journal: Arc<Journal>,
    orders: mpsc::UnboundedSender<Do>,
    /// It has something under way that the log does not show.
    stays: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

/// An order for the task that leads the program.
enum Do {
    /// With the last event at that time: this prompt is in the log up to there.
    Say {
        said: Said,
        upto: u64,
    },
    Answer {
        ask: AskId,
        value: Value,
    },
    Stop,
}

/// Something said that the program has to be told.
struct Said {
    id: ItemId,
    content: Vec<Block>,
}

impl Running for AtWork {
    fn order(&mut self, order: &Order) -> Result<(), Refused> {
        let what = match &order.what {
            What::Say { content } => Do::Say {
                said: Said {
                    id: ItemId(order.id.0.clone()),
                    content: content.clone(),
                },
                upto: self.journal.now().seq,
            },
            What::Answer { ask, value } => Do::Answer {
                ask: ask.clone(),
                value: value.clone(),
            },
            What::Stop | What::End => Do::Stop,
            What::Set { .. } | What::Compact | What::Rewind { .. } | What::Other(_) => {
                return Err(Refused::Cannot(
                    "Claude Code does that in its own window.".to_owned(),
                ));
            }
        };
        self.orders
            .send(what)
            .map_err(|_| Refused::Cannot("the session's log cannot be written".to_owned()))
    }

    fn is_busy(&self) -> bool {
        self.stays.load(Ordering::Relaxed)
    }
}

impl Drop for AtWork {
    fn drop(&mut self) {
        // The program's input closes with the task, and `cdeck keep` then ends all it started.
        self.task.abort();
    }
}

/// One session's program and what is known of it.
struct Team {
    journal: Arc<Journal>,
    live: Live,
    env: Env,
    /// This program, for `keep` and for the launch of Claude Code on an account.
    cdeck: PathBuf,
    stays: Arc<AtomicBool>,
    uuid: String,
    program: Option<Program>,
    record: Option<transcript::Lines>,
    /// Where to go on in the record.
    read_to: u64,
    /// What was said to the worker before this one and has no end yet.
    left: Vec<(u64, Said)>,
    /// The prompts we sent, by their names there, with the log's last event at that time.
    sent: HashMap<String, u64>,
    asks: HashMap<AskId, Pending>,
    /// Commands it left running in the background.
    background: HashSet<String>,
    wakes: bool,
    /// The reply whose words are coming.
    speaking: Option<ItemId>,
    /// The last line it said that its record does not have yet.
    said_last: Option<String>,
    /// When an interrupt has taken too long.
    stop_by: Option<Instant>,
}

impl Team {
    fn new(start: Start, stays: Arc<AtomicBool>) -> Result<Self, LogError> {
        let events = log::read(start.journal.home(), &start.journal.opened().id, 0)?;
        let read_to = events
            .iter()
            .rev()
            .find_map(|event| match event.body {
                Body::Seen { from, len } => Some(from + u64::from(len) + 1),
                _ => None,
            })
            .unwrap_or(0);
        let sent = events
            .iter()
            .filter_map(|event| match &event.body {
                Body::Said { id, .. } => Some((uuid_of(id.as_str()), event.seq)),
                _ => None,
            })
            .collect();
        let waits: HashSet<ItemId> = start.journal.unanswered().into_iter().collect();
        let left = events
            .into_iter()
            .filter_map(|event| match event.body {
                Body::Said { id, content, .. } if waits.contains(&id) => {
                    Some((event.seq, Said { id, content }))
                }
                _ => None,
            })
            .collect();
        Ok(Self {
            left,
            uuid: uuid_of(start.journal.opened().id.as_str()),
            journal: start.journal,
            live: start.live,
            env: start.env,
            cdeck: start.program,
            stays,
            program: None,
            record: None,
            read_to,
            sent,
            asks: HashMap::new(),
            background: HashSet::new(),
            wakes: false,
            speaking: None,
            said_last: None,
            stop_by: None,
        })
    }

    async fn lead(mut self, mut orders: mpsc::UnboundedReceiver<Do>) -> Result<(), LogError> {
        self.recover().await?;
        loop {
            // A reply can be in the record without a word of its end.
            let looks = self.record.is_some() || self.program.is_some();
            let program = async {
                match &mut self.program {
                    Some(program) => program.heard.recv().await,
                    None => std::future::pending().await,
                }
            };
            let late = async {
                match self.stop_by {
                    Some(by) => tokio::time::sleep_until(by).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                order = orders.recv() => match order {
                    Some(order) => self.carry_out(order).await?,
                    None => return Ok(()),
                },
                line = program => match line {
                    Some(line) => self.heard(&line).await?,
                    None => self.gone()?,
                },
                () = late => {
                    self.program = None;
                    self.stop_by = None;
                    self.void_asks()?;
                    self.journal.end(None, TurnEnd::Stopped)?;
                }
                () = tokio::time::sleep(LOOK), if looks => {
                    self.catch_up(Duration::ZERO).await?;
                }
            }
            self.stays
                .store(self.wakes || !self.background.is_empty(), Ordering::Relaxed);
        }
    }

    /// Go on with what the worker before this one left, which is none of what is ordered now.
    async fn recover(&mut self) -> Result<(), LogError> {
        self.void_asks()?;
        let mut was_read = false;
        for (seq, said) in std::mem::take(&mut self.left) {
            let known = HashSet::from([uuid_of(said.id.as_str())]);
            if self
                .find()
                .is_some_and(|path| transcript::holds(&path, &known).unwrap_or(false))
            {
                was_read = true;
            } else {
                self.say(said, seq).await?;
            }
        }
        if was_read {
            let seq = self.journal.now().seq;
            let again = Said {
                id: ItemId(format!("go on {seq}")),
                content: vec![Block::text(GO_ON)],
            };
            self.say(again, seq).await?;
        }
        Ok(())
    }

    fn find(&self) -> Option<PathBuf> {
        transcript::find(
            self.journal.home(),
            &self.env,
            &self.journal.opened().cwd,
            &self.uuid,
        )
    }

    async fn carry_out(&mut self, order: Do) -> Result<(), LogError> {
        match order {
            Do::Say { said, upto } => self.say(said, upto).await,
            Do::Answer { ask, value } => {
                if let (Some(pending), Some(program)) = (self.asks.remove(&ask), &self.program) {
                    program.say(&pending.response(&value));
                }
                Ok(())
            }
            Do::Stop => self.stop(),
        }
    }

    fn stop(&mut self) -> Result<(), LogError> {
        self.void_asks()?;
        let Some(program) = &self.program else {
            self.journal.end(None, TurnEnd::Stopped)?;
            return Ok(());
        };
        program.say(&json!({
            "type": "control_request", "request_id": ItemId::fresh(), "request": { "subtype": "interrupt" },
        }));
        if !self.journal.unanswered().is_empty() {
            self.stop_by = Some(Instant::now() + STOPS);
        }
        Ok(())
    }

    async fn say(&mut self, said: Said, upto: u64) -> Result<(), LogError> {
        if self.program.is_none()
            && let Err(fault) = self.start().await
        {
            self.journal.end(None, TurnEnd::Failed(fault))?;
            return Ok(());
        }
        let uuid = uuid_of(said.id.as_str());
        let line = json!({
            "type": "user",
            "uuid": uuid,
            "session_id": self.uuid,
            "message": { "role": "user", "content": content_of(&said.content, &self.journal) },
            "parent_tool_use_id": null,
        });
        self.sent.insert(uuid, upto);
        if let Some(program) = &self.program {
            program.say(&line);
        }
        Ok(())
    }

    async fn start(&mut self) -> Result<(), Fault> {
        let opened = self.journal.opened();
        let resumes = self.find().is_some();
        let env = self.env.clone();
        // What the person's shell sets, since the program's hooks and servers are theirs too.
        let vars = tokio::task::spawn_blocking(move || crate::native::shell_env::whole(&env))
            .await
            .map_err(|error| Fault::new(error.to_string()))?;
        let model = opened
            .tier
            .as_deref()
            .and_then(Tier::parse)
            .and_then(|tier| {
                // Claude Code takes a family's name for its newest model.
                Tiers::load(self.journal.home())
                    .rows()
                    .iter()
                    .find(|row| row.anchor && row.tier == tier)
                    .map(|row| row.word.clone())
            });
        let mut command = Command::new(&self.cdeck);
        command
            .args(program::arguments(
                &self.cdeck,
                opened.profile.as_deref(),
                model.as_deref(),
                &self.uuid,
                resumes,
            ))
            .current_dir(&opened.cwd)
            .env_clear()
            .envs(vars);
        let program = Program::start(&mut command)
            .map_err(|error| Fault::new(format!("Claude Code could not be started: {error}")))?;
        self.program = Some(program);
        Ok(())
    }

    async fn heard(&mut self, line: &str) -> Result<(), LogError> {
        let Ok(line) = serde_json::from_str::<Value>(line) else {
            tracing::debug!("a line that is no JSON");
            return Ok(());
        };
        let is_ours = line.get("parent_tool_use_id").is_none_or(Value::is_null);
        match text(&line, "type") {
            "stream_event" if is_ours => {
                if self.words(&line) {
                    self.catch_up(BEHIND).await?;
                }
            }
            // A subagent's words are in a record of its own.
            "assistant" if is_ours => self.said_last = Some(text(&line, "uuid").to_owned()),
            "user" if is_ours => {
                self.said_last = Some(text(&line, "uuid").to_owned());
                self.catch_up(BEHIND).await?;
            }
            "control_request" => {
                self.catch_up(if self.speaking.is_some() {
                    SOON
                } else {
                    BEHIND
                })
                .await?;
                self.asked(&line)?;
            }
            "control_cancel_request" => {
                let request = text(&line, "request_id");
                let gone: Vec<AskId> = self
                    .asks
                    .iter()
                    .filter(|(_, pending)| pending.request_id == request)
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in gone {
                    self.void(&id)?;
                }
            }
            "system" => self.jobs(&line),
            "result" => {
                self.catch_up(BEHIND).await?;
                self.ended(&line)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Whether a reply is whole now.
    fn words(&mut self, line: &Value) -> bool {
        let event = line.get("event").unwrap_or(&Value::Null);
        match text(event, "type") {
            "message_start" => {
                self.speaking = event
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .map(Into::into);
            }
            "content_block_delta" => {
                let delta = event.get("delta").unwrap_or(&Value::Null);
                let of = match text(delta, "type") {
                    "text_delta" => DeltaOf::Text(text(delta, "text").to_owned()),
                    "thinking_delta" => DeltaOf::Thinking(text(delta, "thinking").to_owned()),
                    _ => return false,
                };
                if let Some(item) = self.speaking.clone() {
                    self.live.send(Delta { item, of });
                }
            }
            "message_stop" => {
                self.speaking = None;
                return true;
            }
            _ => {}
        }
        false
    }

    fn jobs(&mut self, line: &Value) {
        let task = text(line, "task_id");
        match text(line, "subtype") {
            "task_started"
                if line.get("is_backgrounded").and_then(Value::as_bool) == Some(true) =>
            {
                self.background.insert(task.to_owned());
            }
            "task_notification" => {
                self.background.remove(task);
            }
            _ => {}
        }
    }

    fn asked(&mut self, line: &Value) -> Result<(), LogError> {
        let request_id = text(line, "request_id");
        let request = line.get("request").unwrap_or(&Value::Null);
        let opened = self.journal.opened();
        let Some(pending) = asks::pending(
            request_id,
            request,
            &opened.id,
            &opened.cwd.to_string_lossy(),
        ) else {
            if let Some(program) = &self.program {
                program.say(&json!({
                    "type": "control_response",
                    "response": { "subtype": "error", "request_id": request_id, "error": "cdeck does not know this request" },
                }));
            }
            return Ok(());
        };
        self.journal.append(Body::Asked(pending.ask.clone()))?;
        self.asks.insert(pending.ask.id.clone(), pending);
        Ok(())
    }

    /// Close every ask that nobody waits for any more.
    fn void_asks(&mut self) -> Result<(), LogError> {
        self.asks.clear();
        for ask in self.journal.now().asks {
            self.void(&ask.id)?;
        }
        Ok(())
    }

    fn void(&mut self, id: &AskId) -> Result<(), LogError> {
        self.asks.remove(id);
        let Some(ask) = self
            .journal
            .now()
            .asks
            .into_iter()
            .find(|ask| ask.id == *id)
        else {
            return Ok(());
        };
        let value = match ask.want {
            Want::Permit { .. } => deny("Nobody waits for this any more."),
            _ => Value::Null,
        };
        self.journal.append(Body::Answered {
            ask: id.clone(),
            by: Author::Harness,
            value,
            assumed: false,
        })?;
        Ok(())
    }

    /// A turn is over, with every prompt it took in.
    fn ended(&mut self, line: &Value) -> Result<(), LogError> {
        let stopped = self.stop_by.take().is_some();
        self.speaking = None;
        let how = how_it_ended(line, stopped);
        let read: Option<Vec<u64>> = line
            .get("user_message_uuids")
            .and_then(Value::as_array)
            .map(|all| {
                all.iter()
                    .filter_map(|uuid| self.sent.get(uuid.as_str()?).copied())
                    .collect()
            });
        match read {
            // A turn it began by itself, such as for a command that ended in the background.
            Some(read) if read.is_empty() => {}
            Some(read) => {
                self.journal.end(read.into_iter().max(), how)?;
            }
            None => {
                self.journal.end(None, how)?;
            }
        }
        Ok(())
    }

    /// The program ended, though nobody asked it to.
    fn gone(&mut self) -> Result<(), LogError> {
        let Some(program) = self.program.take() else {
            return Ok(());
        };
        self.background.clear();
        self.wakes = false;
        self.void_asks()?;
        let how = if self.stop_by.take().is_some() {
            TurnEnd::Stopped
        } else {
            let words = program.last_words();
            let words = if words.is_empty() {
                "It said nothing about why.".to_owned()
            } else {
                words
            };
            TurnEnd::Failed(
                Fault::new(format!("Claude Code ended. {words}"))
                    .with_next("Say anything to go on."),
            )
        };
        self.journal.end(None, how)?;
        Ok(())
    }

    /// Log what its record has gained, waiting at most `limit` for the last line it said.
    async fn catch_up(&mut self, limit: Duration) -> Result<(), LogError> {
        let by = Instant::now() + limit;
        loop {
            if self.record.is_none()
                && let Some(path) = self.find()
            {
                self.record = Some(transcript::Lines::at(&path, self.read_to)?);
            }
            while let Some(line) = self
                .record
                .as_mut()
                .map(transcript::Lines::next)
                .transpose()?
                .flatten()
            {
                let uuid = text(&line.value, "uuid");
                if self.said_last.as_deref() == Some(uuid) {
                    self.said_last = None;
                }
                self.read_to = line.from + u64::from(line.len) + 1;
                // What we said is in the log already.
                if self.sent.contains_key(uuid) {
                    continue;
                }
                let Some(body) = transcript::meaning(&line.value) else {
                    continue;
                };
                if let Body::Replied { parts, .. } = &body {
                    self.wakes = self.wakes || wakes(parts);
                }
                self.journal.append(Body::Seen {
                    from: line.from,
                    len: line.len,
                })?;
            }
            if self.said_last.is_none() || Instant::now() >= by {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn wakes(parts: &[Part]) -> bool {
    calls(parts).any(|call| WAKES.contains(&call.name.as_str()))
}

fn how_it_ended(result: &Value, stopped: bool) -> TurnEnd {
    let failed = result.get("is_error").and_then(Value::as_bool) == Some(true)
        || text(result, "subtype").starts_with("error");
    if stopped {
        TurnEnd::Stopped
    } else if text(result, "stop_reason") == "refusal" {
        TurnEnd::Refused
    } else if failed {
        let errors = || {
            let all = result.get("errors").and_then(Value::as_array)?;
            Some(
                all.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
        let why = match text(result, "result") {
            "" => errors().unwrap_or_else(|| text(result, "subtype").replace('_', " ")),
            said => said.to_owned(),
        };
        TurnEnd::Failed(Fault::new(why))
    } else {
        TurnEnd::Done
    }
}

/// What a person said, in the blocks of a request.
fn content_of(said: &[Block], journal: &Journal) -> Vec<Value> {
    said.iter()
        .map(|block| {
            if let Block::Image { pile, .. } = block
                && let Ok(len) = journal.piles().len(pile)
                && let Ok(bytes) = journal.piles().read(pile, 0, usize::try_from(len).unwrap_or(usize::MAX))
                && let Some(media) = crate::native::tools::look::media_type(&bytes)
            {
                let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                json!({ "type": "image", "source": { "type": "base64", "media_type": media, "data": data } })
            } else {
                json!({ "type": "text", "text": block.say() })
            }
        })
        .collect()
}

#[cfg(test)]
pub mod testkit;
#[cfg(test)]
mod tests;
