//! One session as an editor has it open: a thread that follows its events and sends them on, the
//! prompts that wait for their turn to end, and the questions that are shown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};

use super::asks::{self, Shape};
use super::updates::{UNSET, View, note};
use super::wire::{Fail, Wire};
use super::{AT, Dial, said};
use crate::model::api::ApiError;
use crate::session::ask::{Ask, Field, Stops};
use crate::session::block::say_all;
use crate::session::event::{Body, Event, TurnEnd};
use crate::session::ids::{AskId, ItemId, OrderId, PileId, SessionId};
use crate::session::live::Delta;
use crate::session::reading::Reading as _;
use crate::session::talk::{self, Heard};

/// The most of a file or image that is read to be shown.
const SHOWN_MAX: usize = 4 * 1024 * 1024;
/// The command that folds a conversation up.
const COMPACT: &str = "compact";

/// A prompt whose answer the editor waits for.
struct Prompt {
    request: Value,
    until: Until,
    cancelled: bool,
}

/// What ends a prompt.
#[derive(PartialEq, Eq)]
enum Until {
    /// The turn that this was said in.
    Said(ItemId),
    /// The next turn's end: it answered a question of that turn.
    Turn,
    /// The conversation is folded up, or nothing came of it.
    Folded,
}

/// A question on the editor's screen.
struct Dialog {
    request: u64,
    /// The child that asks, where it is not the session itself.
    child: Option<SessionId>,
}

#[derive(Default)]
struct State {
    view: View,
    /// Events up to this one were there before.
    until: u64,
    /// Whether those are shown.
    replays: bool,
    /// Told once they have been read.
    ready: Option<Sender<Result<(), Fail>>>,
    prompts: Vec<Prompt>,
    dialogs: HashMap<AskId, Dialog>,
    /// Asked in words: the next prompt answers it.
    question: Option<(SessionId, Ask)>,
    can_compact: bool,
}

impl Until {
    fn is_for(&self, id: &ItemId) -> bool {
        matches!(self, Self::Said(item) if item == id)
    }
}

impl State {
    /// The prompts that this is the end of; the others wait on.
    fn over(&mut self, is_end: impl Fn(&Until) -> bool) -> Vec<Prompt> {
        let prompts = std::mem::take(&mut self.prompts).into_iter();
        let (over, waiting) = prompts.partition(|prompt| is_end(&prompt.until));
        self.prompts = waiting;
        over
    }
}

pub(super) struct Bridge {
    pub id: SessionId,
    pub cwd: PathBuf,
    dial: Dial,
    wire: Arc<Wire>,
    forms: bool,
    state: Mutex<State>,
    over: AtomicBool,
}

