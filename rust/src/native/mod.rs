//! Native: the harness made here. The loop, its tools and what the model is told; the model
//! itself is reached through the daemon's router, whichever account that chooses.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::Notify;

use crate::harness::plan;
use crate::harness::{
    Asks, Can, Command, GateBy, Harness, Models, Place, Ready, Rewind, Running, Start, Steer,
};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::ask::{Ask, Field};
use crate::session::block::Block;
use crate::session::container::wire;
use crate::session::event::{Author, Body, Event, Fault, Later, RunEnd, TurnEnd};
use crate::session::ids::{CallId, OrderId, PileId};
use crate::session::journal::Journal;
use crate::session::log::LogError;
use crate::session::options::{self, Chosen, MODE};
use crate::session::order::{Order, Refused, What};
use crate::session::reading::{State, live, read};

pub mod boot;
pub mod cancel;
pub mod clean;
pub mod command;
pub mod commands;
pub mod compact;
pub mod drive;
pub mod facts;
pub mod fence;
pub mod files;
pub mod gate;
pub mod goal;
pub mod heavy;
pub mod house;
pub mod keep;
pub mod mcp;
pub mod model;
pub mod opinion;
pub mod prompt;
pub mod shell_env;
pub mod team;
pub mod tools;
pub mod turn;
pub mod undo;
pub mod wake;
pub mod window;
pub mod z;

use boot::Boot;
use boot::settings::Settings;
use cancel::Cancel;
use commands::{Commands, Left};
use drive::{Asker, Drive};
use gate::mode::Mode;
use gate::{Gate, hooks};
use opinion::{Past, builtin, gates};
use serde_json::{Value, json};
use team::{Brief, Team};
use tools::more::Shelf;
use tools::shell::{Jobs, Keeper};
use tools::web::Net;

/// What every session is told first.
pub const SYSTEM: &str = include_str!("../../assets/prompt/system.md");

/// Starts in a row that ended inside a command before the turn is given up.
const CRASHES: usize = 3;

/// The most that is said of a command where they are listed.
const ABOUT_MAX: usize = 200;

pub struct Native;

impl Harness for Native {
    fn id(&self) -> &'static str {
        "native"
    }

    fn ready(&self, _: Place, _: &Env) -> Result<Ready, Fault> {
        Ok(Ready {
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            account: None,
        })
    }

    fn can(&self, _: Place) -> Can {
        Can {
            steer: Steer::AtNextTool,
            rewind: Rewind::TalkAndFiles,
            asks: Asks::All,
            compact: true,
            images: true,
            wakes: true,
            commands: true,
            gate: GateBy::Us,
        }
    }

    fn options(&self, _: Place) -> Vec<Field> {
        options::fields()
    }

    fn commands(&self, cwd: &Path, home: &Home, env: &Env) -> Vec<Command> {
        let places = boot::Places::of(cwd, home, env);
        let settings = Settings::read(&places).unwrap_or_default();
        let plugins = boot::skills::plugins(&places, &settings);
        let skills = boot::skills::read(&places, &plugins);
        let taken = skills.iter().map(|skill| skill.name.clone()).collect();
        let ours = commands::listed(&taken).map(|[name, about, takes]| Command {
            name: name.to_owned(),
            about: about.to_owned(),
            takes: takes.to_owned(),
        });
        let theirs = skills.iter().map(|skill| Command {
            about: boot::skills::first_sentence(&skill.about, ABOUT_MAX),
            name: skill.name.clone(),
            takes: String::new(),
        });
        ours.chain(theirs).collect()
    }

    fn open(&self, start: Start) -> Result<Box<dyn Running>, Fault> {
        let keeper = Keeper::Program(start.program.clone());
        begin(start, keeper)
    }
}

#[expect(clippy::needless_pass_by_value, reason = "for `map_err`")]
fn fault(error: LogError) -> Fault {
    Fault::new(error.to_string())
}

