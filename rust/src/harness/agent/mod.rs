//! Any agent that speaks the Agent Client Protocol (version 1), each a harness built from its
//! row of `rust/assets/agents.json`: started under `cdeck keep` like any other program a session
//! runs, its session's log is the truth. What it says and does is written into the log as it
//! comes; what it asks leave for goes through our gate, where the person is asked as for any
//! other tool; its files are read and written here, through the same gate.
//!
//! [`client`] is the wire, [`lead`] the task that runs one session, [`updates`] turns what the
//! agent says into events, [`permit`] answers what it asks for, [`rows`] the table, [`logins`]
//! the logins of an agent beside its own.

mod client;
#[cfg(test)]
pub(crate) mod fake;
mod lead;
pub mod logins;
mod permit;
mod prompt;
mod rows;
mod skills;
#[cfg(test)]
mod tests;
mod updates;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures_util::future::{BoxFuture, ready};
use tokio::sync::mpsc;

use super::{Asks, Can, GateBy, Harness, Place, Ready, Rewind, Running, Start, Steer};
use crate::model::env::Env;
use crate::native::shell_env;
use crate::session::ask::Field;
use crate::session::event::Fault;
use crate::session::journal::Journal;
use crate::session::order::{Order, Refused, What};

pub use rows::HarnessLogin;

/// How long an agent may say nothing in a turn before the turn is given up.
const IDLE: Duration = Duration::from_mins(15);
/// How long a cancelled turn may take to end before the agent's process is ended. More than
/// `cdeck keep` gives what it started.
const GRACE: Duration = Duration::from_secs(5);

/// What the fault of a session says whose agent is not signed in.
const SIGNED_OUT: &str = "is not signed in here";

/// Whether a session came to nothing for want of a sign-in.
#[must_use]
pub fn is_signed_out(fault: &Fault) -> bool {
    fault.what.contains(SIGNED_OUT)
}

/// The log's key for the session the agent keeps for us.
pub const SESSION: &str = "agent.session";
/// The log's key for what the agent is and what its session offers.
pub const FACTS: &str = "agent";

/// One ACP agent, as its row says it is started and signed in.
#[derive(Debug, Clone)]
pub struct Agent {
    row: rows::Row,
    /// Its program, where a test has one of its own.
    program: Option<PathBuf>,
    idle: Duration,
    grace: Duration,
}

impl Agent {
    #[must_use]
    pub fn of(row: rows::Row) -> Self {
        Self {
            program: None,
            row,
            idle: IDLE,
            grace: GRACE,
        }
    }

    /// Its row.
    #[must_use]
    pub fn row(&self) -> &rows::Row {
        &self.row
    }

    /// Its program on this machine: the daemon's own `PATH` has less than the person's shell.
    #[must_use]
    pub fn found(&self, env: &Env) -> Option<PathBuf> {
        let own = self.program.clone().filter(|program| program.is_file());
        own.or_else(|| shell_env::program(env, &self.row.program))
    }

    #[must_use]
    pub fn missing(&self) -> Fault {
        Fault::new(format!("{} is not installed here.", self.row.name))
            .with_next(self.row.install.clone())
    }

    /// Whether it is offered to start a session with. One that is not still runs the sessions
    /// opened on it.
    #[must_use]
    pub fn offered(&self) -> bool {
        !self.row.off
    }

    #[cfg(test)]
    fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = Some(program.into());
        self
    }

    #[cfg(test)]
    fn with_idle(mut self, idle: Duration) -> Self {
        self.idle = idle;
        self
    }

    #[cfg(test)]
    fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }
}

impl Harness for Agent {
    fn id(&self) -> &str {
        &self.row.id
    }

    fn ready(&self, _: Place, env: &Env) -> Result<Ready, Fault> {
        if self.found(env).is_some() {
            return Ok(Ready {
                version: None,
                account: None,
            });
        }
        Err(self.missing())
    }

    fn can(&self, _: Place) -> Can {
        Can {
            steer: Steer::NextTurn,
            rewind: Rewind::No,
            asks: Asks::All,
            compact: false,
            wakes: false,
            commands: false,
            runs: false,
            gate: GateBy::Us,
        }
    }

    fn signs_in(&self) -> bool {
        true
    }

    /// Nothing before a session is open: what the agent offers (its models, its modes) is
    /// read when its session opens, and is then in the log under [`FACTS`].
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
        let journal = Arc::clone(&start.journal);
        let lead = lead::Lead::new(start, self.clone())?;
        let (orders, taken) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            if let Err(error) = lead.run(taken).await {
                // The log cannot be written: nothing may go on without it.
                tracing::error!(%error, "the session stops");
            }
        });
        Ok(Box::new(AtWork {
            journal,
            orders,
            task,
        }))
    }
}

/// Every agent of the table, offered or not.
#[must_use]
pub fn all() -> &'static [Agent] {
    static ALL: OnceLock<Vec<Agent>> = OnceLock::new();
    ALL.get_or_init(|| rows::built_in().into_iter().map(Agent::of).collect())
}

/// The agents that are offered, as harnesses.
#[must_use]
pub fn harnesses() -> &'static [&'static dyn Harness] {
    static ALL: OnceLock<Vec<&'static dyn Harness>> = OnceLock::new();
    ALL.get_or_init(|| {
        all()
            .iter()
            .filter(|agent| agent.offered())
            .map(|agent| agent as &'static dyn Harness)
            .collect()
    })
}

/// The agent of id `id`, offered or not.
#[must_use]
pub fn find(id: &str) -> Option<&'static dyn Harness> {
    all()
        .iter()
        .find(|agent| agent.row.id == id)
        .map(|agent| agent as &'static dyn Harness)
}

/// A harness at work on one session. Dropping it ends the agent's process.
struct AtWork {
    journal: Arc<Journal>,
    orders: mpsc::UnboundedSender<lead::Do>,
    task: tokio::task::JoinHandle<()>,
}

impl Running for AtWork {
    fn order<'a>(&'a mut self, order: &'a Order) -> BoxFuture<'a, Result<(), Refused>> {
        Box::pin(ready(self.pass_on(order)))
    }

    fn is_busy(&self) -> bool {
        false
    }
}

impl AtWork {
    /// To the task that has the program.
    fn pass_on(&self, order: &Order) -> Result<(), Refused> {
        // The order is in the log already, and the next one is not.
        let upto = self.journal.now().seq;
        let what = match &order.what {
            What::Say { .. } => lead::Do::Say,
            // The gate asks through the log, so the answer is already where it waits; and a note
            // that is in the log goes along with what is said next.
            What::Answer { .. } | What::Note { .. } => return Ok(()),
            What::Stop => lead::Do::Stop(upto),
            What::End => lead::Do::End(upto),
            What::Set { values } => lead::Do::Set {
                values: values.clone(),
            },
            _ => {
                let why = "This agent cannot do that here.";
                return Err(Refused::Cannot(why.to_owned()));
            }
        };
        self.orders
            .send(what)
            .map_err(|_| Refused::Cannot("the session's log cannot be written".to_owned()))
    }
}

impl Drop for AtWork {
    fn drop(&mut self) {
        // The agent's input closes with the task, and `cdeck keep` then ends all it started.
        self.task.abort();
    }
}
