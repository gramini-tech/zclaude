//! The screen of a cdeck session in a terminal: finished things are printed once into the
//! terminal's own scrollback, and a few live rows stay at the bottom. It is a client of the
//! session API and nothing else: events come in as messages, what the person wants goes out as
//! orders with ids, and what a harness can do is what its `can` says.

pub mod asks;
mod calls;
mod choices;
mod commands;
pub mod compose;
mod drawn;
mod lines;
mod offer;
mod rows;
pub mod run;
pub mod view;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

use self::asks::{Panel, Pressed, words};
use self::compose::{Composer, Do, Focus, Input, Moment, TWICE, Table};
use self::offer::{Did, Offer};
use self::view::View;
use crate::harness::Delta;
use crate::host::live::Live;
use crate::session::ask::{self, Ask, Choice, Field, FieldKind, Stops, Want};
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Event};
use crate::session::ids::{AskId, OrderId, PileId, SessionId};
use crate::session::order::What;
use crate::ui::blocks::Look;
use crate::ui::keys::{Keypress, Name};
use crate::ui::markdown::{Span, clean, inked, wrap};
use crate::ui::terminal::Colour;
use crate::ui::theme::Ink;

/// Where orders from this screen come from, as a session's log names it.
pub(crate) const AT: &str = "terminal";
/// The most rows that stay at the bottom.
const LIVE_ROWS: usize = 12;
/// How long after a question appears Enter and digits are still what was typed before it.
const SETTLE: Duration = Duration::from_millis(300);
/// How long a notice stays.
const NOTICE: Duration = Duration::from_secs(6);
/// The most of a reply that the clipboard code is asked to take.
const COPY_MAX: usize = 100_000;
/// The most of an output that `/show` prints.
const OUTPUT_MAX: usize = 256 * 1024;

/// What reaches the screen from outside.
#[derive(Debug)]
pub(crate) enum Msg {
    Event(Box<Event>),
    Delta(Delta),
    Connected(bool),
    /// `GET sessions/{id}`.
    Shown(Value),
    /// `GET sessions`.
    Teams(Value),
    /// An order was taken, still waits, or was refused.
    Sent {
        order: String,
        result: Result<bool, String>,
    },
    Notice(String),
    /// `GET sessions/{id}/commands`.
    Commands(Value),
    /// `GET sessions/{id}/files`, and what they were to be like.
    Files(String, Value),
    /// What was asked for with [`Out::Show`].
    Output(PileId, Vec<u8>),
    Account(Box<Live>),
}

/// What the screen wants done.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Order {
        to: SessionId,
        order: Value,
    },
    /// `POST sessions`, then go to it.
    Open(Value),
    Switch(SessionId),
    /// Fetch an output of the session, by its number.
    Show(PileId),
    /// What can be called up in the session.
    Commands,
    /// The files that these letters may mean.
    Files(String),
    /// Bytes for the terminal itself.
    Raw(String),
    Menu,
    Suspend,
    Leave,
}

/// A session of this machine, as `GET sessions` lists it.
#[derive(Debug, Clone, Default)]
struct Team {
    id: String,
    root: String,
    cwd: String,
    title: String,
    state: String,
    /// The account that answered it last.
    account: String,
    asks: Vec<Ask>,
}