/// The way to Anthropic's own program, which makes the model calls on a Claude plan.
fn reach(start: &Start, env: &Arc<tools::shell::ShellEnv>) -> Option<plan::Reach> {
    let opened = start.journal.opened();
    let home = start.journal.home().clone();
    if opened.image.is_some() {
        return wire::outside().map(|wire| plan::Reach::Outside(wire, home));
    }
    Some(plan::Reach::Here(plan::Place {
        cdeck: start.program.clone(),
        env: Arc::clone(env),
        cwd: opened.cwd.clone(),
        folder: home.sessions().join(&opened.id.0),
        id: opened.id.clone(),
        home,
    }))
}

/// The session as hooks are told of it.
fn who(opened: &crate::session::event::Opened, brief: Option<&Brief>) -> hooks::Who {
    hooks::Who {
        id: opened.id.0.clone(),
        parent: opened.parent.as_ref().map(|parent| hooks::Parent {
            id: parent.0.clone(),
            role: brief.map_or(team::PLAIN, Brief::kind).to_owned(),
        }),
    }
}

/// Read what a session starts from, and make what its tools need.
pub(crate) fn prepare(start: &Start, keeper: Keeper) -> Result<(Boot, Asker, tools::Cx), Fault> {
    let opened = start.journal.opened();
    if !opened.cwd.is_dir() {
        return Err(Fault::new(format!(
            "The folder {} is not there.",
            opened.cwd.display()
        )));
    }
    let places = boot::Places::of(&opened.cwd, start.journal.home(), &start.env);
    let unpacked = builtin::install(&places.home);
    let mut boot = Boot::read(places, &start.env)?;
    boot.notes.extend(unpacked.err());
    let env = shell_env::find(&start.env, opened.terminal_path(), boot.settings.env());
    let events = start.journal.events().map_err(fault)?;
    let brief = Brief::of(&events);
    let models = Models {
        agent: brief.as_ref().map(|brief| brief.kind().to_owned()),
        ..start.models.clone()
    };
    let asker = Asker::new(model::Model::new(models.clone()), reach(start, &env));
    let gate = Arc::new(Gate::new(
        gate::Parts {
            home: start.journal.home().clone(),
            env: start.env.clone(),
            program: start.program.clone(),
            headless: start.place == Place::Headless,
            contained: opened.image.is_some(),
            who: who(opened, brief.as_ref()),
            shell_env: Arc::clone(&env),
            asker: Some(asker.clone()),
            events: &events,
        },
        &boot,
    ));
    let more = Shelf::new(
        boot.servers.clone(),
        boot.skills.clone(),
        &start.journal.home().root().join("cache").join("mcp"),
        keeper.clone(),
        Arc::clone(&env),
        boot.places.root.clone(),
    );
    more.set_roles(boot.roles.clone());
    let cx = tools::Cx {
        cwd: opened.cwd.clone(),
        piles: start.journal.piles().clone(),
        cancel: Cancel::default(),
        journal: Arc::clone(&start.journal),
        jobs: Arc::new(Jobs::new(keeper, env)),
        past: Arc::new(Past::new(&start.env)),
        files: Arc::default(),
        undo: Arc::default(),
        more: Arc::new(more),
        net: Arc::new(Net::new(models)),
        gate,
        team: Arc::new(Team::new(start.models.clone())),
        cleared: tools::Cleared::default(),
    };
    // A child leaves this question to the session that started it.
    if opened.parent.is_none()
        && let Some(ask) = gate::trust::question(&boot, &opened.id)
        && !start.journal.knows(&ask.id.0)
    {
        start.journal.append(Body::Asked(ask)).map_err(fault)?;
    }
    for note in boot.notes.iter().chain(&cx.gate.laws().hooks.notes) {
        let told = facts::tell("boot", serde_json::Value::Null, note.clone(), None);
        start.journal.append(told).map_err(fault)?;
    }
    // The log is not held meanwhile: a session that has ended is somebody else's to open.
    let (gate, journal) = (Arc::clone(&cx.gate), Arc::downgrade(&start.journal));
    std::thread::spawn(move || {
        if let Some(note) = gate.laws().hooks.guards_off()
            && let Some(journal) = journal.upgrade()
        {
            let _ = journal.append(facts::tell("boot", serde_json::Value::Null, note, None));
        }
    });
    Ok((boot, asker, cx))
}

