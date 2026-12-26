//! One session while Claude Code has it open at the seat.

use std::collections::HashMap;
use std::io::Write as _;
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::clerk::{Desk, Place};
use super::{Dialog, Input};
use crate::harness::claude_code::asks::{self, Pending};
use crate::harness::claude_code::transcript::{self, Calls, Line, Lines, Record};
use crate::harness::claude_code::{BEHIND, SOON, content_of, text, uuid_of};
use crate::harness::{self, Running};
use crate::model::router_state::{RouterState, hostname};
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, FORMAT, Fault, Opened, Part, Stop, TurnEnd, calls};
use crate::session::ids::{AskId, CallId, ItemId, SessionId};
use crate::session::journal::Journal;
use crate::session::log::{self, LogError, Writer};
use crate::session::order::{self, Refused, What};
use crate::session::worker::{self, Attended, Dial};

/// How often it is looked whether the daemon is there, and is the same.
const DAEMON: Duration = Duration::from_secs(5);
/// How long after a turn's end a prompt that was given may take to be read. One that the person
/// took back never is.
const TAKEN_BACK: Duration = Duration::from_secs(10);
/// How long a prompt may stand unread by the model before the box is looked at.
const SENT: Duration = Duration::from_secs(1);
/// How long words wait for an empty box when somebody was faster.
const TRIES: Duration = Duration::from_secs(20);
/// A stop is repeated after this, for the prompt that waited behind the first.
const STOP_AGAIN: Duration = Duration::from_millis(1500);
const STOPS: u32 = 3;
const ESCAPE: &[u8] = b"\x1b";
const ENTER: &[u8] = b"\r";
/// How long an answer may take to clear its question from the window. Claude Code lets no hook
/// allow a change to `.git`, `.claude` or its plan file, and goes on asking there.
const CLEARS: Duration = Duration::from_secs(1);
/// How long a question stands in the window before anything is done about it: by then its hook
/// has said whose it is.
const UNTOLD: Duration = Duration::from_secs(3);
const WRITING: &str = "Somebody is writing there now. Say it again when the line is empty.";
const ASKING: &str = "It is starting there, or asks something that only its own window shows.";
/// Said of a turn that nobody's words began: a hook that sends it back, or a wake it set itself.
const BY_ITSELF: &str = "It went on by itself.";

/// An order that the log has.
pub enum Order {
    /// With the number that the log has for it.
    Say {
        id: ItemId,
        content: Vec<Block>,
        seq: u64,
    },
    Answer {
        ask: AskId,
        value: Value,
    },
    Compact,
    Stop,
}

/// Something said from elsewhere that its record does not have yet.
struct Given {
    seq: u64,
    words: String,
    /// The same as it is told.
    line: String,
    /// It could not be typed so far, and is given up then.
    untold: Option<Instant>,
}

/// What an ask's answer goes to.
enum For {
    Hook(TcpStream),
    /// The question in the window that it was read from.
    Window(Dialog),
    /// It was allowed, and its call has no result yet.
    Allowed,
}

/// An ask that something waits for.
struct Waiting {
    pending: Pending,
    whom: For,
    tool: String,
    /// The subagent that asks.
    agent: Option<String>,
    call: Option<CallId>,
}

/// The stop that was ordered, while the turn goes on.
struct Stopping {
    presses: u32,
    again: Instant,
}

/// A record and the calls in it that have no result yet.
#[derive(Default)]
struct Agent {
    lines: Option<Lines>,
    calls: Calls,
}

pub struct Sitting {
    desk: Desk,
    journal: Arc<Journal>,
    attended: Option<(u16, Attended)>,
    ask_daemon: Instant,
    record: Record,
    calls: Calls,
    agents: HashMap<String, Agent>,
    asks: HashMap<AskId, Waiting>,
    given: Vec<Given>,
    /// The last prompt in the log that the model was given.
    read: u64,
    /// The words of a prompt, for as long as nothing came after it, and since when.
    unread: Option<(String, Instant)>,
    /// How the last reply stopped, and its words.
    last: Option<(Stop, String)>,
    /// When what is still `given` counts as taken back.
    forget: Option<Instant>,
    stopping: Option<Stopping>,
    /// The question that stands in the window, and since when.
    stands: Option<(String, Instant)>,
    /// The last answer from here.
    answered: Option<Instant>,
}