impl Team {
    fn read(row: &Value) -> Option<Self> {
        let text = |at: &str| {
            row.pointer(at)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let id = text("/opened/id");
        (!id.is_empty()).then(|| Self {
            id,
            root: text("/opened/root"),
            cwd: text("/opened/cwd"),
            title: text("/now/title"),
            state: text("/now/state"),
            account: text("/account"),
            asks: row
                .pointer("/now/asks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|a| serde_json::from_value(a.clone()).ok())
                .collect(),
        })
    }
}

/// What the screen itself asks, with the same panel as a session's asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Resume,
    Rewind,
    Confirm(u64),
    PutBack(u64),
    Settings,
}

/// Something sent that the log does not show yet.
#[derive(Debug, Clone)]
struct Sending {
    order: String,
    text: String,
}

/// The one field of a picker.
fn picker(title: &str, options: Vec<(String, String)>, now: Option<&str>) -> Panel {
    let options = options
        .into_iter()
        .map(|(value, label)| Choice {
            value,
            label,
            help: String::new(),
            preview: String::new(),
        })
        .collect();
    let field = Field {
        key: "v".to_owned(),
        label: String::new(),
        is: FieldKind::Choice {
            options,
            many: false,
            free: false,
        },
        required: true,
        now: now.map(Value::from),
        help: String::new(),
    };
    own_ask(title, vec![field])
}

fn own_ask(title: &str, fields: Vec<Field>) -> Panel {
    Panel::new(
        Ask {
            id: AskId::fresh(),
            from: SessionId::from(""),
            about: None,
            title: title.to_owned(),
            why: Vec::new(),
            want: Want::Form { fields },
            recommended: None,
            undoable: false,
            stops: Stops::All,
            until_ms: None,
        },
        false,
    )
}

/// The clipboard code (OSC 52) for `text`.
#[must_use]
pub fn osc52(text: &str) -> String {
    let data = base64::engine::general_purpose::STANDARD.encode(text);
    format!("\u{1b}]52;c;{data}\u{7}")
}

const HELP: &str = "Enter send (while it works: steer) · Alt-Enter or Ctrl-J new line · Up, Down history\n\
Esc clear; twice while it works: stop · Ctrl-C stop, or twice to leave · Ctrl-D leave · Ctrl-] or Alt-Z menu\n\
1-9 answer a question · Tab on an empty line: back to the question\n\
/ names a command and @ a file: arrows choose, Tab puts it in · ! runs a command of your own\n\
/new /resume /rewind /model /compact /copy /help · /show 12: all of output #12 · the other /names are the session's own (/help lists them)\n\
Leaving never ends the session.";

pub struct Deck {
    id: SessionId,
    view: View,
    composer: Composer,
    /// What the name that is being typed may be.
    offer: Offer,
    table: Table,
    look: Look,
    colour: Colour,
    /// The session's question, and the screen's own, which comes first.
    ask: Option<Panel>,
    own: Option<(Purpose, Panel)>,
    /// Whether the question has the keys.
    focused: bool,
    appeared: Option<Instant>,
    sending: Vec<Sending>,
    /// Asks answered here, with the order that did it, until their events say so.
    answered: BTreeMap<AskId, String>,
    teams: Vec<Team>,
    can: Value,
    /// What of the session can be set.
    options: Vec<Field>,
    live: Option<Live>,
    connected: bool,
    notice: Option<(String, Instant)>,
    stopped_at: Option<Instant>,
    printed: Vec<String>,
    /// A rewind was ordered from here: its event brings the offer to put back.
    rewinding: bool,
}

impl Deck {
    #[must_use]
    pub fn new(id: SessionId, look: Look, colour: Colour) -> Self {
        Self {
            id,
            view: View::default(),
            composer: Composer::default(),
            offer: Offer::default(),
            table: Table::default(),
            look,
            colour,
            ask: None,
            own: None,
            focused: false,
            appeared: None,
            sending: Vec::new(),
            answered: BTreeMap::new(),
            teams: Vec::new(),
            can: Value::Null,
            options: Vec::new(),
            live: None,
            connected: true,
            notice: None,
            stopped_at: None,
            printed: Vec::new(),
            rewinding: false,
        }
    }

    #[must_use]
    pub fn id(&self) -> &SessionId {
        &self.id
    }

    pub fn resize(&mut self, look: Look) {
        self.look = look;
    }

    #[must_use]
    pub const fn look(&self) -> Look {
        self.look
    }

    /// The lines that became finished since the last call.
    pub fn drain(&mut self) -> Vec<String> {
        std::mem::take(&mut self.printed)
    }

    /// The account that answered the session last; before that, the profile it was opened on.
    #[must_use]
    pub fn profile(&self) -> &str {
        let mine = self.teams.iter().find(|team| team.id == self.id.as_str());
        if let Some(team) = mine.filter(|team| !team.account.is_empty()) {
            return &team.account;
        }
        self.view
            .glance()
            .opened()
            .and_then(|o| o.profile.as_deref())
            .unwrap_or("default")
    }