/// Where scripts reach the tools, unless it cannot be made.
fn door(start: &Start, cx: &tools::Cx, cancel: &Arc<Mutex<Cancel>>) -> Option<z::Door> {
    let folder = start.journal.home().sessions();
    let folder = folder.join(&start.journal.opened().id.0);
    let door = z::Door::open(cx.clone(), Arc::clone(cancel), &start.program, &folder);
    door.inspect(|door| cx.jobs.give(door.vars()))
        .inspect_err(|error| tracing::warn!(%error, "scripts cannot call the tools"))
        .ok()
}

/// Start a session's loop; `keeper` is the parent of what it runs.
fn begin(start: Start, keeper: Keeper) -> Result<Box<dyn Running>, Fault> {
    let cut = team::cut_short(&start.journal).map_err(fault)?;
    let (gave_up, mut open) = recover(&start.journal).map_err(fault)?;
    let (boot, asker, cx) = prepare(&start, keeper)?;
    cx.team.dismiss(&start.journal, cut);
    let wake = Arc::new(Notify::new());
    cx.jobs.on_end({
        let wake = Arc::clone(&wake);
        move || wake.notify_one()
    });
    let wished = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(Mutex::new(Cancel::default()));
    let door = door(&start, &cx, &cancel);
    let mut inner = turn::Loop::new(turn::Parts {
        journal: Arc::clone(&start.journal),
        live: start.live,
        drive: Drive::new(asker.clone()),
        chosen: read::<Chosen>(&start.journal.events().map_err(fault)?),
        cx: cx.clone(),
        boot,
        env: start.env.clone(),
        wished: Arc::clone(&wished),
        wake: Arc::clone(&wake),
    })
    .map_err(fault)?;
    if !gave_up {
        wake.notify_one();
    }
    let task = tokio::spawn({
        let (journal, wake, cancel, wished) = (
            start.journal,
            Arc::clone(&wake),
            Arc::clone(&cancel),
            Arc::clone(&wished),
        );
        let mut wakes = wake::Wakes::new(cx.clone());
        async move {
            loop {
                tokio::select! {
                    () = wake.notified() => {}
                    () = wakes.due() => {}
                }
                if let Err(error) = work(
                    &mut inner, &mut open, &mut wakes, &journal, &cancel, &wished,
                )
                .await
                {
                    // The log cannot be written or read: nothing may go on without it.
                    tracing::error!(%error, "the session stops");
                    return;
                }
            }
        }
    });
    let commands = Commands::new(commands::At {
        cx: cx.clone(),
        asker,
        env: start.env,
    });
    Ok(Box::new(AtWork {
        wake,
        cancel,
        wished,
        cx,
        commands,
        task,
        _door: door,
    }))
}

/// Do whatever there is to do now. `open` is the question that the worker before this one stood
/// still for.
async fn work(
    inner: &mut turn::Loop,
    open: &mut Option<(CallId, Ask)>,
    wakes: &mut wake::Wakes,
    journal: &Journal,
    cancel: &Mutex<Cancel>,
    wished: &AtomicBool,
) -> Result<(), LogError> {
    let mut was_stopped = false;
    loop {
        // A stop may have come since the work was asked for, and counts.
        let now = {
            let mut at = cancel.lock().unwrap_or_else(PoisonError::into_inner);
            if was_stopped {
                *at = Cancel::default();
            }
            at.clone()
        };
        if let Some((call, ask)) = open.take() {
            tools::ask::wait_on(call, ask, journal, &now).await?;
        }
        if !journal.unanswered().is_empty() {
            inner.turn(&now).await?;
        } else if wished.load(Ordering::SeqCst) {
            inner.compact(&now).await?;
        } else if !inner.hear_of_jobs()? && !wakes.say().await? {
            return Ok(());
        }
        was_stopped = now.is_cancelled();
    }
}

