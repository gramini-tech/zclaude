//! `cdeck terminal-holder`: the program that holds one terminal. It is started by the daemon and dials
//! it, as a session's worker does, so that the daemon may go and come back, as at an update, while
//! what runs in the terminal goes on.

use std::ffi::OsString;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream;
use tokio::sync::{Mutex, mpsc};
use tonic::{Request, Streaming};

use super::drawing::fit;
use super::given::{Given, argv, dressed, facts, variables};
use super::held::{Terminal, names_the_front};
use super::page::look;
use super::within::{Lead, begun};
use super::{Lock, Start};
use crate::model::again::again;
use crate::model::env::Env;
use crate::model::pool::blocking;
use crate::native::keep::group;
use crate::native::keep::pty::size as of_size;
use crate::wire::made::holder_client::HolderClient;
use crate::wire::made::{Done, Facts, Held, Size, Told, Unlock, held, told};
use crate::wire::over::{Over, reached};

pub const VERB: &str = "terminal-holder";
/// How long it may take to reach the daemon.
pub(super) const REACH: Duration = Duration::from_secs(5);
/// The daemon is away: how soon it is tried again, and how rarely at the end.
const SOON: Duration = Duration::from_millis(100);
const SELDOM: Duration = Duration::from_secs(5);
/// A terminal that nobody has used for so long is ended, so that no forgotten shell stays open.
const PATIENCE: Duration = Duration::from_hours(12);
/// How long a page may take to be shown the end.
const LEAVE: Duration = Duration::from_secs(10);

pub(super) struct Holder {
    terminal: Arc<Terminal>,
    given: Given,
    lead: Mutex<Lead>,
}

/// The holder that nobody started: the one that did is gone.
const ALONE: &str = "--alone";

/// Ending the service ends on Windows all that it started, by who started whom. So there the program
/// that the daemon starts hands everything to another one and goes.
fn leaves_another() -> std::io::Result<()> {
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command
        .args([VERB, ALONE])
        .stdin(std::process::Stdio::piped());
    group::own(&mut command);
    let mut other = command.spawn()?;
    let mut to = other.stdin.take();
    let sent = to
        .as_mut()
        .map(|to| std::io::copy(&mut std::io::stdin(), to));
    sent.transpose().map(|_| ())
}

pub fn main(args: &[String], env: &Env) -> ExitCode {
    if cfg!(windows) && args != [ALONE] {
        let left = leaves_another();
        let left = left.inspect_err(|error| tracing::error!("no holder was started: {error}"));
        return left.map_or(ExitCode::FAILURE, |()| ExitCode::SUCCESS);
    }
    let run = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let ended = run.map_err(anyhow::Error::from).and_then(|run| {
        let ended = run.block_on(hold(env));
        // What still waits for a key or a word of the program is left behind.
        run.shutdown_background();
        ended
    });
    let ended = ended.inspect_err(|error| tracing::error!("a terminal was not held: {error:#}"));
    ended.map_or(ExitCode::FAILURE, |()| ExitCode::SUCCESS)
}

async fn hold(env: &Env) -> anyhow::Result<()> {
    let given = blocking(|| std::io::read_to_string(std::io::stdin())).await?;
    holds(serde_json::from_str(&given)?, env, super::first()?).await
}

/// Hold what is `given` until nothing is left of it. `first`: the program that is the first one in the
/// terminal and starts the rest there, without the socket that it is told.
pub(super) async fn holds(given: Given, env: &Env, first: Vec<OsString>) -> anyhow::Result<()> {
    let holder = Arc::new(Holder::begin(given, env, first).await?);
    tokio::select! {
        () = holder.stays() => {}
        () = names_the_front(&holder.terminal) => {}
        () = holder.terminal.is_forgotten(PATIENCE) => {
            tracing::info!("nobody has used this terminal for {} h", PATIENCE.as_secs() / 3600);
            holder.terminal.front.ends().await;
        }
    }
    Ok(())
}

fn with_ticket<T>(what: T, ticket: &str) -> Result<Request<T>, String> {
    let mut request = Request::new(what);
    let ticket = format!("Bearer {ticket}").parse();
    let ticket = ticket.map_err(|_| "that is no ticket")?;
    request.metadata_mut().insert("authorization", ticket);
    Ok(request)
}

/// Keep what one page types and is shown between the daemon and the terminal.
async fn serves(holder: Arc<Holder>, over: Over, viewer: u64) -> Result<(), String> {
    let (to, drawn) = mpsc::channel(1);
    let drawn = stream::unfold(drawn, |mut drawn| async {
        Some((drawn.recv().await?, drawn))
    });
    let mut request = with_ticket(drawn, &holder.given.ticket)?;
    request.metadata_mut().insert("viewer", viewer.into());
    let typed = HolderClient::new(over).serve(request).await;
    let typed = typed.map_err(|why| why.to_string())?.into_inner();
    look(&holder.terminal, typed, to).await;
    Ok(())
}