    #[must_use]
    pub(crate) const fn account(&self) -> Option<&Live> {
        self.live.as_ref()
    }

    pub fn say_notice(&mut self, text: impl Into<String>, now: Instant) {
        self.notice = Some((text.into(), now));
    }

    fn print_note(&mut self, text: &str) {
        let lines = wrap(self.look, &[Span::dim(text)], "", "");
        self.printed.extend(lines);
    }

    pub(crate) fn msg(&mut self, msg: Msg, now: Instant) {
        match msg {
            Msg::Event(event) => self.event(*event, now),
            Msg::Delta(delta) => self.view.delta(&delta),
            Msg::Connected(connected) => self.connected = connected,
            Msg::Shown(shown) => {
                let can = shown.get("can").cloned().unwrap_or_default();
                let short = can.pointer("/asks/some").and_then(Value::as_str);
                if self.can.is_null()
                    && let Some(missing) = short
                {
                    let text = format!("Not every question reaches here: {}", clean(missing));
                    self.print_note(&text);
                }
                self.can = can;
                if let Some(waits) = crate::session::talk::queued(&shown) {
                    self.print_note(&waits);
                }
                self.options = shown
                    .get("options")
                    .and_then(|o| serde_json::from_value(o.clone()).ok())
                    .unwrap_or_default();
            }
            Msg::Teams(value) => {
                self.teams = value
                    .get("teams")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Team::read)
                    .collect();
            }
            Msg::Sent { order, result } => self.sent(&order, result, now),
            Msg::Notice(text) => self.say_notice(text, now),
            Msg::Output(pile, bytes) => self.output(&pile, &bytes),
            Msg::Commands(said) => self.offer.commands(&said),
            Msg::Files(like, said) => self.offer.files(&like, &said),
            Msg::Account(live) => self.live = Some(*live),
        }
        self.sync(now);
    }

    fn event(&mut self, event: Event, now: Instant) {
        if event.seq <= self.view.seq() {
            return;
        }
        if let Body::Said { id, by, content } = &event.body
            && matches!(by, Author::Owner { .. })
        {
            self.composer.remember(&say_all(content));
            self.sending.retain(|s| s.order != id.as_str());
        }
        if let Body::Shown { id, asked, .. } = &event.body {
            self.composer.remember(asked);
            self.sending.retain(|s| !id.as_str().ends_with(&s.order));
        }
        if let Body::Answered { ask, .. } = &event.body {
            self.answered.remove(ask);
        }
        let back = matches!(event.body, Body::Rewound { .. }).then_some(event.seq);
        let lines = self.view.take(event, self.look);
        self.printed.extend(lines);
        if let Some(seq) = back
            && std::mem::take(&mut self.rewinding)
        {
            let options = vec![
                ("no".to_owned(), "Keep it so".to_owned()),
                ("yes".to_owned(), "Put back".to_owned()),
            ];
            let panel = picker("Gone back. Undo that?", options, Some("no"));
            self.put_up(Purpose::PutBack(seq), panel, now);
        }
    }

    fn sent(&mut self, order: &str, result: Result<bool, String>, now: Instant) {
        match result {
            Ok(true) => {}
            Ok(false) => self.say_notice("Not taken yet; it waits.", now),
            Err(why) => {
                self.answered.retain(|_, o| o != order);
                self.rewinding = false;
                if let Some(at) = self.sending.iter().position(|s| s.order == order) {
                    let lost = self.sending.remove(at);
                    if self.composer.is_empty() {
                        self.composer.set(&lost.text);
                    }
                }
                let lines = wrap(self.look, &[Span::new(why, inked(Ink::Red))], "! ", "  ");
                self.printed.extend(lines);
            }
        }
    }

    /// The asks that are open: the session's, and its members'.
    fn open_asks(&self) -> Vec<(Ask, bool)> {
        let own = self.view.asks().into_iter().map(|a| (a, false));
        let members = self
            .teams
            .iter()
            .filter(|t| t.root == self.id.as_str() && t.id != self.id.as_str())
            .flat_map(|t| t.asks.iter().cloned().map(|a| (a, true)));
        let mut all: Vec<(Ask, bool)> = Vec::new();
        for (ask, child) in own.chain(members) {
            if !self.answered.contains_key(&ask.id) && all.iter().all(|(a, _)| a.id != ask.id) {
                let child = child || ask.from != self.id;
                all.push((ask, child));
            }
        }
        all
    }

