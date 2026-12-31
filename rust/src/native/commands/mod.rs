//! What a person calls up as `/name`. The session's worker answers most of these itself, with
//! [`Body::Shown`], which no model reads: so they cost nothing, work while a turn is running, and
//! are the same from every surface and from every machine. The names are those of Claude Code;
//! beside them stand those that other harnesses have shown to be of use.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::json;
use tokio::task::JoinSet;

use self::table::{Does, ELSEWHERE, Report, Row, find, split};
use super::boot::Places;
use super::drive::Asker;
use super::goal;
use super::tools::Cx;
use super::tools::more::prompts_of;
use super::window::Window;
use crate::model::env::Env;
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Event};
use crate::session::ids::{ItemId, OrderId};
use crate::session::journal::Journal;
use crate::session::log::LogError;
use crate::session::order::{Order, Refused, What};
use crate::session::reading::{TITLE, live};

mod aside;
mod diff;
mod export;
mod folders;
mod fork;
mod mcp;
mod memory;
mod plugins;
mod reports;
mod runs;
mod settings;
mod table;
#[cfg(test)]
mod tests;
mod waits;

pub use self::aside::WHY as ASIDE;
pub use self::runs::{is_told, untold};
pub use self::table::listed;

/// What an answer consists of, or why there is none.
type Shown = Result<Vec<Block>, String>;

/// What a command is answered from.
#[derive(Clone)]
pub struct At {
    pub cx: Cx,
    pub asker: Asker,
    pub env: Env,
}

impl At {
    fn events(&self) -> Result<Vec<Event>, String> {
        self.cx.journal.events().map_err(|error| error.to_string())
    }

    fn places(&self) -> Places {
        self.cx.gate.laws().places.clone()
    }

    /// The conversation that `events` make, as a model is given it.
    fn window(&self, events: &[&Event]) -> Result<Window, String> {
        let mut window = Window::new(self.cx.piles.clone());
        let taken = events.iter().try_for_each(|event| window.take(event));
        taken.map_err(|error| error.to_string())?;
        let is_open = window.is_open();
        is_open
            .then_some(window)
            .ok_or_else(|| "Nothing has been said to a model here yet.".to_owned())
    }

    fn show(&self, line: &Line, answer: Shown) {
        let shown = Body::Shown {
            id: line.id.clone(),
            asked: line.asked.clone(),
            blocks: answer.unwrap_or_else(|why| vec![Block::text(why)]),
        };
        if let Err(error) = self.cx.journal.append(shown) {
            tracing::error!(%error, "the answer to a command is lost");
        }
    }

    fn say(&self, line: &Line, text: impl Into<String>) {
        self.show(line, Ok(vec![Block::text(text.into())]));
    }
}

/// A line that calls something up.
#[derive(Debug, Clone)]
struct Line {
    id: ItemId,
    asked: String,
    name: String,
    rest: String,
}

impl Line {
    /// `None` for what is said to the model: also what another session says, and a child's words.
    fn of(order: &Order, journal: &Journal) -> Option<Self> {
        let What::Say { content } = &order.what else {
            return None;
        };
        let is_theirs = matches!(order.by, Author::Owner { .. });
        let is_plain = content.iter().all(|b| matches!(b, Block::Text { .. }));
        let is_child = journal.opened().parent.is_some();
        if !is_theirs || !is_plain || is_child || journal.is_closed() {
            return None;
        }
        let asked = say_all(content);
        let (name, rest) = split(&asked)?;
        Some(Self {
            id: ItemId(order.id.0.clone()),
            asked: asked.trim().to_owned(),
            name: name.to_owned(),
            rest: rest.to_owned(),
        })
    }
}

/// What is left for the session to do about a command.
#[derive(Debug, Clone, PartialEq)]
pub enum Left {
    Nothing,
    /// Carry this out, as if a surface had asked for it.
    Order(Box<What>),
    /// It is a prompt like any other.
    Prompt,
}

