//! Native: the harness made here. The loop, its tools and what the model is told; the model
//! itself is reached through the daemon's router, whichever account that chooses.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::Notify;

use crate::harness::{Asks, Can, GateBy, Harness, Place, Ready, Rewind, Running, Start, Steer};
use crate::model::env::Env;
use crate::session::ask::Field;
use crate::session::block::Block;
use crate::session::event::{Author, Body, Event, Fault, RunEnd, TurnEnd};
use crate::session::ids::PileId;
use crate::session::journal::Journal;
use crate::session::log::LogError;
use crate::session::order::{Order, Refused, What};
use crate::session::reading::live;

pub mod boot;
pub mod cancel;
pub mod command;
pub mod compact;
pub mod facts;
pub mod files;
pub mod keep;
pub mod mcp;
pub mod model;
pub mod prompt;
pub mod shell_env;
pub mod tools;
pub mod turn;
pub mod undo;
pub mod window;
pub mod z;

use boot::Boot;
use cancel::Cancel;
use tools::more::Shelf;
use tools::shell::{Jobs, Keeper};
use tools::web::Net;

/// What every session is told first.
pub const SYSTEM: &str = include_str!("../../assets/prompt/system.md");

/// The tier a session works at when none was chosen.
const TIER: &str = "T2";

/// Starts in a row that ended inside a command before the turn is given up.
const CRASHES: usize = 3;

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
            gate: GateBy::Us,
        }
    }

    fn options(&self, _: Place) -> Vec<Field> {
        vec![]
    }

    fn open(&self, start: Start) -> Result<Box<dyn Running>, Fault> {
        let keeper = Keeper::Program(start.program.clone());
        begin(start, keeper)
    }
}

/// Start a session's loop; `keeper` is the parent of what it runs.
fn begin(start: Start, keeper: Keeper) -> Result<Box<dyn Running>, Fault> {
    let fault = |error: LogError| Fault::new(error.to_string());
    let gave_up = recover(&start.journal).map_err(fault)?;
    let opened = start.journal.opened();
    if !opened.cwd.is_dir() {
        return Err(Fault::new(format!(
            "The folder {} is not there.",
            opened.cwd.display()
        )));
    }
    let places = boot::Places::of(&opened.cwd, start.journal.home(), &start.env);
    let boot = Boot::read(places, &start.env)?;
    let env = shell_env::find(&start.env, boot.settings.env());
    let more = Shelf::new(
        boot.servers.clone(),
        boot.skills.clone(),
        &start.journal.home().root().join("cache").join("mcp"),
        keeper.clone(),
        Arc::clone(&env),
        boot.places.root.clone(),
    );
    let cx = tools::Cx {
        cwd: opened.cwd.clone(),
        piles: start.journal.piles().clone(),
        cancel: Cancel::default(),
        journal: Arc::clone(&start.journal),
        jobs: Arc::new(Jobs::new(keeper, env)),
        files: Arc::default(),
        undo: Arc::default(),
        more: Arc::new(more),
        net: Arc::new(Net::new(start.models.clone())),
    };
    for note in &boot.notes {
        let told = facts::tell("boot", serde_json::Value::Null, note.clone(), None);
        start.journal.append(told).map_err(fault)?;
    }
    let wake = Arc::new(Notify::new());
    cx.jobs.on_end({
        let wake = Arc::clone(&wake);
        move || wake.notify_one()
    });
    let wished = Arc::new(AtomicBool::new(false));
    let folder = start.journal.home().sessions().join(&opened.id.0);
    let door = match z::Door::open(cx.clone(), &start.program, &folder) {
        Ok(door) => {
            cx.jobs.give(door.vars());
            Some(door)
        }
        Err(error) => {
            tracing::warn!(%error, "scripts cannot call the tools");
            None
        }
    };
    let mut inner = turn::Loop::new(turn::Parts {
        journal: Arc::clone(&start.journal),
        live: start.live,
        model: model::Model::new(start.models),
        tier: opened.tier.clone().unwrap_or_else(|| TIER.to_owned()),
        cx: cx.clone(),
        boot,
        env: start.env,
        wished: Arc::clone(&wished),
    })
    .map_err(fault)?;
    let cancel = Arc::new(Mutex::new(Cancel::default()));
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
        async move {
            loop {
                wake.notified().await;
                if let Err(error) = work(&mut inner, &journal, &cancel, &wished).await {
                    // The log cannot be written or read: nothing may go on without it.
                    tracing::error!(%error, "the session stops");
                    return;
                }
            }
        }
    });
    Ok(Box::new(AtWork {
        wake,
        cancel,
        wished,
        cx,
        task,
        _door: door,
    }))
}

/// Do whatever there is to do now.
async fn work(
    inner: &mut turn::Loop,
    journal: &Journal,
    cancel: &Mutex<Cancel>,
    wished: &AtomicBool,
) -> Result<(), LogError> {
    loop {
        let now = Cancel::default();
        cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone_from(&now);
        if !journal.unanswered().is_empty() {
            inner.turn(&now).await?;
        } else if wished.load(Ordering::SeqCst) {
            inner.compact(&now).await?;
        } else if !inner.hear_of_jobs()? {
            return Ok(());
        }
    }
}

/// Settle what a worker that ended in the middle left open. Whether the turn was given up:
/// a command that ends its worker each time would otherwise do so for ever.
fn recover(journal: &Journal) -> Result<bool, LogError> {
    // Whoever waited for an answer is gone.
    journal.void_all()?;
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
    let lost = journal.running();
    if lost.is_empty() {
        return Ok(false);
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
    if in_a_row < CRASHES {
        return Ok(false);
    }
    journal.end(
        None,
        TurnEnd::Failed(
            Fault::new("The session ended three times in the middle of a command.")
                .with_next("Look at what that command does before you go on."),
        ),
    )?;
    Ok(true)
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
        let back = undo::back(taken_back, &self.cx.cwd, &self.cx.piles);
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
        Ok(())
    }
}

impl Running for AtWork {
    fn order(&mut self, order: &Order) -> Result<(), Refused> {
        match &order.what {
            // An answer that nobody waits for is read as something said.
            What::Say { .. } | What::Answer { .. } => self.wake.notify_one(),
            What::Stop | What::End => self.stop(),
            // Read from the log by whoever asked.
            What::Set { .. } => {}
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
        self.cx.jobs.is_busy() || self.wished.load(Ordering::SeqCst)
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