    /// Keep the question on screen in step with what is open.
    fn sync(&mut self, now: Instant) {
        let open = self.open_asks();
        if let Some(panel) = &self.ask
            && !open.iter().any(|(a, _)| a.id == panel.ask.id)
        {
            // The session's own asks say by whom in their event; a member's is only gone.
            if panel.child && !self.answered.contains_key(&panel.ask.id) {
                let text = format!("? {} (answered elsewhere)", panel.ask.title);
                self.print_note(&text);
            }
            self.ask = None;
            self.focused = self.own.is_some();
        }
        if self.ask.is_none()
            && let Some((ask, child)) = open.into_iter().next()
        {
            self.ask = Some(Panel::new(ask, child));
            if self.own.is_none() {
                self.focused = self.composer.is_empty();
                self.appeared = Some(now);
            }
        }
    }

    fn put_up(&mut self, purpose: Purpose, panel: Panel, now: Instant) {
        self.own = Some((purpose, panel));
        self.focused = true;
        self.appeared = Some(now);
    }

    fn drop_own(&mut self) {
        self.own = None;
        self.focused = false;
    }

    fn panel(&self) -> Option<&Panel> {
        self.own.as_ref().map(|(_, p)| p).or(self.ask.as_ref())
    }

    fn panel_mut(&mut self) -> Option<&mut Panel> {
        match &mut self.own {
            Some((_, panel)) => Some(panel),
            None => self.ask.as_mut(),
        }
    }

    fn focus(&self) -> Focus {
        if self.focused && self.panel().is_some() {
            Focus::Question
        } else if self.view.working() {
            Focus::Running
        } else {
            Focus::Writing
        }
    }

    fn order(to: &SessionId, what: &What) -> (String, Out) {
        let id = OrderId::fresh();
        let mut order = serde_json::to_value(what).unwrap_or_default();
        if let Some(fields) = order.as_object_mut() {
            fields.insert("id".to_owned(), json!(id));
            fields.insert("at".to_owned(), json!(AT));
        }
        (
            id.0,
            Out::Order {
                to: to.clone(),
                order,
            },
        )
    }

    fn own_order(&self, what: &What) -> Out {
        Self::order(&self.id, what).1
    }

    pub fn input(&mut self, input: Input, now: Instant) -> Vec<Out> {
        let out = match input {
            Input::Menu => vec![Out::Menu],
            Input::Suspend => vec![Out::Suspend],
            Input::Paste(text) => {
                self.paste(&text);
                Vec::new()
            }
            Input::Key(keypress) => self.key(&keypress, now),
        };
        self.sync(now);
        out
    }

    fn paste(&mut self, text: &str) {
        let focused = self.focused;
        match self.panel_mut() {
            Some(panel) if focused && panel.is_typing() => panel.paste(text),
            _ => {
                self.focused = false;
                self.composer.insert(text);
            }
        }
    }

    fn key(&mut self, keypress: &Keypress, now: Instant) -> Vec<Out> {
        if self.focus() != Focus::Question {
            match self.offer.key(keypress.key, self.composer.text()) {
                Did::Nothing => {}
                Did::Moved => return Vec::new(),
                Did::Put(draft, cursor) => {
                    self.composer.set(&draft);
                    self.composer.line.cursor = cursor;
                    return self.named().into_iter().collect();
                }
            }
        }
        self.offer.close();
        self.decided(keypress, now)
    }

    /// What is to be asked for about the name that is being typed.
    fn named(&mut self) -> Option<Out> {
        let cursor = self.composer.line.cursor;
        self.offer.typed(self.composer.text(), cursor)
    }