/// Those whose answer is still to come.
type Open = Arc<Mutex<BTreeSet<ItemId>>>;

pub struct Commands {
    at: At,
    open: Open,
    /// Ended with the session.
    asides: JoinSet<()>,
}

impl Commands {
    #[must_use]
    pub fn new(at: At) -> Self {
        Self {
            at,
            open: Arc::default(),
            asides: JoinSet::new(),
        }
    }

    /// Whether an answer is still to come.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        !locked(&self.open).is_empty()
    }

    /// Answer `order` if it calls something up.
    pub async fn take(&mut self, order: &Order) -> Result<Left, Refused> {
        if let What::Run { command } = &order.what {
            return match order.by {
                Author::Session { .. } => self.led(order, command).await.map_err(unwritten),
                _ => Ok(self.runs(order, command)),
            };
        }
        let Some(line) = Line::of(order, &self.at.cx.journal) else {
            return Ok(Left::Prompt);
        };
        if is_a_skill(&self.at, &line.name) {
            return Ok(Left::Prompt);
        }
        if self.has_had(&line) {
            return Ok(Left::Nothing);
        }
        match find(&line.name) {
            Some(row) => self.answer(&line, row).await.map_err(unwritten),
            None => Ok(unknown(&self.at, &line)),
        }
    }

    /// The person has said `id`, which the model reads with its next request.
    pub fn hears(&mut self, id: &OrderId) {
        let (at, id) = (self.at.clone(), ItemId(id.0.clone()));
        while self.asides.try_join_next().is_some() {}
        self.asides.spawn(waits::answers(at, id));
    }

    async fn answer(&mut self, line: &Line, row: &Row) -> Result<Left, LogError> {
        let (at, rest) = (self.at.clone(), line.rest.clone());
        match row.does {
            Does::There(how) => at.say(line, how),
            Does::Show(report) => self.show_later(line, report),
            Does::Used => self.ask_later(line, async move { reports::usage(&at).await }),
            Does::Things(things) => {
                let line = line.clone();
                self.ask_later(&line.clone(), async move { things.does(&at, &line).await });
            }
            Does::Aside => self.ask_later(line, async move { aside::ask(&at, &rest).await }),
            Does::Recap => self.ask_later(line, async move { aside::ask(&at, aside::RECAP).await }),
            Does::Rename => rename(&at, line)?,
            Does::Compact => {
                at.say(line, "The conversation is being folded up.");
                return Ok(Left::Order(Box::new(What::Compact { keep: rest })));
            }
            Does::Set(key) => return settings::set(&at, line, key).await,
            Does::Goal => return set_goal(&at, line).await,
        }
        Ok(Left::Nothing)
    }

    /// Run what the person typed, beside whatever goes on.
    fn runs(&mut self, order: &Order, command: &str) -> Left {
        let line = Line {
            id: runs::shown_as(order),
            asked: format!("{}{command}", runs::SHELL),
            name: String::new(),
            rest: command.to_owned(),
        };
        if !self.has_had(&line) && !line.rest.trim().is_empty() {
            let at = self.at.clone();
            self.do_later(&line.clone(), async move { runs::run(&at, &line).await });
        }
        Left::Nothing
    }

    /// Whether `line` is answered, or about to be.
    fn has_had(&self, line: &Line) -> bool {
        self.at.cx.journal.knows(&line.id.0) || locked(&self.open).contains(&line.id)
    }

    /// Do what the session's lead wants done here: what can be called up, or a shell command. It
    /// costs no request.
    async fn led(&mut self, order: &Order, command: &str) -> Result<Left, LogError> {
        let (line, row) = runs::led_by(order, command);
        if self.has_had(&line) {
            return Ok(Left::Nothing);
        }
        let Some(row) = row else {
            let at = self.at.clone();
            self.ask_later(&line.clone(), async move { runs::judged(&at, &line).await });
            return Ok(Left::Nothing);
        };
        if let Some(why) = row.does.not_for_a_lead() {
            self.at.say(&line, why);
            return Ok(Left::Nothing);
        }
        self.answer(&line, row).await
    }

    /// The orders of the session do not wait for a report.
    fn show_later(&self, line: &Line, report: Report) {
        let (at, line, open) = (self.at.clone(), line.clone(), Arc::clone(&self.open));
        locked(&open).insert(line.id.clone());
        tokio::spawn(async move {
            at.cx.gate.laws().fence.ready().await;
            let (on, rest) = (at.clone(), line.rest.clone());
            let made = crate::model::pool::begin(move || report(&on, &rest)).await;
            let broke = |_| Err("This could not be put together; the log says why.".to_owned());
            at.show(&line, made.unwrap_or_else(broke));
            locked(&open).remove(&line.id);
        });
    }

    /// Nor for somebody else's answer.
    fn ask_later(&mut self, line: &Line, answer: impl Future<Output = Shown> + Send + 'static) {
        let (at, of) = (self.at.clone(), line.clone());
        self.do_later(line, async move { at.show(&of, answer.await) });
    }

    /// Nor for anything else that `line` wants done.
    fn do_later(&mut self, line: &Line, what: impl Future<Output = ()> + Send + 'static) {
        let (id, open) = (line.id.clone(), Arc::clone(&self.open));
        locked(&open).insert(id.clone());
        while self.asides.try_join_next().is_some() {}
        self.asides.spawn(async move {
            what.await;
            locked(&open).remove(&id);
        });
    }
}