impl Holder {
    pub(super) async fn begin(
        given: Given,
        env: &Env,
        first: Vec<OsString>,
    ) -> anyhow::Result<Self> {
        let size = Size {
            cols: given.cols,
            rows: given.rows,
        };
        let (cols, rows) = fit(size);
        let start = Start {
            argv: argv(&given, env),
            folder: given.folder.clone().into(),
            waits: given.is_root || given.asked.is_some(),
        };
        let variables = variables(&given, env).await;
        let dress = |command| dressed(command, &given.folder, variables);
        let begun = begun(start, first, of_size(cols.get(), rows.get()), dress).await;
        let (opened, lead, lock) = begun?;
        let facts = Facts {
            locked: lock != Lock::Open,
            ..facts(&given)
        };
        Ok(Self {
            terminal: Terminal::of(opened, facts, size),
            given,
            lead: Mutex::new(lead),
        })
    }

    /// Keep a line to the daemon, until the daemon has heard of the end or hung up.
    pub(super) async fn stays(self: &Arc<Self>) {
        let dials = || async {
            let told = self.has_told().await;
            let told = told.inspect_err(|why| tracing::debug!(why, "the daemon is away"));
            told.map_or(Some(false), |is_over| (!is_over).then_some(true))
        };
        again(SOON, SELDOM, dials).await;
    }

    /// One line to the daemon, from its first word to its end. Whether nothing is left to hold.
    async fn has_told(self: &Arc<Self>) -> Result<bool, String> {
        let reached = tokio::time::timeout(REACH, reached(&self.given.daemon)).await;
        let over = reached.map_err(|_| "no answer in time")??;
        let (says, said) = mpsc::unbounded_channel();
        let said = stream::unfold(said, |mut said| async { Some((said.recv().await?, said)) });
        let mut facts = self.terminal.facts.subscribe();
        facts.mark_changed();
        let request = with_ticket(said, &self.given.ticket)?;
        let mut client = HolderClient::new(over.clone());
        let told = client.hold(request).await;
        let mut told = told.map_err(|why| why.to_string())?.into_inner();
        loop {
            tokio::select! {
                is = told.message() => match is.map_err(|why| why.to_string())? {
                    Some(Told { is: Some(is) }) => {
                        if self.hears(is, &over, &says).await {
                            // The last words go out before this program does.
                            drop(says);
                            until_over(told).await;
                            return Ok(true);
                        }
                    }
                    Some(_) => {}
                    None => return Ok(false),
                },
                Ok(()) = facts.changed() => {
                    let facts = facts.borrow_and_update().clone();
                    let _ = says.send(facts.into());
                }
            }
        }
    }

    /// Do what the daemon says. Whether nothing is left to hold.
    async fn hears(self: &Arc<Self>, is: told::Is, over: &Over, says: &Says) -> bool {
        match is {
            told::Is::Serve(viewer) => self.serves(viewer, over.clone()),
            told::Is::Unlock(unlock) => self.unlocks(unlock, says.clone()),
            told::Is::HangUp(id) => self.hangs_up(id, says).await,
            told::Is::Heard(_) => self.leaves().await,
        }
    }

    fn serves(self: &Arc<Self>, viewer: u64, over: Over) -> bool {
        let of = Arc::clone(self);
        tokio::spawn(async move {
            if let Err(why) = serves(of, over, viewer).await {
                tracing::debug!(why, "a page was not served");
            }
        });
        false
    }

    fn unlocks(self: &Arc<Self>, Unlock { id, password }: Unlock, says: Says) -> bool {
        let of = Arc::clone(self);
        tokio::spawn(async move {
            let password = Some(password).filter(|password| !password.is_empty());
            let lock = of.is_unlocked(password).await;
            let done = Done {
                id,
                needs_password: lock != Lock::Open,
                refused: why(lock),
                ..Done::default()
            };
            let _ = says.send(done.into());
        });
        false
    }

    /// How `sudo` is there once that `password` was tried.
    pub(super) async fn is_unlocked(&self, password: Option<String>) -> Lock {
        let lock = self.lead.lock().await.unlocks(password).await;
        let lock = lock.unwrap_or_else(|error| Lock::Refused(error.to_string()));
        let is_open = lock == Lock::Open;
        let opens = |facts: &mut Facts| is_open && std::mem::take(&mut facts.locked);
        self.terminal.facts.send_if_modified(opens);
        lock
    }

    pub(super) const fn terminal(&self) -> &Arc<Terminal> {
        &self.terminal
    }

    async fn hangs_up(&self, id: String, says: &Says) -> bool {
        let done = Done {
            id,
            still: self.terminal.front.ends().await,
            ..Done::default()
        };
        let _ = says.send(done.into());
        true
    }

    async fn leaves(&self) -> bool {
        let _ = tokio::time::timeout(LEAVE, self.terminal.is_done_with()).await;
        true
    }
}

type Says = mpsc::UnboundedSender<Held>;

impl From<Done> for Held {
    fn from(done: Done) -> Self {
        Self {
            is: Some(held::Is::Done(done)),
        }
    }
}

impl From<Facts> for Held {
    fn from(facts: Facts) -> Self {
        Self {
            is: Some(held::Is::Facts(facts)),
        }
    }
}

/// Why `sudo` refused, where it did.
fn why(lock: Lock) -> String {
    match lock {
        Lock::Refused(why) => why,
        Lock::Open | Lock::Shut => String::new(),
    }
}

/// Until the daemon has read all and lets go, or is gone.
async fn until_over(mut told: Streaming<Told>) {
    let over = async { while let Ok(Some(_)) = told.message().await {} };
    let _ = tokio::time::timeout(REACH, over).await;
}
