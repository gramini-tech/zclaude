//! The loop: ask the model, run what it calls, and again, until it has nothing left to do. Every
//! step is in the log before the next one starts, so a session goes on from any point.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::Notify;

use super::boot::Boot;
use super::cancel::Cancel;
use super::compact::{self, TOKEN};
use super::drive::{Drive, Request, Wish};
use super::facts::{self, Here, Sources};
use super::gate::act::{Act, Kind};
use super::gate::hooks::{self, Heard};
use super::model::{NoReply, Reply, Served, UNREADABLE};
use super::opinion::rules::Book;
use super::opinion::{Step, checks, claims, gates, signs};
use super::prompt;
use super::tools::{self, Cx, Done, Touch};
use super::wake;
use super::window::Window;
use crate::harness::Live;
use crate::house;
use crate::model::env::Env;
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Call, Event, Fault, Kept, Part, Stop, TurnEnd, calls};
use crate::session::ids::{ItemId, RequestId};
use crate::session::journal::Journal;
use crate::session::log::{LogError, Tail};
use crate::session::options::Chosen;
use crate::session::reading::{Reading as _, live};

/// The tier a session works at when none was chosen.
const TIER: &str = "T2";
/// The window of a model that says nothing of it.
const WINDOW: u64 = 128_000;
/// What a reply may have when nothing is known of the model.
const REPLY: u64 = 16_000;
/// The room that is kept free for a reply, before the window is rolled.
const RESERVE: u64 = 20_000;
/// What a summary may have.
const SUMMARY: u64 = 12_000;
/// How often a reply that ran into its limit is asked to go on.
const GO_ON: u32 = 3;
/// The same call with the same result this often gets a word, and this often ends the turn.
const REPEATS_TOLD: u32 = 3;
const REPEATS_END: u32 = 6;
/// A turn that hooks do not let end goes on at most this often.
const SENT_BACK: u32 = 5;
/// Said with whatever sends the model back after its account of the work, which else is lost behind
/// an answer to a hook.
const ACCOUNT: &str = "Only your last message is shown to the user as the result of this work. When this is dealt with, give the whole account of the work again, with what this changed in it; do not answer this note there.";

/// The tokens that a reply may have: what the person set, never above what the model can write (when
/// that is known), and never more than the window still holds.
pub(super) fn reply_limit(room: u64, size: u64, model: Option<u64>, person: Option<u64>) -> u64 {
    let most = model.unwrap_or(u64::MAX);
    person
        .or(model)
        .unwrap_or((room / 8).clamp(4000, 32_000))
        .min(most)
        .min(room.saturating_sub(size + room / 50))
        .max(1000)
}

/// What a reply says that leaves something for later.
const PROMISES: [&str; 9] = [
    "i'll report back",
    "i will report back",
    "i'll let you know",
    "i will let you know",
    "i'll keep you posted",
    "i'll keep you updated",
    "i'll check back",
    "i'll keep monitoring",
    "i'll keep an eye",
];

/// What a loop is made of.
pub struct Parts {
    pub journal: Arc<Journal>,
    pub live: Live,
    pub drive: Drive,
    pub chosen: Chosen,
    pub cx: Cx,
    pub boot: Boot,
    pub env: Env,
    /// Set when the person wants the window rolled.
    pub wished: Arc<AtomicBool>,
    /// Told when there may be something to do.
    pub wake: Arc<Notify>,
}

pub struct Loop {
    journal: Arc<Journal>,
    live: Live,
    drive: Drive,
    /// What the session is set to.
    chosen: Chosen,
    window: Window,
    tail: Tail,
    cx: Cx,
    boot: Arc<Boot>,
    /// The rules, told when their subject comes up.
    book: Book,
    env: Env,
    wished: Arc<AtomicBool>,
    wake: Arc<Notify>,
    /// What was said and may bring something along that is not told yet.
    unread: BTreeMap<u64, (ItemId, Vec<Block>)>,
    /// Who answered last.
    served: Option<Served>,
    /// The tokens of the last request and its reply, and what the window weighed then.
    full: Option<(u64, usize)>,
    /// Whether something was run since facts were last read.
    ran: bool,
    /// Whether hooks know that the session has started.
    has_begun: bool,
    /// A prompt that a hook refused, by its event: it is taken back once the turn has ended.
    refused: Option<u64>,
}