/// Settle what a worker that ended in the middle left open. Whether the turn was given up: a
/// command that ends its worker each time would otherwise do so for ever. And the question that it
/// stood still for: that one stays open, and the call that asked it gets the answer.
fn recover(journal: &Journal) -> Result<(bool, Option<(CallId, Ask)>), LogError> {
    let open = tools::ask::left_open(journal, &live(&journal.events()?));
    // Whoever waited for any other answer is gone.
    journal.void_all_but(open.as_ref().map(|(_, ask)| &ask.id))?;
    if journal.is_folding() {
        journal.append(Body::Folding { off: true })?;
    }
    for pile in in_background(&live(&journal.events()?)) {
        let text = format!(
            "The background command #{pile} was ended together with the session, before it was done. What it had printed is kept."
        );
        journal.append(facts::tell(
            &facts::job(&pile),
            serde_json::Value::Bool(true),
            text,
            None,
        ))?;
    }
    let mut lost = journal.running();
    lost.retain(|call| open.as_ref().is_none_or(|(waits, _)| waits != call));
    if lost.is_empty() {
        return Ok((false, open));
    }
    for call in lost {
        journal.append(Body::Ran {
            call,
            how: RunEnd::Unknown,
            shown: vec![Block::text("Interrupted.")],
            full: None,
            touched: vec![],
        })?;
    }
    let ends: Vec<bool> = crate::session::log::read(journal.home(), &journal.opened().id, 0)?
        .into_iter()
        .filter_map(|event| match event.body {
            Body::Ran { how, .. } => Some(how == RunEnd::Unknown),
            Body::Ended { .. } => Some(false),
            _ => None,
        })
        .collect();
    let in_a_row = ends.iter().rev().take_while(|lost| **lost).count();
    if in_a_row < CRASHES || open.is_some() {
        return Ok((false, open));
    }
    let how = TurnEnd::Failed(
        Fault::new("The session ended three times in the middle of a command.")
            .with_next("Look at what that command does before you go on."),
    );
    journal.end(None, how.clone())?;
    wake::settle(journal, &how, true)?;
    Ok((true, None))
}

/// The background commands whose end the model has not been told.
fn in_background(events: &[&Event]) -> Vec<PileId> {
    let mut running: Vec<PileId> = Vec::new();
    for event in events {
        match &event.body {
            Body::Ran { shown, .. } => {
                for block in shown {
                    if let Block::Output { pile, exit, .. } = block {
                        running.retain(|p| p != pile);
                        if exit.is_none() {
                            running.push(pile.clone());
                        }
                    }
                }
            }
            Body::Told { key, .. } => running.retain(|pile| *key != facts::job(pile)),
            _ => {}
        }
    }
    running
}

struct AtWork {
    wake: Arc<Notify>,
    cancel: Arc<Mutex<Cancel>>,
    wished: Arc<AtomicBool>,
    cx: tools::Cx,
    commands: Commands,
    task: tokio::task::JoinHandle<()>,
    /// Open as long as the session is at work.
    _door: Option<z::Door>,
}

impl AtWork {
    fn stop(&self) {
        self.cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cancel();
    }

    /// Stop the children at work, and wait for none.
    fn leave_children(&self, why: &str) -> Result<(), Refused> {
        let journal = &self.cx.journal;
        let at_work = journal.children_at_work();
        for child in &at_work {
            let off = team::call_off(journal, child, why);
            off.map_err(|error| Refused::Invalid(error.to_string()))?;
        }
        self.cx.team.dismiss(journal, at_work);
        Ok(())
    }