fn is_a_skill(at: &At, name: &str) -> bool {
    at.cx
        .more
        .skills
        .get()
        .iter()
        .any(|skill| skill.name == name)
}

fn unknown(at: &At, line: &Line) -> Left {
    let name = &line.name;
    let prompts = prompts_of(at.cx.more.cards());
    if prompts.iter().any(|(known, _)| known == name) {
        return Left::Prompt;
    }
    let elsewhere = ELSEWHERE.iter().find(|(other, _)| other == name);
    // A path that somebody talks about.
    if elsewhere.is_none() && Path::new("/").join(name).exists() {
        return Left::Prompt;
    }
    let none = || format!("There is nothing called /{name} here. /help lists what there is.");
    at.say(line, elsewhere.map_or_else(none, |(_, how)| (*how).into()));
    Left::Nothing
}

fn rename(at: &At, line: &Line) -> Result<(), LogError> {
    let name = &line.rest;
    if name.is_empty() {
        at.say(line, "Say the name: /rename <name>");
        return Ok(());
    }
    let values = BTreeMap::from([(TITLE.to_owned(), json!(name))]);
    at.cx.journal.append(Body::Set { values })?;
    at.say(line, format!("This session is called {name} now."));
    Ok(())
}

async fn set_goal(at: &At, line: &Line) -> Result<Left, LogError> {
    let journal = &at.cx.journal;
    let events = journal.history().await?;
    let said = goal::said(&line.rest, &live(&events));
    let (body, text) = match said {
        goal::Said::Show(text) => (None, Some(text)),
        goal::Said::End(body, text) => (Some(body), Some(text)),
        goal::Said::Begin(body) => (Some(body), None),
    };
    if let Some(body) = body {
        journal.append(body)?;
    }
    // What the goal is, is what the model works on next.
    Ok(text.map_or(Left::Prompt, |text| {
        at.say(line, text);
        Left::Nothing
    }))
}

fn locked(open: &Mutex<BTreeSet<ItemId>>) -> std::sync::MutexGuard<'_, BTreeSet<ItemId>> {
    open.lock().unwrap_or_else(PoisonError::into_inner)
}

#[expect(clippy::needless_pass_by_value, reason = "for `map_err`")]
fn unwritten(error: LogError) -> Refused {
    Refused::Invalid(error.to_string())
}