    fn decided(&mut self, keypress: &Keypress, now: Instant) -> Vec<Out> {
        let at = Moment {
            focus: self.focus(),
            draft_empty: self.composer.is_empty(),
            asked: self.panel().is_some(),
        };
        match self.table.decide(keypress.key, at, now) {
            Do::Send => self.send(now),
            Do::Stop => self.stop(now),
            Do::StopDeny => self.stop_and_deny(now),
            Do::Leave => vec![Out::Leave],
            Do::Question => self.question_key(keypress, now),
            Do::Edit => {
                self.composer.edit(keypress);
                self.named().into_iter().collect()
            }
            other => {
                self.moves(other);
                Vec::new()
            }
        }
    }

    /// What a key does on the screen alone.
    fn moves(&mut self, does: Do) {
        match does {
            Do::NewLine => self.composer.insert("\n"),
            Do::Up => self.composer.up(),
            Do::Down => self.composer.down(),
            Do::ClearDraft => self.composer.clear(),
            Do::ToQuestion => {
                self.focused = true;
                self.appeared = None;
            }
            Do::ToComposer if self.own.is_some() => self.drop_own(),
            Do::ToComposer => self.focused = false,
            _ => {}
        }
    }

    fn stop(&mut self, now: Instant) -> Vec<Out> {
        // With the daemon away no event can say the turn ended: a second stop leaves.
        let twice = self
            .stopped_at
            .is_some_and(|at| now.duration_since(at) < TWICE);
        if twice && !self.connected {
            return vec![Out::Leave];
        }
        self.stopped_at = Some(now);
        vec![self.own_order(&What::Stop)]
    }