/// What the loop keeps in mind during one turn.
#[derive(Default)]
struct Mind {
    went_on: u32,
    /// The last reply was none: empty, or its calls were written as text.
    was_none: bool,
    /// The notes that a turn gets once: `promise`, `short`.
    once: BTreeSet<&'static str>,
    /// How often a hook did not let the turn end.
    sent_back: u32,
    /// The window was rolled and nothing has come of it yet: rolling again would not help.
    has_rolled: bool,
    last: Option<(String, Value, String)>,
    repeats: u32,
    has_called: bool,
}

/// What the checks say of a call that has just run: the lines for its result, and their records.
fn judged(cx: &Cx, call: &Call, done: &Done) -> Vec<(Block, Body)> {
    let laws = cx.gate.laws();
    let said = cx.past.judge(cx, |work| {
        let ours = checks::after(work, call, done);
        let ours = ours.iter().map(|note| (note.line(), note.body()));
        let now = Step::now(work, call, done);
        ours.chain(laws.signs.after(work, &now, &laws.places.root))
            .collect::<Vec<_>>()
    });
    let said = said.unwrap_or_default().into_iter();
    said.map(|(line, body)| (Block::text(line), body)).collect()
}

impl Loop {
    pub fn new(parts: Parts) -> Result<Self, LogError> {
        let tail = Tail::of(parts.journal.home(), &parts.journal.opened().id, 0)?;
        Ok(Self {
            window: Window::new(parts.journal.piles().clone()),
            journal: parts.journal,
            live: parts.live,
            drive: parts.drive,
            chosen: parts.chosen,
            cx: parts.cx,
            book: Book::read(&parts.boot.places).with(&parts.boot.taught),
            boot: Arc::new(parts.boot),
            env: parts.env,
            wished: parts.wished,
            wake: parts.wake,
            tail,
            unread: BTreeMap::new(),
            served: None,
            full: None,
            ran: false,
            has_begun: false,
            refused: None,
        })
    }

    /// Everything that was said gets its turn. Returns when the turn's end is in the log.
    pub async fn turn(&mut self, cancel: &Cancel) -> Result<(), LogError> {
        self.cx.cancel = cancel.clone();
        let mut mind = Mind::default();
        let mut was_done = self.was_done()?;
        loop {
            let mut how = if std::mem::take(&mut was_done) {
                self.catch_up()?;
                TurnEnd::Done
            } else {
                match self.step(cancel, &mut mind).await? {
                    Some(how) => how,
                    None => continue,
                }
            };
            if how == TurnEnd::Done {
                how = self.hear_children(cancel).await?;
            }
            wake::for_room(&self.journal, &mut how)?;
            if let TurnEnd::Failed(fault) = &how {
                let more = json!({ "error": fault.what });
                self.moment(hooks::STOP_FAILURE, "", more).await;
            }
            // A turn that is done reads first what was said in the meantime.
            let upto = (how == TurnEnd::Done).then(|| self.window.seq());
            if self.journal.end(upto, how.clone())? {
                wake::settle(&self.journal, &how, mind.has_called)?;
                if let Some(to) = self.refused.take() {
                    self.journal.append(Body::Rewound {
                        to,
                        touched: vec![],
                        left: vec![],
                    })?;
                }
                return Ok(());
            }
        }
    }

    /// Whether the model had finished when the worker before this one ended: it is not asked
    /// again for what it has said.
    fn was_done(&self) -> Result<bool, LogError> {
        let events = self.journal.events()?;
        let last = live(&events)
            .into_iter()
            .rev()
            .find_map(|event| match &event.body {
                Body::Replied { parts, stop, .. } => {
                    Some(*stop == Stop::Done && calls(parts).next().is_none())
                }
                Body::Said { .. } | Body::Ran { .. } => Some(false),
                Body::Told { text, .. } if !text.is_empty() => Some(false),
                _ => None,
            });
        Ok(last == Some(true))
    }