impl Bridge {
    /// Follow session `id`, and wait until what was there before has been read. `replays`: the
    /// editor is given all of it.
    pub fn open(
        id: SessionId,
        cwd: &Path,
        (dial, wire): (Dial, Arc<Wire>),
        forms: bool,
        replays: bool,
    ) -> Result<Arc<Self>, Fail> {
        let shown = dial()?.get(&format!("sessions/{id}"))?;
        let (ready, is_ready) = channel();
        let bridge = Arc::new(Self {
            state: Mutex::new(State {
                view: View::of(cwd),
                until: shown
                    .pointer("/now/seq")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                replays,
                ready: Some(ready),
                ..State::default()
            }),
            id,
            cwd: cwd.to_owned(),
            dial,
            wire,
            forms,
            over: AtomicBool::new(false),
        });
        let follower = Arc::clone(&bridge);
        std::thread::spawn(move || follower.follow());
        is_ready
            .recv()
            .unwrap_or_else(|_| Err(Fail::internal("The session could not be read.")))?;
        Ok(bridge)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn follow(self: &Arc<Self>) {
        let mut log = talk::After::default();
        let ended = talk::listen(&*self.dial, &self.id, &mut log, &mut |heard| {
            self.hear(heard);
            !self.over.load(Ordering::Relaxed)
        });
        let why = match ended {
            Err(error) => Fail::from(error),
            Ok(()) => Fail::internal("The session is no longer open here."),
        };
        let mut state = self.state();
        if let Some(ready) = state.ready.take() {
            let _ = ready.send(Err(why.clone()));
        }
        for prompt in state.prompts.drain(..) {
            self.wire.answer(&prompt.request, Err(why.clone()));
        }
    }

    /// Stop following. The session goes on.
    pub fn close(&self) {
        self.over.store(true, Ordering::Relaxed);
    }

    fn hear(self: &Arc<Self>, heard: Heard) {
        match heard {
            Heard::Here(shown) => {
                let read = |at: &str| shown.get(at).cloned().unwrap_or_default();
                let mut state = self.state();
                let fields: Vec<Field> =
                    serde_json::from_value(read("options")).unwrap_or_default();
                state.view.offer(fields);
                state.can_compact = shown.pointer("/can/compact") == Some(&Value::Bool(true));
            }
            Heard::Said(value) if value.get("seq").is_some() => {
                match serde_json::from_value::<Event>(value) {
                    Ok(event) => self.event(&event),
                    Err(error) => tracing::warn!(%error, "an event could not be read"),
                }
            }
            Heard::Said(value) => {
                let Ok(delta) = serde_json::from_value::<Delta>(value) else {
                    return;
                };
                let mut state = self.state();
                if state.ready.is_none()
                    && let Some(update) = state.view.delta(&delta)
                {
                    self.wire.update(&self.id, &update);
                }
            }
            Heard::Away => {}
        }
    }

    fn read(&self, pile: &PileId) -> Option<Vec<u8>> {
        let path = format!("sessions/{}/piles/{pile}", self.id);
        // One more than is shown tells a longer one apart.
        let bytes = (self.dial)().ok()?.bytes(&path, SHOWN_MAX + 1).ok()?;
        (bytes.len() <= SHOWN_MAX).then_some(bytes)
    }

    fn event(self: &Arc<Self>, event: &Event) {
        let mut state = self.state();
        let is_new = event.seq > state.until;
        let ours = matches!(&event.body, Body::Said { id, .. }
            if state.prompts.iter().any(|p| p.until.is_for(id)));
        let shows = is_new || state.replays;
        let read = |pile: &PileId| if shows { self.read(pile) } else { None };
        let updates = state.view.take(event, ours, &read);
        if shows {
            // How it was set at the time is no news; how it is now is in the answer.
            let is_past = |update: &&Value| {
                !is_new && update.get("sessionUpdate") == Some(&json!("config_option_update"))
            };
            for update in updates.iter().filter(|u| !is_past(u)) {
                self.wire.update(&self.id, update);
            }
        }
        let mut open = Vec::new();
        if is_new {
            open.extend(self.news(&mut state, &event.body));
        }
        if event.seq >= state.until
            && let Some(ready) = state.ready.take()
        {
            let now = state.view.glance().out();
            open.extend(now.asks.into_iter().map(|asked| asked.ask));
            let _ = ready.send(Ok(()));
        }
        for ask in open {
            self.show(&mut state, ask, None);
        }
    }

    /// What something new ends for the editor; the question that it puts.
    fn news(&self, state: &mut State, body: &Body) -> Option<Ask> {
        match body {
            Body::Asked(ask) => return Some(ask.clone()),
            Body::Answered { ask, .. } => self.answered(state, ask),
            Body::Ended { said, how } => self.ended(state, said, how),
            Body::Shown { id, .. } => {
                for prompt in state.over(|until| until.is_for(id)) {
                    self.end(&prompt.request, "end_turn");
                }
            }
            Body::Window { carried, .. } if carried.is_some() => {
                self.folded(state, "The conversation is folded up.");
            }
            Body::Folding { off: true } => self.folded(state, "Nothing was folded up."),
            Body::Closed => self.close(),
            _ => {}
        }
        None
    }

    /// The question is closed, wherever it was answered.
    fn answered(&self, state: &mut State, ask: &AskId) {
        if let Some(dialog) = state.dialogs.remove(ask) {
            self.wire.withdraw(dialog.request);
        }
        if state.question.as_ref().is_some_and(|(_, q)| q.id == *ask) {
            state.question = None;
        }
    }

    fn ended(&self, state: &mut State, said: &[ItemId], how: &TurnEnd) {
        let over = state.over(|until| match until {
            Until::Said(item) => said.contains(item),
            Until::Turn => true,
            Until::Folded => false,
        });
        for prompt in over {
            let reason = match how {
                _ if prompt.cancelled => "cancelled",
                TurnEnd::Failed(fault) => {
                    self.wire.answer(&prompt.request, Err(Fail::from(fault)));
                    continue;
                }
                TurnEnd::Done => "end_turn",
                TurnEnd::Stopped => "cancelled",
                TurnEnd::Refused => "refusal",
            };
            self.end(&prompt.request, reason);
        }
    }

    /// Whoever asked for the conversation to be folded up hears how that went.
    fn folded(&self, state: &mut State, words: &str) {
        for prompt in state.over(|until| *until == Until::Folded) {
            if prompt.cancelled {
                self.end(&prompt.request, "cancelled");
            } else {
                self.wire.update(&self.id, &note(words));
                self.end(&prompt.request, "end_turn");
            }
        }
    }

    fn end(&self, request: &Value, reason: &str) {
        self.wire
            .answer(request, Ok(json!({ "stopReason": reason })));
    }

    /// Put a question to the editor. One that the team went on without is only told of, when its
    /// assumed answer is.
    fn show(self: &Arc<Self>, state: &mut State, ask: Ask, child: Option<SessionId>) {
        if ask.stops == Stops::Nothing || state.dialogs.contains_key(&ask.id) {
            return;
        }
        let (method, params) = match asks::shape(&ask, &self.id, self.forms) {
            Shape::Permission(params) => ("session/request_permission", params),
            Shape::Form(params) => ("elicitation/create", params),
            Shape::Words(words) => return self.ask_in_words(state, ask, child, &words),
        };
        let (request, answer) = self.wire.ask(method, &params);
        let dialog = Dialog {
            request,
            child: child.clone(),
        };
        state.dialogs.insert(ask.id.clone(), dialog);
        let bridge = Arc::clone(self);
        let is_call = method == "session/request_permission";
        std::thread::spawn(move || bridge.wait(&ask, child, &answer, is_call));
    }

    /// The question becomes a message, and the prompt that led to it is over: the next one is
    /// the answer.
    fn ask_in_words(&self, state: &mut State, ask: Ask, child: Option<SessionId>, words: &str) {
        if state.question.as_ref().is_some_and(|(_, q)| q.id == ask.id) {
            return;
        }
        self.wire.update(&self.id, &note(words));
        state.question = Some((child.unwrap_or_else(|| self.id.clone()), ask));
        for prompt in state.prompts.drain(..) {
            self.end(&prompt.request, "end_turn");
        }
    }

    /// Wait for the editor's answer to a question and give it to whoever asked.
    fn wait(
        &self,
        ask: &Ask,
        child: Option<SessionId>,
        answer: &Receiver<super::wire::Settled>,
        is_call: bool,
    ) {
        // Withdrawn: it was answered elsewhere.
        let result = answer.recv().ok();
        let value = result
            .as_ref()
            .and_then(|result| asks::answer(ask, result.as_ref()?));
        if is_call {
            let refused = value
                .as_ref()
                .is_some_and(|value| asks::is_refused(ask, value));
            let status = if refused { "failed" } else { "completed" };
            let update = json!({
                "sessionUpdate": "tool_call_update", "toolCallId": asks::call_of(ask),
                "status": status,
            });
            self.wire.update(&self.id, &update);
        }
        if result.is_none() {
            return;
        }
        let mut state = self.state();
        state.dialogs.remove(&ask.id);
        let Some(value) = value else {
            // Put away without an answer. A turn that is being stopped needs none.
            if !state.prompts.iter().any(|p| p.cancelled) {
                let words = asks::words(ask);
                self.ask_in_words(&mut state, ask.clone(), child, &words);
            }
            return;
        };
        drop(state);
        let to = child.as_ref().unwrap_or(&self.id);
        let what = json!({ "do": "answer", "ask": ask.id, "value": value });
        if let Err(error) = self.order(to, &OrderId::fresh(), what) {
            self.wire
                .update(&self.id, &note(&Fail::from(error).message));
        }
    }

    fn order(&self, to: &SessionId, id: &OrderId, what: Value) -> Result<(), ApiError> {
        talk::order(&(self.dial)()?, AT, to, id, what)
    }

    /// A prompt. It is answered here only when no turn comes of it.
    pub fn prompt(&self, request: &Value, content: &Value) -> Result<(), Fail> {
        let blocks = said::blocks(content, &self.cwd, &|bytes| {
            let path = format!("sessions/{}/piles", self.id);
            let kept = (self.dial)()?.send(&path, bytes)?;
            Ok(kept
                .get("pile")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into())
        })?;
        let text = say_all(&blocks);
        let question = self.state().question.clone();
        if let Some((to, ask)) = question {
            return self.answer_in_words(request, &to, &ask, &text);
        }
        if text.trim() == format!("/{COMPACT}") && self.state().can_compact {
            self.waits(request, Until::Folded);
            let what = json!({ "do": "compact" });
            return self.give(request, &self.id, &OrderId::fresh(), what);
        }
        let order = OrderId::fresh();
        self.waits(request, Until::Said(ItemId(order.0.clone())));
        self.give(
            request,
            &self.id,
            &order,
            json!({ "do": "say", "content": blocks }),
        )
    }

    fn answer_in_words(
        &self,
        request: &Value,
        to: &SessionId,
        ask: &Ask,
        text: &str,
    ) -> Result<(), Fail> {
        match asks::from_words(ask, text) {
            Ok(value) => {
                self.waits(request, Until::Turn);
                let what = json!({ "do": "answer", "ask": ask.id, "value": value });
                self.give(request, to, &OrderId::fresh(), what)?;
                let mut state = self.state();
                // Another may have come since.
                if state.question.as_ref().is_some_and(|(_, q)| q.id == ask.id) {
                    state.question = None;
                }
            }
            Err(why) => {
                self.wire.update(&self.id, &note(&why));
                self.end(request, "end_turn");
            }
        }
        Ok(())
    }

    fn waits(&self, request: &Value, until: Until) {
        self.state().prompts.push(Prompt {
            request: request.clone(),
            until,
            cancelled: false,
        });
    }

    /// Give the order that a prompt became; it was perhaps called off before it was taken.
    fn give(&self, request: &Value, to: &SessionId, id: &OrderId, what: Value) -> Result<(), Fail> {
        if let Err(error) = self.order(to, id, what) {
            let mut state = self.state();
            let before = state.prompts.len();
            state.prompts.retain(|p| p.request != *request);
            // It may have been answered already, by the end of the turn.
            return if state.prompts.len() < before {
                Err(error.into())
            } else {
                Ok(())
            };
        }
        let cancelled = |p: &Prompt| p.request == *request && p.cancelled;
        if self.state().prompts.iter().any(cancelled) {
            self.stop();
        }
        Ok(())
    }

    /// Call off the turn. `only`: when this prompt is one it waits for.
    pub fn cancel(&self, only: Option<&Value>) {
        let mut state = self.state();
        let mut any = false;
        for prompt in &mut state.prompts {
            if only.is_none_or(|request| *request == prompt.request) {
                prompt.cancelled = true;
                any = true;
            }
        }
        drop(state);
        if any || only.is_none() {
            self.stop();
        }
    }

    fn stop(&self) {
        if let Err(error) = self.order(&self.id, &OrderId::fresh(), json!({ "do": "stop" })) {
            tracing::warn!(error = %error.message, "the turn could not be stopped");
        }
    }

    /// The questions of the session's children, which nobody sees elsewhere in the editor.
    pub fn children_ask(self: &Arc<Self>, asks: Vec<(SessionId, Ask)>) {
        let mut state = self.state();
        let gone: Vec<AskId> = state
            .dialogs
            .iter()
            .filter(|(id, dialog)| {
                dialog.child.is_some() && !asks.iter().any(|(_, ask)| ask.id == **id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.answered(&mut state, &id);
        }
        let is_answered = state
            .question
            .as_ref()
            .is_some_and(|(of, q)| *of != self.id && !asks.iter().any(|(_, ask)| ask.id == q.id));
        if is_answered {
            state.question = None;
        }
        for (child, ask) in asks {
            self.show(&mut state, ask, Some(child));
        }
    }

    pub fn has_children(&self) -> bool {
        self.state()
            .view
            .glance()
            .children()
            .values()
            .any(|c| c.at_work)
    }

    pub fn settings(&self) -> Vec<Value> {
        self.state().view.settings(None)
    }

    /// Set one option, and give all of them as they are then.
    pub fn set(&self, key: &str, value: &str) -> Result<Vec<Value>, Fail> {
        if value == UNSET {
            return Ok(self.settings());
        }
        let what = json!({ "do": "set", "values": { key: value } });
        self.order(&self.id, &OrderId::fresh(), what)?;
        Ok(self.state().view.settings(Some((key, value))))
    }

    /// Tell the editor what can be called up by name.
    pub fn tell_commands(&self) {
        let listed = (self.dial)()
            .and_then(|client| client.get(&format!("sessions/{}/commands", self.id)))
            .unwrap_or_default();
        let update = json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": available(&listed, self.state().can_compact),
        });
        self.wire.update(&self.id, &update);
    }
}

/// What can be called up by name, as an editor reads it.
fn available(listed: &Value, can_compact: bool) -> Vec<Value> {
    let found = listed.get("commands").and_then(Value::as_array);
    let found = found.map(Vec::as_slice).unwrap_or_default();
    let mut all = Vec::new();
    if can_compact && !found.iter().any(|one| one["name"] == COMPACT) {
        all.push(json!({
            "name": COMPACT, "description": "Fold the conversation up to make room",
        }));
    }
    all.extend(found.iter().map(|command| {
        let text = |key: &str| command.get(key).and_then(Value::as_str).unwrap_or_default();
        let hint = match text("takes") {
            "" => "what it is for, if anything",
            takes => takes,
        };
        json!({
            "name": text("name"), "description": text("about"), "input": { "hint": hint },
        })
    }));
    all
}
