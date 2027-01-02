//! The task that leads one session's agent: starts it under `cdeck keep`, opens its session or
//! loads the one it kept, sends what is said, writes what it does into the log, and ends the
//! turn. One loop, so that a stop is heard while the agent speaks and while it waits for the
//! person; what waits for the person (the gate) runs in a thread of its own.
//!
//! [`open`] starts the agent and its session, [`asks`] answers what the agent asks for, [`set`]
//! changes what its session is set with.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::client::{AcpError, AgentInfo, Client, Heard, Launch, SessionOpened, StopReason};
use super::permit::{Held, Ruled};
use super::prompt::prompt;
use super::updates::Turn;
use super::{Agent, SIGNED_OUT};
use crate::harness::{Start, desk};
use crate::model::door::Door;
use crate::model::env::Env;
use crate::native::boot::Boot;
use crate::native::cancel::Cancel;
use crate::native::speaker::{self, Speaker};
use crate::native::tools::shell::Keeper;
use crate::native::tools::{Cx, Done};
use crate::session::block::Block;
use crate::session::event::{Body, Fault, RunEnd, TurnEnd};
use crate::session::journal::{Journal, note_of};
use crate::session::live::Live;
use crate::session::log::LogError;

mod asks;
mod open;
mod set;

/// An order for the task that leads the agent.
pub(super) enum Do {
    /// Something was said; the log has it.
    Say,
    Set {
        values: BTreeMap<String, Value>,
    },
    /// Stop what was said up to this event.
    Stop(u64),
    /// Stop, and end the agent's process once the turn is over.
    End(u64),
}

/// The gate at work on what the agent asked for, in a thread of its own.
pub(super) type Job = JoinHandle<Result<Ruled, Done>>;

/// One session's agent and what is known of it.
pub(super) struct Lead {
    pub(super) journal: Arc<Journal>,
    pub(super) live: Live,
    pub(super) agent: Agent,
    pub(super) env: Env,
    /// This program, for `keep`.
    pub(super) cdeck: PathBuf,
    /// The gate and what its hooks may need.
    pub(super) cx: Cx,
    pub(super) boot: Boot,
    /// Where its calls to the fleet come in.
    pub(super) door: Door,
    /// The login's root, where the session has one of its own.
    pub(super) root: Option<PathBuf>,
    pub(super) client: Option<Client>,
    pub(super) info: AgentInfo,
    pub(super) session: Option<SessionOpened>,
    /// The log's event up to which what was said went into a prompt, or was stopped.
    pub(super) sent: u64,
    /// What goes before the first prompt of a session opened anew.
    pub(super) carry: Option<String>,
    /// The turn in flight.
    pub(super) turn: Option<Turn>,
    /// The request the gate works on, and its work.
    pub(super) permit: Option<(Held, Job)>,
    /// What the agent asked for while the gate works on something else of its asking: its
    /// request id, method and params.
    pub(super) waiting: VecDeque<(Value, String, Value)>,
    /// When a cancelled turn has taken too long.
    pub(super) stop_by: Option<Instant>,
    /// A stop was ordered for the turn in flight.
    pub(super) stopping: bool,
    /// The session is to end once the turn is over.
    pub(super) ending: bool,
}

/// A door for what its session says to the fleet, judged like everything else that it does.
fn opened_to(cx: &Cx) -> Result<Door, Fault> {
    let cx = Cx {
        cancel: Cancel::default(),
        ..cx.clone()
    };
    let door = desk::open(move |call| {
        let cx = cx.clone();
        async move {
            let acts = speaker::acts(&call.fleet, &call.input, &cx.cwd);
            let judged = cx.gate.foreign(acts, None, &cx).await;
            judged.map_err(Done::why)?;
            Speaker::from(&cx).called(call.fleet, call.input).await
        }
    });
    door.map_err(|error| Fault::new(error.to_string()))
}

impl Lead {
    pub(super) fn new(start: Start, agent: Agent) -> Result<Self, Fault> {
        let journal = Arc::clone(&start.journal);
        let (boot, _asker, cx) =
            crate::native::prepare(&start, Keeper::Program(start.program.clone()))?;
        let root = Self::login(&start, &agent)?;
        let lead = Self {
            door: opened_to(&cx)?,
            journal,
            agent,
            live: start.live,
            env: start.env,
            cdeck: start.program,
            cx,
            boot,
            root,
            client: None,
            info: AgentInfo::default(),
            session: None,
            sent: 0,
            carry: None,
            turn: None,
            permit: None,
            waiting: VecDeque::new(),
            stop_by: None,
            stopping: false,
            ending: false,
        };
        // Before the first order: what the log holds now is what the last worker left.
        lead.recover()
            .map_err(|error| Fault::new(error.to_string()))?;
        Ok(lead)
    }