    /// A turn is not over while children are at work for it: whoever waits for its end waits for
    /// theirs. Returns when there is something to read, or nobody left to wait for.
    async fn hear_children(&mut self, cancel: &Cancel) -> Result<TurnEnd, LogError> {
        let mut grew = self.journal.follow();
        loop {
            grew.borrow_and_update();
            if cancel.is_cancelled() {
                return Ok(TurnEnd::Stopped);
            }
            let due = self.journal.laters().iter().map(|later| later.due_ms).min();
            let left = due.map(|due| due.saturating_sub(wake::now_ms()));
            if self.journal.said_after(self.window.seq())
                || self.journal.children_at_work().is_empty()
                || left == Some(0)
                || self.hear_of_jobs()?
            {
                return Ok(TurnEnd::Done);
            }
            if self.wished.swap(false, Ordering::SeqCst) {
                if !self.roll(cancel, "manual").await? {
                    return Ok(TurnEnd::Stopped);
                }
                continue;
            }
            tokio::select! {
                () = self.wake.notified() => {}
                changed = grew.changed() => if changed.is_err() {
                    return Ok(TurnEnd::Stopped);
                },
                () = cancel.cancelled() => {}
                () = tokio::time::sleep(Duration::from_millis(left.unwrap_or(u64::MAX >> 22))) => {}
            }
        }
    }

    /// Run the hooks for a moment, on a thread of their own, and tell the model what they add.
    async fn moment(&self, event: &'static str, subject: &str, more: Value) -> Heard {
        let laws = self.cx.gate.laws();
        if !laws.hooks.listen(event) {
            return Heard::default();
        }
        let (gate, subject) = (Arc::clone(&self.cx.gate), subject.to_owned());
        let heard = tokio::task::spawn_blocking(move || gate.moment(event, &subject, &more)).await;
        heard.unwrap_or_else(|error| {
            tracing::error!(%error, "the hooks were not run");
            Heard::default()
        })
    }

    /// Hooks may say something as a session starts, goes on, or has a new window. It is told
    /// when it is something else than last time.
    async fn begin(&mut self, how: &str) -> Result<(), LogError> {
        self.has_begun = true;
        let heard = self
            .moment(hooks::START, how, json!({ "source": how }))
            .await;
        let text = heard.context.join("\n\n");
        let key = "hook.start";
        let was = self.window.told().get(key).and_then(Value::as_str);
        if !text.is_empty() && was != Some(&text) {
            let told = facts::tell(key, json!(text), text.clone(), None);
            self.journal.append(told)?;
        }
        Ok(())
    }

    /// Read the settings, and everything else that a session starts from, again.
    fn reread(&mut self) {
        match Boot::read(self.boot.places.clone(), &self.env) {
            Ok(boot) => {
                self.cx.gate.renew(&boot);
                self.cx.more.set_servers(boot.servers.clone());
                self.book = Book::read(&boot.places).with(&boot.taught);
                self.boot = Arc::new(boot);
            }
            Err(fault) => tracing::warn!(%fault, "the settings stay as they were"),
        }
    }

    /// Between turns: a command that ended in the background is said to the model, which then has
    /// a turn. Whether there was one.
    pub fn hear_of_jobs(&self) -> Result<bool, LogError> {
        let news = facts::jobs(&self.cx);
        if news.is_empty() {
            return Ok(false);
        }
        for body in news {
            self.journal.append(body)?;
        }
        self.journal.append(Body::Said {
            id: ItemId::fresh(),
            by: Author::Harness,
            content: vec![Block::text("A command in the background has ended.")],
        })?;
        Ok(true)
    }

