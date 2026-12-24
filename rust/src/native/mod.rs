//! Native: the harness made here. The loop, its tools and what the model is told; the model
//! itself is reached through the daemon's router, whichever account that chooses.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::Notify;

use crate::harness::{Asks, Can, GateBy, Harness, Place, Ready, Rewind, Running, Start, Steer};
use crate::model::env::Env;
use crate::session::ask::Field;
use crate::session::block::Block;
use crate::session::event::{Body, Fault, RunEnd, TurnEnd};
use crate::session::journal::Journal;
use crate::session::log::LogError;
use crate::session::order::{Order, Refused, What};

pub mod cancel;
pub mod keep;
pub mod model;
pub mod shell_env;
pub mod tools;
pub mod turn;
pub mod window;

use cancel::Cancel;
use tools::shell::{Jobs, Keeper};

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
            rewind: Rewind::No,
            asks: Asks::All,
            compact: false,
            images: true,
            gate: GateBy::Us,
        }
    }

    fn options(&self, _: Place) -> Vec<Field> {
        vec![]
    }

    fn open(&self, start: Start) -> Result<Box<dyn Running>, Fault> {
        let fault = |error: LogError| Fault::new(error.to_string());
        let gave_up = recover(&start.journal).map_err(fault)?;
        let opened = start.journal.opened();
        if !opened.cwd.is_dir() {
            return Err(Fault::new(format!(
                "The folder {} is not there.",
                opened.cwd.display()
            )));
        }
        let env = shell_env::find(&start.env);
        let jobs = Arc::new(Jobs::new(Keeper::Program(start.program), env));
        let cx = tools::Cx {
            cwd: opened.cwd.clone(),
            piles: start.journal.piles().clone(),
            cancel: Cancel::default(),
            jobs: Arc::clone(&jobs),
        };
        let tier = opened.tier.clone().unwrap_or_else(|| TIER.to_owned());
        let model = model::Model::new(start.models);
        let mut inner = turn::Loop::new(Arc::clone(&start.journal), start.live, model, tier, cx)
            .map_err(fault)?;
        let wake = Arc::new(Notify::new());
        let cancel = Arc::new(Mutex::new(Cancel::default()));
        if !gave_up {
            wake.notify_one();
        }
        let task = tokio::spawn({
            let (journal, wake, cancel) = (start.journal, Arc::clone(&wake), Arc::clone(&cancel));
            async move {
                loop {
                    wake.notified().await;
                    while !journal.unanswered().is_empty() {
                        let now = Cancel::default();
                        cancel
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .clone_from(&now);
                        if let Err(error) = inner.turn(&now).await {
                            // The log cannot be written or read: nothing may go on without it.
                            tracing::error!(%error, "the session stops");
                            return;
                        }
                    }
                }
            }
        });
        Ok(Box::new(AtWork {
            wake,
            cancel,
            jobs,
            task,
        }))
    }
}

/// Settle what a worker that ended in the middle left open. Whether the turn was given up:
/// a command that ends its worker each time would otherwise do so for ever.
fn recover(journal: &Journal) -> Result<bool, LogError> {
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

struct AtWork {
    wake: Arc<Notify>,
    cancel: Arc<Mutex<Cancel>>,
    jobs: Arc<Jobs>,
    task: tokio::task::JoinHandle<()>,
}

impl AtWork {
    fn stop(&self) {
        self.cancel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cancel();
    }
}

impl Running for AtWork {
    fn order(&mut self, order: &Order) -> Result<(), Refused> {
        match &order.what {
            What::Say { .. } => self.wake.notify_one(),
            What::Stop | What::End => self.stop(),
            // Read from the log by whoever asked.
            What::Answer { .. } | What::Set { .. } => {}
            What::Compact | What::Rewind { .. } | What::Other(_) => {
                return Err(Refused::Cannot("Native cannot do that yet.".to_owned()));
            }
        }
        Ok(())
    }

    fn is_busy(&self) -> bool {
        self.jobs.is_busy()
    }
}

impl Drop for AtWork {
    fn drop(&mut self) {
        self.stop();
        self.task.abort();
    }
}