    /// The login the session runs on: its profile among the logins of this agent on this
    /// machine. `None` when the session names none: the agent's own login serves.
    fn login(start: &Start, agent: &Agent) -> Result<Option<PathBuf>, Fault> {
        let opened = start.journal.opened();
        let Some(profile) = opened.profile.as_deref() else {
            return Ok(None);
        };
        let machine = opened.machine.clone();
        let found = super::logins::read(start.journal.home(), &machine)
            .into_iter()
            .find(|login| login.agent == agent.row.id && login.profile == profile);
        match found {
            Some(login) => Ok(Some(login.root)),
            None => Err(Fault::new(format!(
                "The login {profile} of {} is not on {machine} any more.",
                agent.row.name
            ))
            .with_next(format!(
                "Sign in again with `cdeck account agent {} {profile}`, or open the session without a login.",
                agent.row.id
            ))),
        }
    }

    /// Run until the session is ended, the worker stops asking, or the log cannot be written.
    pub(super) async fn run(
        mut self,
        mut orders: mpsc::UnboundedReceiver<Do>,
    ) -> Result<(), LogError> {
        if self.start_turn().await? {
            return Ok(());
        }
        loop {
            let quiet_left = self.quiet_left();
            let Self {
                client,
                turn,
                permit,
                stop_by,
                ..
            } = &mut self;
            let heard = async {
                match client {
                    Some(client) => client.heard().await,
                    None => std::future::pending::<Option<Heard>>().await,
                }
            };
            let prompt = async {
                match (turn, quiet_left) {
                    (Some(turn), Some(limit)) => Some(turn.request.answered(limit).await),
                    _ => std::future::pending::<Option<Result<Value, AcpError>>>().await,
                }
            };
            let ruled = async {
                match permit {
                    Some((_, job)) => job.await,
                    None => std::future::pending().await,
                }
            };
            let stop_by = *stop_by;
            let late = async {
                match stop_by {
                    Some(by) => tokio::time::sleep_until(by).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                biased;
                ruled = ruled => self.ruled(ruled.unwrap_or_else(|_| {
                    Err(Done::failed("The one that judged the call broke down."))
                }))?,
                order = orders.recv() => match order {
                    Some(order) => if self.carry_out(order).await? { return Ok(()); },
                    None => return Ok(()),
                },
                answer = prompt => if let Some(answer) = answer { self.ended(answer)?; },
                heard = heard => if let Some(heard) = heard { self.heard(heard)?; },
                () = late => self.killed()?,
            }
            if self.start_turn().await? {
                return Ok(());
            }
        }
    }

    /// How long the agent may be silent; `None` while it waits on the person, who may take any time.
    fn quiet_left(&self) -> Option<Duration> {
        if self.permit.is_some() {
            return None;
        }
        let since = self
            .client
            .as_ref()
            .map_or(Duration::ZERO, |client| client.last_heard().elapsed());
        Some(self.agent.idle.saturating_sub(since))
    }

    /// Close what the worker before this one left open: whoever waited for an answer is gone, and
    /// a call that never ended is marked so. What was said and not answered is sent as if new.
    fn recover(&self) -> Result<(), LogError> {
        self.journal.void_all()?;
        for call in self.journal.running() {
            self.journal.append(Body::Ran {
                call,
                how: RunEnd::Unknown,
                shown: vec![Block::text(
                    "Interrupted: the one that ran it ended before it was done. Check before you repeat it.",
                )],
                full: None,
                touched: vec![],
            })?;
        }
        Ok(())
    }

    /// What was said and is in no prompt yet, and the event that has the last of it.
    async fn waiting_to_go(&self) -> Result<Option<(u64, Vec<Block>)>, LogError> {
        let waits = self.journal.unanswered();
        if waits.is_empty() {
            return Ok(None);
        }
        let (mut upto, mut all) = (0, Vec::new());
        let events = self.journal.history().await?;
        for event in events.into_iter().filter(|event| event.seq > self.sent) {
            all.extend(note_of(&event.body));
            if let Body::Said { id, content, .. } = event.body
                && waits.contains(&id)
            {
                upto = event.seq;
                all.extend(content);
            }
        }
        Ok((upto > 0).then_some((upto, all)))
    }

    async fn carry_out(&mut self, order: Do) -> Result<bool, LogError> {
        match order {
            Do::Say => Ok(false),
            Do::Set { values } => {
                self.set(values).await;
                Ok(false)
            }
            Do::Stop(upto) => {
                self.stop(upto)?;
                Ok(false)
            }
            Do::End(upto) => {
                self.ending = true;
                self.stop(upto)?;
                Ok(self.turn.is_none())
            }
        }
    }

    /// Send what was said, where nothing is in flight. Whether the session is over.
    async fn start_turn(&mut self) -> Result<bool, LogError> {
        if self.ending && self.turn.is_none() {
            return Ok(true);
        }
        if self.turn.is_some() {
            return Ok(false);
        }
        let Some((upto, content)) = self.waiting_to_go().await? else {
            return Ok(false);
        };
        self.sent = upto;
        if self.client.is_none()
            && let Err(fault) = self.start().await
        {
            self.journal.end(Some(upto), TurnEnd::Failed(fault))?;
            return Ok(false);
        }
        let (Some(client), Some(session)) = (&self.client, &self.session) else {
            return Ok(false);
        };
        let carry = self.carry.take();
        let blocks = prompt(carry, &content, self.journal.piles(), self.info.skills);
        match client.prompt(&session.id, &blocks) {
            Ok(request) => self.turn = Some(Turn::new(request, upto)),
            Err(error) => {
                let fault = self.fault(&error);
                // The next word starts it again.
                self.client = None;
                self.journal.end(Some(upto), TurnEnd::Failed(fault))?;
            }
        }
        Ok(false)
    }

    /// Ask the agent to stop what was said up to `upto`; the turn ends as stopped once it has.
    fn stop(&mut self, upto: u64) -> Result<(), LogError> {
        self.sent = self.sent.max(upto);
        let Some(turn) = &mut self.turn else {
            return self.journal.end(Some(upto), TurnEnd::Stopped).map(|_| ());
        };
        turn.upto = turn.upto.max(upto);
        self.stopping = true;
        // An ask that waits for the person hears this and gives up.
        self.cx.cancel.cancel();
        if let (Some(client), Some(session)) = (&self.client, &self.session) {
            // A failure here shows as the turn ending some other way.
            let _ = client.cancel(&session.id);
        }
        self.stop_by = Some(Instant::now() + self.agent.grace);
        Ok(())
    }

    /// The grace is over: the agent's process is ended, and the turn with it.
    fn killed(&mut self) -> Result<(), LogError> {
        // Its input closes, `cdeck keep` ends what it started, and what stays is killed.
        self.client = None;
        self.ended(Err(AcpError::Cancelled))
    }

    /// The turn in flight is over, however it went.
    fn ended(&mut self, answer: Result<Value, AcpError>) -> Result<(), LogError> {
        let Some(mut turn) = self.turn.take() else {
            return Ok(());
        };
        self.stop_by = None;
        let stopped = std::mem::take(&mut self.stopping);
        self.cx.cancel = Cancel::default();
        let how = match answer {
            Ok(result) => {
                let reason = StopReason::parse(
                    result
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                );
                turn.finish(&self.journal, &reason)?;
                match reason {
                    StopReason::Refusal => TurnEnd::Refused,
                    // Stopped by us, or by whoever else talks to the agent: one word for both.
                    StopReason::Cancelled => TurnEnd::Stopped,
                    _ => TurnEnd::Done,
                }
            }
            Err(error) => {
                turn.abandon(&self.journal)?;
                // What cannot go on is not kept running.
                self.client = None;
                if stopped {
                    TurnEnd::Stopped
                } else {
                    TurnEnd::Failed(self.fault(&error))
                }
            }
        };
        self.journal.end(Some(turn.upto), how).map(|_| ())
    }

    /// What went wrong, in words the person can act on.
    fn fault(&self, error: &AcpError) -> Fault {
        let name = self.agent.row.name.clone();
        let again = "Say anything to go on.";
        match error {
            AcpError::SignInNeeded { .. } => {
                // The row's own command signs in; no token is ever passed from here.
                let sign_in = self
                    .agent
                    .row
                    .sign_in_line(self.root.as_deref())
                    .unwrap_or_else(|| self.agent.row.install.clone());
                Fault::new(format!(
                    "{name} {SIGNED_OUT}, so nothing can go on until it is."
                ))
                .with_next(format!(
                    "Run `{sign_in}` in a terminal, then say anything to go on."
                ))
            }
            AcpError::Timeout(_) => {
                let minutes = self.agent.idle.as_secs() / 60;
                Fault::new(format!(
                    "{name} said nothing for {minutes} minutes, so the turn was given up."
                ))
                .with_next(again)
            }
            AcpError::Died(words) if words.trim().is_empty() => {
                Fault::new(format!("{name} ended in the middle of the turn.")).with_next(again)
            }
            AcpError::Died(words) => Fault::new(format!(
                "{name} ended in the middle of the turn. It said: {}",
                words.trim()
            ))
            .with_next(again),
            AcpError::Cancelled => Fault::new(format!(
                "{name} did not stop when asked, so its process was ended."
            ))
            .with_next(again),
            other => Fault::new(format!("{name} could not go on: {other}.")).with_next(again),
        }
    }
}

/// How the agent is started: `cdeck keep --talk -- <program> <args>`, with what the person's
/// shell sets and, where the session has a login, what keeps it apart.
fn launch(
    agent: &Agent,
    program: &Path,
    cdeck: &Path,
    root: Option<&Path>,
    cwd: &Path,
    shell: Vec<(OsString, OsString)>,
) -> Launch {
    let program = program.to_string_lossy().into_owned();
    let mut args: Vec<String> = vec![
        "keep".to_owned(),
        "--talk".to_owned(),
        "--".to_owned(),
        program,
    ];
    args.extend(agent.row.args.iter().cloned());
    Launch {
        program: cdeck.to_path_buf(),
        args,
        shell,
        env: root.map_or_else(Vec::new, |root| agent.row.environment(root)),
        cwd: cwd.to_path_buf(),
    }
}