    fn stop_and_deny(&mut self, now: Instant) -> Vec<Out> {
        if self.own.is_some() {
            self.drop_own();
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(panel) = &self.ask
            && matches!(panel.ask.want, Want::Permit { .. })
        {
            out.extend(self.answer(ask::deny(""), now));
        }
        self.focused = false;
        out.extend(self.stop(now));
        out
    }

    fn question_key(&mut self, keypress: &Keypress, now: Instant) -> Vec<Out> {
        let chooses = keypress.key.name.is_enter() || keypress.key.name.is_number();
        let early = self
            .appeared
            .is_some_and(|at| now.duration_since(at) < SETTLE);
        if chooses && early {
            return Vec::new();
        }
        let Some(panel) = self.panel_mut() else {
            return Vec::new();
        };
        match panel.key(keypress) {
            Pressed::Answer(value) => self.answer(value, now),
            // Words typed at a choice are meant for the session.
            Pressed::Pass => {
                if self.own.is_some() {
                    self.drop_own();
                }
                self.focused = false;
                if keypress.key.name != Name::Tab {
                    self.composer.edit(keypress);
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// The panel's answer: an order for a session's ask, an action for one of the screen's own.
    fn answer(&mut self, value: Value, now: Instant) -> Vec<Out> {
        if let Some((purpose, _)) = self.own.take() {
            self.focused = false;
            return self.chosen(purpose, &value, now);
        }
        let Some(panel) = self.ask.take() else {
            return Vec::new();
        };
        self.focused = false;
        let said = panel
            .child
            .then(|| words(&panel.ask, &panel.ask.loggable(&value)));
        let what = What::Answer {
            ask: panel.ask.id.clone(),
            value,
        };
        let to = if panel.child {
            panel.ask.from.clone()
        } else {
            self.id.clone()
        };
        if let Some(said) = said {
            let text = format!("? {}: {said} (you)", panel.ask.title);
            self.print_note(&text);
        }
        let (order, out) = Self::order(&to, &what);
        self.answered.insert(panel.ask.id, order);
        vec![out]
    }

    fn chosen(&mut self, purpose: Purpose, value: &Value, now: Instant) -> Vec<Out> {
        let picked = value.get("v").and_then(Value::as_str).unwrap_or_default();
        match purpose {
            Purpose::Resume => vec![Out::Switch(SessionId::from(picked))],
            Purpose::Rewind => {
                if let Ok(seq) = picked.parse() {
                    self.confirm_rewind(seq, now);
                }
                Vec::new()
            }
            Purpose::Confirm(seq) if picked == "yes" => {
                self.rewinding = true;
                vec![self.own_order(&What::Rewind { to: seq })]
            }
            Purpose::PutBack(seq) if picked == "yes" => {
                vec![self.own_order(&What::Rewind { to: seq })]
            }
            Purpose::Confirm(_) | Purpose::PutBack(_) => Vec::new(),
            Purpose::Settings => {
                // Only what is new: a change makes the next request read everything again.
                let was = self.view.chosen().told_in(self.options.clone());
                let same = |key: &str, value: &Value| {
                    was.iter()
                        .any(|f| f.key == key && f.now.as_ref() == Some(value))
                };
                let values: BTreeMap<String, Value> = value
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(key, value)| !same(key, value))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                if values.is_empty() {
                    return Vec::new();
                }
                vec![self.own_order(&What::Set { values })]
            }
        }
    }

    fn confirm_rewind(&mut self, seq: u64, now: Instant) {
        let files = self.view.back_to(seq);
        if self.can.get("rewind").and_then(Value::as_str) != Some("talk_and_files") {
            self.print_note("Files stay as they are; only the conversation goes back.");
        } else if files.is_empty() {
            self.print_note("No files changed since then.");
        } else {
            self.print_note("These files go back:");
            for file in files {
                let text = format!("  {} +{} -{}", file.path, file.added, file.removed);
                self.print_note(&text);
            }
            self.print_note("A file that somebody else changed since stays, and is named.");
        }
        let options = vec![
            ("no".to_owned(), "Keep it as it is".to_owned()),
            ("yes".to_owned(), "Go back".to_owned()),
        ];
        let panel = picker("Go back to before that prompt?", options, Some("no"));
        self.put_up(Purpose::Confirm(seq), panel, now);
    }

    fn send(&mut self, now: Instant) -> Vec<Out> {
        let text = self.composer.text().trim_end().to_owned();
        if text.trim().is_empty() {
            return Vec::new();
        }
        if text.starts_with('/')
            && !text.contains('\n')
            && let Some(out) = self.command(&text, now)
        {
            self.composer.remember(&text);
            self.composer.clear();
            return out;
        }
        self.composer.clear();
        let runs = self.can.get("runs") == Some(&Value::Bool(true));
        if let Some(command) = text.strip_prefix('!').filter(|_| runs) {
            return vec![self.run(command.trim())];
        }
        vec![self.say(&text)]
    }

    fn say(&mut self, text: &str) -> Out {
        let content = vec![Block::text(text)];
        self.sends(text, &What::Say { content })
    }

    /// A command of the person's own.
    fn run(&mut self, command: &str) -> Out {
        let what = What::Run {
            command: command.to_owned(),
        };
        self.sends(&format!("! {command}"), &what)
    }

    /// Order something, and show `text` until the log does.
    fn sends(&mut self, text: &str, what: &What) -> Out {
        self.composer.remember(text);
        let (order, out) = Self::order(&self.id, what);
        self.sending.push(Sending {
            order,
            text: text.to_owned(),
        });
        out
    }

    fn output(&mut self, pile: &PileId, bytes: &[u8]) {
        self.print_note(&format!("output #{pile}"));
        let text = clean(&String::from_utf8_lossy(bytes));
        self.printed.extend(text.lines().map(str::to_owned));
        if bytes.len() >= OUTPUT_MAX {
            self.print_note("It goes on; this is its beginning.");
        }
    }

    /// A line typed in plain mode.
    pub fn line(&mut self, text: &str, now: Instant) -> Vec<Out> {
        let out = match text.trim() {
            "/quit" => vec![Out::Leave],
            "/stop" => vec![self.own_order(&What::Stop)],
            trimmed => {
                let pressed = self.panel_mut().map(|p| p.answer_line(trimmed));
                match pressed {
                    Some(Pressed::Answer(value)) => self.answer(value, now),
                    Some(Pressed::Redraw | Pressed::Nothing) => Vec::new(),
                    Some(Pressed::Pass) | None => {
                        self.composer.set(trimmed);
                        self.send(now)
                    }
                }
            }
        };
        self.sync(now);
        out
    }

    /// The open question as lines, for plain mode.
    #[must_use]
    pub fn question(&self) -> Vec<String> {
        self.panel()
            .map(|p| p.rows(self.look, true, 1).0)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests;