    /// Go back to before event `to`: a prompt of the person's, or an earlier going back.
    fn rewind(&self, to: u64) -> Result<(), Refused> {
        let invalid = |error: LogError| Refused::Invalid(error.to_string());
        let journal = &self.cx.journal;
        if !journal.unanswered().is_empty() || self.wished.load(Ordering::SeqCst) {
            return Err(Refused::Invalid(
                "the session is at work: stop it first".to_owned(),
            ));
        }
        let events = journal.events().map_err(invalid)?;
        let is_there = live(&events).iter().any(|event| {
            event.seq == to
                && matches!(
                    event.body,
                    Body::Said {
                        by: Author::Owner { .. },
                        ..
                    } | Body::Rewound { .. }
                )
        });
        if !is_there {
            return Err(Refused::Invalid(format!(
                "event {to} is no prompt that this conversation still has"
            )));
        }
        let after = events.partition_point(|event| event.seq < to);
        let taken_back = events.get(after..).unwrap_or_default();
        let at_work = journal.children_at_work();
        // What its children did in that stretch is part of it.
        let theirs = team::logs_since(journal, taken_back);
        let mut changes: Vec<_> = undo::changes(taken_back, &self.cx.piles).collect();
        for (log, piles) in &theirs.logs {
            changes.extend(undo::changes(log, piles));
        }
        let mut back = undo::back(changes, &self.cx.cwd, &self.cx.piles);
        back.left.extend(theirs.unread);
        let text = if back.left.is_empty() {
            String::new()
        } else {
            format!(
                "The user went back to this point of the conversation. These files could not be put back: {}.",
                back.left.join("; ")
            )
        };
        journal
            .append(Body::Rewound {
                to,
                touched: back.touched,
                left: back.left,
            })
            .map_err(invalid)?;
        if !text.is_empty() {
            let told = facts::tell("rewind", serde_json::Value::Null, text, None);
            journal.append(told).map_err(invalid)?;
        }
        let still = journal.children_at_work();
        let (gone, _): (Vec<_>, Vec<_>) = at_work.iter().cloned().partition(|c| !still.contains(c));
        self.cx.team.dismiss(journal, gone);
        for child in still.iter().filter(|child| !at_work.contains(child)) {
            let why = "what it answered was taken back with the rest. `tell` it to answer again";
            team::call_off(journal, child, why).map_err(invalid)?;
        }
        // One that is set again by this, and long over, would start at once.
        let is_over = |later: &Later| later.due_ms <= wake::now_ms();
        wake::call_off(journal, is_over, "The user went back to this point").map_err(invalid)
    }
}

impl Running for AtWork {
    fn command(&mut self, order: &Order) -> Option<Result<(), Refused>> {
        match self.commands.take(order) {
            Ok(Left::Prompt) => None,
            Ok(Left::Nothing) => Some(Ok(())),
            Ok(Left::Order(what)) => {
                let order = Order {
                    id: OrderId::fresh(),
                    by: order.by.clone(),
                    what,
                };
                let taken = self.cx.journal.take(&order);
                Some(taken.and_then(|_| self.order(&order)))
            }
            Err(why) => Some(Err(why)),
        }
    }

    fn order(&mut self, order: &Order) -> Result<(), Refused> {
        match &order.what {
            What::Say { .. } => self.wake.notify_one(),
            What::Answer { ask, value } => {
                let places = self.cx.gate.laws().places.clone();
                if gate::trust::answered(&places, ask, value) {
                    self.cx.gate.outdate();
                }
                if ask.0 == gates::PRODUCTION
                    && let Err(error) = gates::keep_production(&places, value)
                {
                    tracing::warn!(%error, "whether the project is production is not kept");
                }
                // One that nobody waits for is read as something said.
                self.wake.notify_one();
            }
            What::Stop => {
                // With nothing at work it is not kept for the next turn.
                let state = self.cx.journal.now().state;
                if matches!(state, State::Working { .. } | State::Waiting)
                    || self.wished.load(Ordering::SeqCst)
                {
                    self.stop();
                }
                let all = |_: &Later| true;
                let off = wake::call_off(&self.cx.journal, all, "The user stopped the work");
                off.map_err(|error| Refused::Invalid(error.to_string()))?;
                self.leave_children("the user stopped the work")?;
            }
            What::End => {
                self.stop();
                self.leave_children("")?;
                let more = json!({ "reason": "other" });
                let _ = self.cx.gate.moment(hooks::END, "other", &more);
            }
            What::Set { values } => {
                // The rest is read from the log, at the next request.
                let mode = values.get(MODE).and_then(Value::as_str);
                if let Some(mode) = mode.and_then(Mode::of) {
                    self.cx.gate.set_mode(mode);
                }
            }
            What::Compact => {
                self.wished.store(true, Ordering::SeqCst);
                self.wake.notify_one();
            }
            What::Rewind { to } => return self.rewind(*to),
            What::Other(_) => {
                return Err(Refused::Cannot(
                    "Native does not know that order.".to_owned(),
                ));
            }
        }
        Ok(())
    }

    fn is_busy(&self) -> bool {
        self.cx.jobs.is_busy() || self.wished.load(Ordering::SeqCst) || self.commands.is_busy()
    }
}

impl Drop for AtWork {
    fn drop(&mut self) {
        self.stop();
        self.task.abort();
    }
}

#[cfg(test)]
mod tests;