    /// Roll the window now, because the person said so.
    pub async fn compact(&mut self, cancel: &Cancel) -> Result<(), LogError> {
        self.catch_up()?;
        if self.window.messages().len() > 1 {
            self.roll(cancel, "manual").await?;
        } else {
            self.journal.append(Body::Folding { off: true })?;
        }
        self.wished.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// Bring the window up to the log.
    fn catch_up(&mut self) -> Result<(), LogError> {
        loop {
            while let Some(event) = self.tail.event()? {
                if matches!(event.body, Body::Rewound { .. }) {
                    self.again()?;
                } else {
                    self.take(&event)?;
                }
            }
            if self.window.is_open() {
                return Ok(());
            }
            self.open(None, 0)?;
        }
    }

    fn take(&mut self, event: &Event) -> Result<(), LogError> {
        self.chosen.take(event);
        match &event.body {
            Body::Said { id, by, content } if by.leads(self.journal.opened().parent.as_ref()) => {
                self.unread.insert(event.seq, (id.clone(), content.clone()));
            }
            Body::Told { key, .. } => self.unread.retain(|_, (id, _)| *key != prompt::key_of(id)),
            Body::Replied { upto, .. } => self.unread.retain(|seq, _| seq > upto),
            _ => {}
        }
        self.window.take(event)?;
        if matches!(event.body, Body::Replied { .. })
            && let Some(used) = self.served.as_ref().and_then(|s| s.used)
        {
            self.full = Some((used, self.window.weight()));
        }
        Ok(())
    }

    /// Read the log from its start: a rewind took something back.
    fn again(&mut self) -> Result<(), LogError> {
        let events = self.journal.events()?;
        self.window = Window::new(self.journal.piles().clone());
        self.unread.clear();
        for event in live(&events) {
            self.take(event)?;
        }
        self.full = None;
        let last = events.last().map_or(0, |e| e.seq);
        self.tail = Tail::of(self.journal.home(), &self.journal.opened().id, last)?;
        Ok(())
    }

    /// Freeze a prefix, and start a window with it.
    fn open(&self, carried: Option<String>, upto: u64) -> Result<(), LogError> {
        let piles = self.journal.piles();
        let session = &self.journal.opened().id;
        let left_out = if self.cx.past.is_off() {
            BTreeSet::new()
        } else {
            signs::left_out(&self.boot.taught, session.as_str(), upto)
        };
        self.journal.append(Body::Window {
            system: piles.keep(self.boot.system(&left_out).to_string().as_bytes())?,
            tools: piles.keep(tools::definitions().to_string().as_bytes())?,
            carried: match carried {
                Some(carried) => Some(piles.keep(carried.as_bytes())?),
                None => None,
            },
            upto,
        })?;
        for body in signs::untold(&left_out) {
            self.journal.append(body)?;
        }
        Ok(())
    }

    /// Fold the conversation up. `false`: it was stopped, and nothing has changed.
    async fn roll(&mut self, cancel: &Cancel, by: &str) -> Result<bool, LogError> {
        self.journal.append(Body::Folding { off: false })?;
        let _ = self
            .moment(hooks::COMPACT, by, json!({ "trigger": by }))
            .await;
        let mut summary = None;
        let wish = self.wish();
        for _ in 0..2 {
            let request = Request {
                wish: &wish,
                size: self.size(),
                limit: SUMMARY,
                say: Some(compact::ASK),
                item: ItemId::fresh(),
                id: RequestId::fresh(),
            };
            // Its words are not shown: they are no reply to anybody.
            let nobody = Live::default();
            match (self.drive)
                .ask(&mut self.window, &request, &nobody, cancel)
                .await
            {
                Ok(reply) => {
                    summary = text_of(&reply.parts);
                    if summary.is_some() {
                        break;
                    }
                }
                Err(NoReply::Cancelled(_)) => {
                    self.journal.append(Body::Folding { off: true })?;
                    return Ok(false);
                }
                Err(NoReply::TooLong | NoReply::Program(_)) => break,
                Err(NoReply::Failed(fault)) => {
                    tracing::warn!(%fault, "no summary of the conversation");
                }
            }
        }
        if let Some(summary) = &summary {
            self.journal.append(Body::Folded {
                summary: summary.clone(),
            })?;
        }
        let events = self.journal.events()?;
        let upto = self.window.seq();
        let mut counted = live(&events);
        counted.retain(|event| event.seq <= upto);
        let carried = compact::carried(&counted, self.window.messages(), summary.as_deref());
        // The next window starts from the files as they are now.
        self.reread();
        self.open(Some(carried), upto)?;
        self.full = None;
        self.catch_up()?;
        self.begin("compact").await?;
        Ok(true)
    }

    /// Which model is asked for, and how hard it is to think: as the session is set, else as the
    /// person's settings have it.
    fn wish(&self) -> Wish {
        let settings = &self.boot.settings;
        Wish {
            tier: self.chosen.tier.clone().unwrap_or_else(|| TIER.to_owned()),
            effort: self.chosen.effort.clone().or_else(|| settings.effort()),
        }
    }

    /// The window of the model that answers, as far as it is known, and what the person set.
    fn room(&self) -> Option<u64> {
        let served = self.served.as_ref()?;
        let window = served.window.unwrap_or(WINDOW);
        let wish = self.boot.settings.compact_at(&served.model);
        Some(wish.map_or(window, |wish| wish.min(window)))
    }

    /// The tokens of the next request, near enough and rather too many.
    fn size(&self) -> u64 {
        let weight = self.window.weight();
        let (known, then) = self.full.unwrap_or((0, 0));
        known + (weight.saturating_sub(then) / TOKEN) as u64
    }

    /// Let hooks see what the person said and no request has read yet; the turn's end when they
    /// refuse it.
    async fn submit(&mut self) -> Result<Option<TurnEnd>, LogError> {
        for (seq, (_, said)) in self.unread.clone() {
            let more = json!({ "prompt": say_all(&said) });
            let heard = self.moment(hooks::PROMPT, "", more).await;
            if heard.denies() {
                self.refused = Some(seq);
                return Ok(Some(TurnEnd::Failed(Fault::new(format!(
                    "A hook refused the prompt: {}",
                    heard.reason
                )))));
            }
            for text in heard.context {
                self.journal
                    .append(facts::tell("hook", Value::Null, text, None))?;
            }
        }
        self.house_hears().await
    }

    /// The person's word to the house needs no model; the turn's end when nothing else was said.
    async fn house_hears(&mut self) -> Result<Option<TurnEnd>, LogError> {
        // A child's words are another session's.
        if self.journal.opened().parent.is_some() {
            return Ok(None);
        }
        let is_alone = self.unread.len() == 1;
        for (seq, (id, said)) in self.unread.clone() {
            let (at, env, text) = (self.boot.places.clone(), self.env.clone(), say_all(&said));
            let heard = tokio::task::spawn_blocking(move || house::start::hear(&text, &at, &env));
            let Ok(Some(answer)) = heard.await else {
                continue;
            };
            if is_alone {
                self.journal.append(Body::Replied {
                    id: ItemId::fresh(),
                    upto: seq,
                    parts: vec![Part::Text { text: answer }],
                    stop: Stop::Done,
                    request: None,
                    kept: None,
                })?;
                self.catch_up()?;
                return Ok(Some(TurnEnd::Done));
            }
            self.journal.append(facts::tell(
                &prompt::key_of(&id),
                Value::Bool(true),
                answer,
                None,
            ))?;
        }
        Ok(None)
    }

    /// Tell what is new before a request.
    async fn tell_facts(&mut self) -> Result<(), LogError> {
        let unread = std::mem::take(&mut self.unread);
        let (boot, cx) = (Arc::clone(&self.boot), self.cx.clone());
        let (served, ran) = (self.served.clone(), std::mem::take(&mut self.ran));
        let used = self.room().map(|room| self.size() * 100 / room.max(1));
        let told = self.window.told().clone();
        let news = tokio::task::spawn_blocking(move || {
            let now = Sources::read(&boot);
            let mut news: Vec<Body> = unread
                .values()
                .flat_map(|(id, said)| prompt::attached(id, said, &now.skills, &cx))
                .collect();
            if *cx.more.skills() != now.skills {
                cx.more.set_skills(now.skills.clone());
            }
            if *cx.more.roles() != now.roles {
                cx.more.set_roles(now.roles.clone());
            }
            let here = Here {
                boot: &boot,
                cx: &cx,
                served: served.as_ref(),
                used,
                ran,
                now,
            };
            let mut facts = facts::news(&told, &here);
            facts.append(&mut news);
            facts
        });
        match news.await {
            Ok(news) => {
                for body in news {
                    self.journal.append(body)?;
                }
            }
            Err(error) => tracing::error!(%error, "what is new was not told"),
        }
        self.catch_up()
    }

    /// One request and what follows from its reply; the turn's end when there is one.
    async fn step(
        &mut self,
        cancel: &Cancel,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        if cancel.is_cancelled() {
            return Ok(Some(TurnEnd::Stopped));
        }
        if self.cx.gate.take_stale() {
            self.reread();
        }
        self.catch_up()?;
        if !self.has_begun {
            let is_new = self.window.is_unused();
            self.begin(if is_new { "startup" } else { "resume" })
                .await?;
        }
        if let Some(end) = self.submit().await? {
            return Ok(Some(end));
        }
        if let Some(why) = self.cx.gate.take_halt() {
            return Ok(Some(halted(&why)));
        }
        self.tell_facts().await?;
        let (size, room) = (self.size(), self.room());
        let is_full = room.is_some_and(|room| size + RESERVE.min(room / 5) > room);
        if self.wished.swap(false, Ordering::SeqCst) || (is_full && !mind.has_rolled) {
            mind.has_rolled = true;
            return self.rolled(cancel).await;
        }
        let output = self.served.as_ref().and_then(|s| s.output);
        let limit = room.map_or(REPLY, |room| {
            reply_limit(room, size, output, self.boot.settings.reply())
        });
        let upto = self.window.seq();
        let wish = self.wish();
        let request = Request {
            wish: &wish,
            size,
            limit,
            say: None,
            item: ItemId::fresh(),
            id: RequestId::fresh(),
        };
        let began = Instant::now();
        let asked = (self.drive)
            .ask(&mut self.window, &request, &self.live, cancel)
            .await;
        let ms = millis(began);
        let (item, id) = (request.item, request.id);
        let replied = |parts: Vec<Part>, stop: Stop, kept: Option<Kept>| Body::Replied {
            id: item,
            upto,
            parts,
            stop,
            // A program asks by itself, once or more often, and names no request.
            request: kept.is_none().then_some(id),
            kept,
        };
        let Reply {
            parts,
            stop,
            served,
            kept,
        } = match asked {
            Ok(reply) => reply,
            Err(NoReply::Cancelled(parts)) => {
                if !parts.is_empty() {
                    self.journal
                        .append_timed(replied(parts, Stop::Cut, None), Some(ms))?;
                }
                return Ok(Some(TurnEnd::Stopped));
            }
            Err(NoReply::TooLong) => return self.too_long(cancel, mind).await,
            Err(NoReply::Program(plan)) => {
                let fault = Fault::new(format!("{plan} could not be used."));
                return Ok(Some(TurnEnd::Failed(fault)));
            }
            Err(NoReply::Failed(fault)) => return Ok(Some(TurnEnd::Failed(fault))),
        };
        self.served = Some(served);
        if matches!(stop, Stop::Empty | Stop::Written) {
            return self.no_reply(&stop, mind);
        }
        if stop == Stop::TooLong {
            return self.too_long(cancel, mind).await;
        }
        (mind.was_none, mind.has_rolled) = (false, false);
        self.journal
            .append_timed(replied(parts.clone(), stop.clone(), kept), Some(ms))?;
        self.after(&parts, &stop, mind, cancel).await
    }

    /// A reply that is none is not kept, and is asked for once more: only reasoning cannot be sent
    /// back, and calls written as text would teach the model to write the next ones so too.
    fn no_reply(&mut self, stop: &Stop, mind: &mut Mind) -> Result<Option<TurnEnd>, LogError> {
        let is_written = *stop == Stop::Written;
        if std::mem::replace(&mut mind.was_none, true) {
            let why = if is_written {
                "The model wrote its tool calls as text, twice: nothing of them ran."
            } else {
                "The model answered twice with nothing."
            };
            let next = "Say it in other words, or choose another model.";
            return Ok(Some(TurnEnd::Failed(Fault::new(why).with_next(next))));
        }
        if is_written {
            self.tell(
                "written",
                "Your last reply wrote its tool calls out as text, so none of them ran, and it was left out here. Make them again as real tool calls.",
            )?;
        }
        Ok(None)
    }

    /// What a reply asks for.
    async fn after(
        &mut self,
        parts: &[Part],
        stop: &Stop,
        mind: &mut Mind,
        cancel: &Cancel,
    ) -> Result<Option<TurnEnd>, LogError> {
        if *stop == Stop::Refused {
            return Ok(Some(TurnEnd::Refused));
        }
        let called: Vec<Call> = calls(parts).cloned().collect();
        if !called.is_empty() {
            mind.has_called = true;
            return self.run(called, mind).await;
        }
        match stop {
            Stop::Length => {
                mind.went_on += 1;
                if mind.went_on > GO_ON {
                    return Ok(Some(TurnEnd::Failed(Fault::new(
                        "The reply ran into its length limit again and again.",
                    ))));
                }
                self.tell(
                    "length",
                    "Your reply reached its length limit. Go on exactly where it stopped.",
                )?;
                Ok(None)
            }
            Stop::Paused => Ok(None),
            _ if !mind.once.contains("promise") && self.has_promised(parts) => {
                mind.once.insert("promise");
                self.tell(
                    "promise",
                    "You said that you will come back to this, and nothing runs that would wake you: when this turn ends, nothing more happens until the user writes. Do it now, or say what is left undone.",
                )?;
                self.tell("account", ACCOUNT)?;
                Ok(None)
            }
            _ => self.finish(parts, mind, cancel).await,
        }
    }

    /// The model has nothing left to do; what the log shows, or a hook, may see that otherwise.
    async fn finish(
        &self,
        parts: &[Part],
        mind: &mut Mind,
        cancel: &Cancel,
    ) -> Result<Option<TurnEnd>, LogError> {
        if mind.once.insert("short")
            && self
                .is_short_of(&text_of(parts).unwrap_or_default(), cancel)
                .await?
        {
            return Ok(None);
        }
        let more = json!({
            "stop_hook_active": mind.sent_back > 0,
            "last_assistant_message": text_of(parts),
        });
        let heard = self.moment(hooks::STOP, "", more).await;
        if let Some(why) = self.cx.gate.take_halt() {
            tracing::info!(why, "a hook ends the turn");
            return Ok(Some(TurnEnd::Done));
        }
        if !heard.denies() || mind.sent_back >= SENT_BACK {
            return Ok(Some(TurnEnd::Done));
        }
        mind.sent_back += 1;
        self.tell("hook", &heard.reason)?;
        self.tell("account", ACCOUNT)?;
        Ok(None)
    }

    /// Look once a turn at what the final message claims beyond the commands, and at what it
    /// leaves open without a word; whether the model was told something to answer.
    async fn is_short_of(&self, message: &str, cancel: &Cancel) -> Result<bool, LogError> {
        let looked = self.cx.past.judge(&self.cx, |work| {
            let open = checks::left_open(work, message);
            (
                checks::red_behind(work),
                open,
                claims::request(work, message),
            )
        });
        let Some((red, open, request)) = looked else {
            return Ok(false);
        };
        for body in red {
            self.journal.append(body)?;
        }
        let mut notes: Vec<_> = open.into_iter().collect();
        if let Some(request) = request {
            let asker = self.drive.asker();
            notes.extend(claims::check(asker, &request, claims::LIMIT, cancel).await);
        }
        for note in &notes {
            self.journal.append(note.told())?;
        }
        if !notes.is_empty() {
            self.tell("account", ACCOUNT)?;
        }
        Ok(!notes.is_empty() && !cancel.is_cancelled())
    }

    /// Before calls run: the rules of a subject that comes up, and, before the project is changed
    /// for the first time, whether it is production.
    fn before(&self, called: &[Call]) -> Result<(), LogError> {
        if self.cx.past.is_off() {
            return Ok(());
        }
        let places = &self.boot.places;
        let told = self.window.told();
        for body in self.book.told(called, &self.cx.cwd, &places.root, told) {
            self.journal.append(body)?;
        }
        let is_change =
            |act: &Act| matches!(&act.kind, Kind::Write(path) if path.starts_with(&places.root));
        let changes = called.iter().any(|call| {
            let tool = tools::find(&call.name);
            tool.is_some_and(|t| t.acts(&call.input, &self.cx.cwd).iter().any(is_change))
        });
        if !changes || !places.root.join(".git").exists() || gates::production(places).is_some() {
            return Ok(());
        }
        let ask = gates::is_it_production(&self.journal.opened().id);
        if self.journal.knows(&ask.id) {
            return Ok(());
        }
        let (id, value) = (ask.id.clone(), ask.recommended.clone().unwrap_or_default());
        self.journal.append(Body::Asked(ask))?;
        self.journal.append(Body::Answered {
            ask: id,
            by: Author::Harness,
            value,
            assumed: true,
        })?;
        if let Err(error) = gates::assume_no_production(places) {
            tracing::warn!(%error, "the next session asks again whether this is production");
        }
        Ok(())
    }

    fn has_promised(&self, parts: &[Part]) -> bool {
        let text = text_of(parts)
            .unwrap_or_default()
            .to_lowercase()
            .replace('\u{2019}', "'");
        PROMISES.iter().any(|says| text.contains(says))
            && !self.cx.jobs.is_busy()
            && !self.journal.is_waiting_for_a_wake()
    }

    async fn rolled(&mut self, cancel: &Cancel) -> Result<Option<TurnEnd>, LogError> {
        let done = self.roll(cancel, "auto").await?;
        Ok((!done).then_some(TurnEnd::Stopped))
    }

    /// The conversation did not fit: roll the window, and when that did not help, say so.
    async fn too_long(
        &mut self,
        cancel: &Cancel,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        if std::mem::replace(&mut mind.has_rolled, true) {
            return Ok(Some(TurnEnd::Failed(
                Fault::new("The conversation does not fit the model, even folded up.").with_next(
                    "Start a new session for the rest, or choose a model with a larger window.",
                ),
            )));
        }
        self.rolled(cancel).await
    }

    fn tell(&self, key: &str, text: &str) -> Result<(), LogError> {
        self.journal
            .append(Body::Told {
                key: key.to_owned(),
                value: Value::Null,
                text: text.to_owned(),
                quoted: None,
            })
            .map(|_| ())
    }

    /// Run a reply's calls: those that only read all at once, the others one by one, in order.
    async fn run(
        &mut self,
        called: Vec<Call>,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        self.before(&called)?;
        self.ran |= called.iter().any(is_running);
        let mut called = called.into_iter().peekable();
        while let Some(first) = called.next() {
            let mut group = vec![first];
            while group.iter().all(is_reading) && called.peek().is_some_and(is_reading) {
                group.extend(called.next());
            }
            let mut running = tokio::task::JoinSet::new();
            for call in group {
                let (cx, journal) = (self.cx.clone(), Arc::clone(&self.journal));
                running.spawn_blocking(move || {
                    let began = Instant::now();
                    let mut done = run_one(&call, &cx);
                    let said = say_all(&done.shown);
                    let ms = millis(began);
                    let notes = if is_reading(&call) {
                        vec![]
                    } else {
                        judged(&cx, &call, &done)
                    };
                    let (lines, notes): (Vec<Block>, Vec<Body>) = notes.into_iter().unzip();
                    done.shown.extend(lines);
                    let ran = Body::Ran {
                        call: call.id.clone(),
                        how: done.how,
                        shown: done.shown,
                        full: done.full,
                        touched: done.touched,
                    };
                    journal.append_timed(ran, Some(ms))?;
                    for note in notes {
                        journal.append(note)?;
                    }
                    Ok((call, said))
                });
            }
            while let Some(ended) = running.join_next().await {
                match ended {
                    Ok(Ok((call, said))) => {
                        if let Some(end) = self.count(call, said, mind)? {
                            return Ok(Some(end));
                        }
                    }
                    Ok(Err(error)) => return Err(error),
                    // The tool's own code failed: the call stays without a result, which the
                    // model is told as such.
                    Err(error) => tracing::error!(%error, "a tool broke"),
                }
            }
            if let Some(why) = self.cx.gate.take_halt() {
                return Ok(Some(halted(&why)));
            }
        }
        Ok(None)
    }

    /// Watch for a model that does the same thing over and over.
    fn count(
        &self,
        call: Call,
        said: String,
        mind: &mut Mind,
    ) -> Result<Option<TurnEnd>, LogError> {
        let now = (call.name, call.input, said);
        if mind.last.as_ref() == Some(&now) {
            mind.repeats += 1;
        } else {
            mind.repeats = 1;
            mind.last = Some(now);
        }
        if mind.repeats == REPEATS_TOLD {
            self.tell(
                "repeat",
                "The same call has now given the same result three times. Do something else, or say what is in the way.",
            )?;
        }
        Ok((mind.repeats >= REPEATS_END).then(|| {
            TurnEnd::Failed(Fault::new(
                "The model made the same call six times with the same result, so the turn was ended.",
            ))
        }))
    }
}

fn halted(why: &str) -> TurnEnd {
    TurnEnd::Failed(Fault::new(format!("A hook ended the turn: {why}")))
}

/// The words of a reply; `None` when it has none.
fn text_of(parts: &[Part]) -> Option<String> {
    let words: Vec<&str> = parts
        .iter()
        .filter_map(|p| match p {
            Part::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let text = words.join("\n");
    (!text.trim().is_empty()).then_some(text)
}

fn millis(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn is_reading(call: &Call) -> bool {
    tools::find(&call.name).is_none_or(|t| t.touch(&call.input) <= Touch::Reach)
}

fn is_running(call: &Call) -> bool {
    tools::find(&call.name).is_some_and(|t| t.touch(&call.input) == Touch::Run)
}

fn run_one(call: &Call, cx: &Cx) -> Done {
    let Some(tool) = tools::find(&call.name) else {
        let names: Vec<&str> = tools::all().iter().map(|t| t.name()).collect();
        return Done::failed(format!(
            "There is no tool {:?}. There is {}.",
            call.name,
            names.join(", ")
        ));
    };
    if call.input.get(UNREADABLE).is_some() {
        return Done::failed(
            "The arguments were cut off or are not JSON, so nothing was done. Send them again, in smaller parts if they are long.",
        );
    }
    if cx.cancel.is_cancelled() {
        return Done::stopped();
    }
    cx.gate.perform(tool, Some(&call.id), &call.input, cx)
}