/// The session on the deck that Claude Code knows as `uuid`.
fn known_as(desk: &Desk, uuid: &str) -> SessionId {
    let dirs = std::fs::read_dir(desk.home.sessions())
        .into_iter()
        .flatten();
    dirs.flatten()
        .filter_map(|dir| dir.file_name().into_string().ok())
        .find(|name| uuid_of(name) == uuid)
        .map_or_else(|| SessionId(uuid.to_owned()), SessionId)
}

/// Words without how they are spaced, which a box may change.
fn bare(words: &str) -> String {
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether the box shows these words, wherever it wrapped them.
fn shows(box_of: &str, words: &str) -> bool {
    let plain = |text: &str| text.split_whitespace().collect::<String>();
    !words.is_empty() && plain(box_of) == plain(words)
}

impl Sitting {
    /// Open the session's log, and bring it up to what the record holds.
    pub async fn down(desk: &Desk, place: &Place) -> Result<Self, LogError> {
        let id = known_as(desk, &place.uuid);
        let journal = match Journal::resume(&desk.home, &id) {
            Err(held @ LogError::Held { .. }) => {
                log::want(&desk.home, &id)?;
                return Err(held);
            }
            Err(LogError::Missing(_)) => {
                drop(Writer::open(
                    &desk.home,
                    opened(desk, id.clone(), &place.cwd),
                )?);
                Journal::resume(&desk.home, &id)?
            }
            other => other?,
        };
        journal.sits_in(desk.hands.place())?;
        let events = journal.events()?;
        let record = Record::of(
            place.uuid.clone(),
            &desk.home,
            &desk.env,
            &place.cwd,
            &events,
        )
        .in_file(&place.record);
        let mut sitting = Self {
            desk: desk.clone(),
            journal: Arc::new(journal),
            attended: None,
            ask_daemon: Instant::now(),
            record,
            calls: Calls::default(),
            agents: HashMap::new(),
            asks: HashMap::new(),
            given: vec![],
            read: 0,
            unread: None,
            last: None,
            forget: None,
            stopping: None,
            stands: None,
            answered: None,
        };
        // Whoever waited is gone, and so is the turn that was under way.
        sitting.journal.void_all()?;
        let mut is_old = true;
        while let Some(line) = sitting.record.next()? {
            if is_old && line.from >= place.had {
                is_old = false;
                sitting.journal.end(None, sitting.old_end())?;
            }
            if is_old {
                sitting.end_of_old_turn(&line)?;
            }
            sitting.took(&line)?;
        }
        // Its last turn is one of the past, or came to its end before anybody sat here.
        if is_old || (sitting.unread.is_none() && sitting.old_end() == TurnEnd::Done) {
            sitting.unread = None;
            sitting.journal.end(None, sitting.old_end())?;
        }
        sitting.meet_daemon().await;
        Ok(sitting)
    }

    #[must_use]
    pub fn id(&self) -> &SessionId {
        &self.journal.opened().id
    }

    #[must_use]
    pub fn is_at(&self, uuid: &str) -> bool {
        self.record.uuid() == uuid
    }

    /// Whether anything was said in it.
    #[must_use]
    pub fn has_words(&self) -> bool {
        self.journal.now().seq > 1
    }

    /// The model was told this beside what the record holds.
    pub fn was_told(&self, bodies: Vec<Body>) -> Result<(), LogError> {
        for body in bodies {
            self.journal.append(body)?;
        }
        Ok(())
    }

    /// Before a prompt of the past: the turn that it came after is over.
    fn end_of_old_turn(&self, line: &Line) -> Result<(), LogError> {
        let is_said = matches!(transcript::meaning(&line.value), Some(Body::Said { .. }));
        if is_said && !matches!(self.last, Some((Stop::Calls, _))) {
            let at = transcript::at_ms(&line.value);
            self.journal.end_at(Some(at), None, self.old_end())?;
        }
        Ok(())
    }

    fn old_end(&self) -> TurnEnd {
        match self.last {
            Some((Stop::Calls, _)) | None => TurnEnd::Stopped,
            Some(_) => TurnEnd::Done,
        }
    }

    /// Be reachable through the daemon that runs now.
    async fn meet_daemon(&mut self) {
        self.ask_daemon = Instant::now() + DAEMON;
        let Some(state) = RouterState::read(&self.desk.home) else {
            return;
        };
        if self
            .attended
            .as_ref()
            .is_some_and(|(port, _)| *port == state.port)
        {
            return;
        }
        let dial = Dial {
            daemon: format!("http://127.0.0.1:{}", state.port),
            ticket: worker::ticket(&state.token, self.id()),
            socket: None,
            place: self.desk.hands.place(),
            idle_ms: None,
        };
        let running = Box::new(Reached {
            desk: self.desk.clone(),
            journal: Arc::clone(&self.journal),
        });
        let attended = Attended::at(&dial, &self.journal, running);
        // Lists are told that it is there.
        attended.say_now().await;
        self.attended = Some((state.port, attended));
    }

    /// What changed since the last look.
    pub async fn look(&mut self) -> Result<(), LogError> {
        let now = Instant::now();
        if now >= self.ask_daemon {
            self.meet_daemon().await;
        }
        self.catch_up()?;
        self.follow_asks()?;
        self.follow_window(now)?;
        self.tell_again(now)?;
        if !self.is_working() {
            self.stopping = None;
            self.forget = None;
            return Ok(());
        }
        if self.forget.is_some_and(|by| now >= by) {
            self.forget = None;
            self.given.clear();
            self.journal.end(None, TurnEnd::Done)?;
            return Ok(());
        }
        if self.was_put_back(now).await? {
            return Ok(());
        }
        if let Some(stopping) = &mut self.stopping
            && now >= stopping.again
        {
            if stopping.presses == STOPS {
                self.stopping = None;
                self.given.clear();
                self.journal.end(None, TurnEnd::Stopped)?;
            } else {
                stopping.presses += 1;
                stopping.again = now + STOP_AGAIN;
                self.press_stop();
            }
        }
        Ok(())
    }

    fn is_working(&self) -> bool {
        !self.journal.unanswered().is_empty()
    }

    /// Stopped before the model said a word, a prompt goes back into the box and leaves no mark in
    /// the record.
    async fn was_put_back(&mut self, now: Instant) -> Result<bool, LogError> {
        let Some((words, since)) = &self.unread else {
            return Ok(false);
        };
        if now < *since + SENT || self.desk.hands.place() != harness::Place::Terminal {
            return Ok(false);
        }
        let Input::Holds(held) = self.desk.hands.input() else {
            return Ok(false);
        };
        if !shows(&held, words) {
            return Ok(false);
        }
        self.unread = None;
        if self.stopping.take().is_some() {
            // Twice clears the box, for what is said next; at once it would be another key.
            self.desk.hands.press(ESCAPE);
            tokio::time::sleep(Duration::from_millis(150)).await;
            self.desk.hands.press(ESCAPE);
        }
        self.journal.end(Some(self.read), TurnEnd::Stopped)?;
        Ok(true)
    }

    /// Log what the record has gained.
    fn catch_up(&mut self) -> Result<(), LogError> {
        while let Some(line) = self.record.next()? {
            self.took(&line)?;
        }
        Ok(())
    }

    fn took(&mut self, line: &Line) -> Result<(), LogError> {
        let value = &line.value;
        for call in self.calls.take(value) {
            self.is_over(&call)?;
        }
        if transcript::is_interrupted(value) {
            return self.interrupted(transcript::at_ms(value));
        }
        if transcript::is_local_end(value)
            && let Some(at) = self.given.iter().position(|g| g.words.starts_with('/'))
        {
            // A command that the program answered by itself.
            let given = self.given.remove(at);
            self.read = self.read.max(given.seq);
            self.journal.end(Some(self.read), TurnEnd::Done)?;
            return Ok(());
        }
        let at = transcript::at_ms(value);
        match transcript::meaning(value) {
            None => return Ok(()),
            Some(Body::Said {
                id,
                mut by,
                content,
            }) => {
                if let Author::Owner { at } = &mut by {
                    self.seat_name().clone_into(at);
                }
                let words = say_all(&content);
                let known = self.record.known.get(id.as_str()).copied();
                let seq = if let Some(seq) = known.or_else(|| self.was_given(&words)) {
                    seq
                } else {
                    let said = Body::Said {
                        id: id.clone(),
                        by,
                        content,
                    };
                    self.journal.append_at(at, said)?.seq
                };
                self.record.known.insert(id.0, seq);
                self.given.retain(|given| given.seq != seq);
                self.read = self.read.max(seq);
                self.unread = Some((words, Instant::now()));
                return Ok(());
            }
            Some(Body::Replied { parts, stop, .. }) => {
                if calls(&parts).next().is_some() && !self.is_working() {
                    let said = Body::Said {
                        id: ItemId(format!("{}-{}", self.record.uuid(), line.from)),
                        by: Author::Harness,
                        content: vec![Block::text(BY_ITSELF)],
                    };
                    self.read = self.journal.append_at(at, said)?.seq;
                }
                self.last = Some((stop, words_of(&parts)));
            }
            Some(_) => {}
        }
        self.unread = None;
        self.journal.append_at(
            at,
            Body::Seen {
                from: line.from,
                len: line.len,
            },
        )?;
        Ok(())
    }

    /// Where the person sits.
    fn seat_name(&self) -> &'static str {
        match self.desk.hands.place() {
            harness::Place::Editor => "editor",
            harness::Place::Terminal | harness::Place::Headless => "terminal",
        }
    }

    /// The number of a prompt that we gave it with these words.
    fn was_given(&self, words: &str) -> Option<u64> {
        let words = bare(words);
        let mut given = self.given.iter();
        given.find(|g| bare(&g.words) == words).map(|g| g.seq)
    }

    fn interrupted(&mut self, at: u64) -> Result<(), LogError> {
        self.unread = None;
        self.last = None;
        self.calls = Calls::default();
        self.void(|_| true)?;
        let read = Some(self.read);
        self.journal.end_at(Some(at), read, TurnEnd::Stopped)?;
        Ok(())
    }

    /// A hook says that the turn is over. The last reply is in the record a moment later.
    pub async fn turn_ended(&mut self, how: TurnEnd, words: &str) -> Result<(), LogError> {
        let by = Instant::now() + BEHIND;
        loop {
            self.catch_up()?;
            let is_there = matches!(&self.last, Some((_, last)) if bare(last) == bare(words));
            if words.trim().is_empty() || is_there || Instant::now() >= by {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Agents in the background may still ask.
        self.void(|waiting| waiting.agent.is_none())?;
        let how = match (how, &self.last) {
            (TurnEnd::Done, Some((Stop::Refused, _))) => TurnEnd::Refused,
            (how, _) => how,
        };
        if !self.journal.end(Some(self.read), how)? {
            self.forget = Some(Instant::now() + TAKEN_BACK);
        }
        Ok(())
    }

    pub async fn asked(&mut self, event: &Value, stream: TcpStream) -> Result<(), LogError> {
        let opened = self.journal.opened();
        let root = opened.cwd.to_string_lossy();
        let Some(pending) = asks::from_hook(event, &opened.id, &root) else {
            return Ok(());
        };
        // The words that led to it come first.
        let by = Instant::now() + SOON;
        let tool = text(event, "tool_name");
        while self.calls.find(tool, pending.input(), &[]).is_none() && Instant::now() < by {
            self.catch_up()?;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.journal.append(Body::Asked(pending.ask.clone()))?;
        let agent = text(event, "agent_id");
        self.asks.insert(
            pending.ask.id.clone(),
            Waiting {
                pending,
                whom: For::Hook(stream),
                tool: tool.to_owned(),
                agent: (!agent.is_empty()).then(|| agent.to_owned()),
                call: None,
            },
        );
        self.follow_asks()
    }

    /// An ask can be answered in the program's own window, and only the call's result says so.
    fn follow_asks(&mut self) -> Result<(), LogError> {
        if self.asks.is_empty() {
            self.agents.clear();
            return Ok(());
        }
        let mut over = Vec::new();
        for agent in self.asks.values().filter_map(|w| w.agent.as_ref()) {
            let there = self.agents.entry(agent.clone()).or_default();
            if there.lines.is_none()
                && let Some(record) = self.record.path()
            {
                there.lines = Lines::at(&transcript::of_agent(&record, agent), 0).ok();
            }
            while let Some(line) = match &mut there.lines {
                Some(lines) => lines.next()?,
                None => None,
            } {
                over.extend(there.calls.take(&line.value));
            }
        }
        for call in over {
            self.is_over(&call)?;
        }
        let nameless: Vec<AskId> = self
            .asks
            .iter()
            .filter(|(_, waiting)| waiting.call.is_none())
            .map(|(id, _)| id.clone())
            .collect();
        for id in nameless {
            let Some(waiting) = self.asks.get(&id) else {
                continue;
            };
            let others: Vec<&CallId> = self.asks.values().filter_map(|w| w.call.as_ref()).collect();
            let calls = match &waiting.agent {
                Some(agent) => self.agents.get(agent).map(|a| &a.calls),
                None => Some(&self.calls),
            };
            let found = calls.and_then(|c| c.find(&waiting.tool, waiting.pending.input(), &others));
            if let Some(waiting) = self.asks.get_mut(&id) {
                waiting.call = found;
            }
        }
        Ok(())
    }

    /// What Claude Code still asks in its window after an answer from here, or asks there alone.
    fn follow_window(&mut self, now: Instant) -> Result<(), LogError> {
        if self.desk.hands.place() != harness::Place::Terminal
            || (self.asks.is_empty() && !self.is_working())
        {
            return Ok(());
        }
        let dialog = match self.desk.hands.input() {
            Input::Asks(dialog) => Some(dialog),
            _ => None,
        };
        let words = dialog.as_ref().map(|d| &d.words);
        self.void(|w| matches!(&w.whom, For::Window(it) if Some(&it.words) != words))?;
        let Some(dialog) = dialog else {
            self.stands = None;
            return Ok(());
        };
        let since = match &self.stands {
            Some((words, since)) if *words == dialog.words => *since,
            _ => {
                self.stands = Some((dialog.words.clone(), now));
                now
            }
        };
        let about = |w: &Waiting| w.pending.is_named_in(&dialog.words);
        let is_open = |w: &Waiting| !matches!(w.whom, For::Allowed);
        let is_early = now < since + UNTOLD || self.answered.is_some_and(|at| now < at + CLEARS);
        // Nothing is pressed while somebody chooses there, or has yet to answer for it here.
        if is_early || !dialog.is_yes || self.asks.values().any(|w| is_open(w) && about(w)) {
            return Ok(());
        }
        let mut allowed = self.asks.iter().filter(|(_, w)| about(w));
        if let Some(id) = allowed.next().map(|(id, _)| id.clone()) {
            if self.desk.hands.settle(&dialog, ENTER) {
                self.asks.remove(&id);
                self.stands = None;
            }
            return Ok(());
        }
        if self.asks.values().any(is_open) {
            return Ok(());
        }
        let pending = asks::from_window(&dialog.words, self.id());
        self.journal.append(Body::Asked(pending.ask.clone()))?;
        self.asks.insert(
            pending.ask.id.clone(),
            Waiting {
                pending,
                whom: For::Window(dialog),
                tool: String::new(),
                agent: None,
                call: None,
            },
        );
        Ok(())
    }

    fn is_over(&mut self, call: &CallId) -> Result<(), LogError> {
        self.void(|waiting| waiting.call.as_ref() == Some(call))
    }

    /// Close the asks that nobody waits for any more; their hooks end with them.
    fn void(&mut self, which: impl Fn(&Waiting) -> bool) -> Result<(), LogError> {
        let gone: Vec<AskId> = self
            .asks
            .iter()
            .filter(|(_, waiting)| which(waiting))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.asks.remove(&id);
            self.journal.void(&id)?;
        }
        Ok(())
    }

    pub fn carry_out(&mut self, order: Order) -> Result<(), LogError> {
        match order {
            Order::Say { id, content, seq } => {
                let words = typed(&say_all(&content));
                let line = if self.desk.hands.place() == harness::Place::Terminal {
                    words.clone()
                } else {
                    let uuid = uuid_of(id.as_str());
                    self.record.known.insert(uuid.clone(), seq);
                    self.line(&uuid, &content_of(&content, &self.journal))
                };
                let untold = (!self.desk.hands.tell(&line)).then(|| Instant::now() + TRIES);
                self.given.push(Given {
                    seq,
                    words,
                    line,
                    untold,
                });
            }
            Order::Compact => {
                let words = if self.desk.hands.place() == harness::Place::Terminal {
                    "/compact".to_owned()
                } else {
                    let content = [json!({ "type": "text", "text": "/compact" })];
                    self.line(&uuid_of(&ItemId::fresh().0), &content)
                };
                self.desk.hands.tell(&words);
            }
            Order::Answer { ask, value } => self.answer(&ask, &value),
            Order::Stop => {
                self.void(|_| true)?;
                self.press_stop();
                self.stopping = Some(Stopping {
                    presses: 1,
                    again: Instant::now() + STOP_AGAIN,
                });
            }
        }
        Ok(())
    }

    fn answer(&mut self, ask: &AskId, value: &Value) {
        let Some(mut waiting) = self.asks.remove(ask) else {
            return;
        };
        let allows = waiting.pending.allows(value);
        self.answered = Some(Instant::now());
        match waiting.whom {
            For::Hook(mut stream) => {
                let said = waiting.pending.output(value).to_string();
                if let Err(error) = stream.write_all(said.as_bytes()) {
                    tracing::warn!(%error, "a hook did not take the answer");
                }
            }
            For::Window(dialog) => {
                // Not there as it was, it is asked again.
                let keys = if allows { ENTER } else { ESCAPE };
                self.desk.hands.settle(&dialog, keys);
                self.stands = None;
                return;
            }
            For::Allowed => {}
        }
        if allows {
            waiting.whom = For::Allowed;
            self.asks.insert(ask.clone(), waiting);
        }
    }

    /// A line of the protocol that the editor speaks with it.
    fn line(&self, uuid: &str, content: &[Value]) -> String {
        json!({
            "type": "user",
            "uuid": uuid,
            "session_id": self.record.uuid(),
            "message": { "role": "user", "content": content },
            "parent_tool_use_id": null,
        })
        .to_string()
    }

    fn press_stop(&self) {
        if self.desk.hands.place() == harness::Place::Terminal {
            self.desk.hands.press(ESCAPE);
        } else {
            let line = json!({
                "type": "control_request", "request_id": ItemId::fresh(), "request": { "subtype": "interrupt" },
            });
            self.desk.hands.tell(&line.to_string());
        }
    }

    /// Somebody wrote in the moment between the look at the box and the words.
    fn tell_again(&mut self, now: Instant) -> Result<(), LogError> {
        for given in &mut self.given {
            let Some(until) = given.untold else { continue };
            if self.desk.hands.tell(&given.line) {
                given.untold = None;
            } else if now >= until {
                self.given.retain(|g| g.untold.is_none());
                let fault = Fault::new("It could not be typed there.").with_next(WRITING);
                self.journal.end(None, TurnEnd::Failed(fault))?;
                break;
            }
        }
        Ok(())
    }

    /// The session is not open here any more. One in which nothing was said leaves nothing.
    pub async fn leave(mut self) -> Result<(), LogError> {
        self.catch_up()?;
        self.void(|_| true)?;
        self.journal.void_all()?;
        self.journal.end(None, TurnEnd::Stopped)?;
        let is_empty = self.journal.now().seq == 1;
        if let Some((_, attended)) = self.attended.take() {
            attended.leave().await;
        }
        if is_empty {
            std::fs::remove_dir_all(log::dir_of(&self.desk.home, self.id())?)?;
        }
        Ok(())
    }
}

fn opened(desk: &Desk, id: SessionId, cwd: &Path) -> Opened {
    Opened {
        format: FORMAT,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        root: id.clone(),
        id,
        parent: None,
        moved_from: None,
        machine: hostname(),
        cwd: cwd.to_owned(),
        harness: harness::Harness::id(&crate::harness::claude_code::ClaudeCode).to_owned(),
        profile: Some(desk.profile.clone()),
        tier: None,
        image: None,
    }
}

fn words_of(parts: &[Part]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            Part::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// Words as they can be typed: nothing in them is a key, and none are a shell command, which
/// would run with nobody asked.
fn typed(words: &str) -> String {
    let words: String = words
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    let words = words.trim();
    if words.starts_with('!') {
        format!(" {words}")
    } else {
        words.to_owned()
    }
}

/// The session as the deck reaches it.
struct Reached {
    desk: Desk,
    journal: Arc<Journal>,
}

impl Running for Reached {
    fn can_take(&self, order: &order::Order) -> Result<(), Refused> {
        let cannot = |why: &str| Err(Refused::Cannot(why.to_owned()));
        match &order.what {
            What::Say { content } if self.desk.hands.place() == harness::Place::Terminal => {
                if content.iter().any(|b| matches!(b, Block::Image { .. })) {
                    return cannot("A picture can only be given in its own window.");
                }
                self.has_room()
            }
            What::Say { .. } | What::Compact => self.has_room(),
            // The log refuses what nobody knows.
            What::Answer { .. } | What::Stop | What::Other(_) => Ok(()),
            What::End => cannot("It ends where it runs."),
            What::Set { .. } | What::Rewind { .. } => {
                cannot("Claude Code does that in its own window.")
            }
        }
    }

    fn order(&mut self, order: &order::Order) -> Result<(), Refused> {
        let order = match &order.what {
            What::Say { content } => Order::Say {
                id: ItemId(order.id.0.clone()),
                content: content.clone(),
                seq: self.journal.now().seq,
            },
            What::Answer { ask, value } => Order::Answer {
                ask: ask.clone(),
                value: value.clone(),
            },
            What::Compact => Order::Compact,
            _ => Order::Stop,
        };
        let id = self.journal.opened().id.clone();
        let sent = self.desk.orders.send((id, order));
        sent.map_err(|_| Refused::Cannot("It is not open there any more.".to_owned()))
    }

    fn is_busy(&self) -> bool {
        true
    }
}

impl Reached {
    fn has_room(&self) -> Result<(), Refused> {
        let why = match self.desk.hands.input() {
            Input::Free => return Ok(()),
            Input::Holds(_) => WRITING,
            Input::Asks(_) | Input::Away => ASKING,
        };
        Err(Refused::Cannot(why.to_owned()))
    }
}
