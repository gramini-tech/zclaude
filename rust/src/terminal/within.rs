//! `cdeck terminal-run`: the first program in a terminal. It starts the shell or the command, and it is
//! there beside it for one thing: `sudo` remembers a password for one terminal and one session, so
//! only somebody who is in both can unlock it there. The password comes from the terminal's holder on
//! a socket and goes into `sudo` through a pipe; the terminal itself, which other programs of the
//! same person can read, never shows or hears it.

use std::ffi::OsString;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;

use portable_pty::{CommandBuilder, PtySize};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Child;
use tokio::signal::unix::{SignalKind, signal};

use super::{Lock, Start};
use crate::model::cipher::random;
use crate::model::paths::hex;
use crate::model::proc::{Ran, awaited};
use crate::model::store::make_private_dir;
use crate::native::keep::group;
use crate::native::keep::pty::{Opened, open};

pub const VERB: &str = "terminal-run";
/// Named whole, so that no other program of that name takes its place.
pub const SUDO: &str = "/usr/bin/sudo";
/// How long `sudo` may take to say yes or no.
const ANSWERS: Duration = Duration::from_secs(60);
/// How long the program in a new terminal may take to come to its holder.
const COMES: Duration = Duration::from_secs(10);

/// What the holder wants.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Wish {
    Start(Start),
    /// Without a password: unlock it where none is needed.
    Unlock(Option<String>),
}

/// One side of the socket, which says and hears a line at a time.
struct Side {
    hears: Lines<BufReader<OwnedReadHalf>>,
    says: OwnedWriteHalf,
}

fn bad(why: &str) -> Error {
    Error::new(ErrorKind::InvalidData, why.to_owned())
}

impl Side {
    /// `None` where somebody else than `other` is there.
    fn with(other: i32, stream: UnixStream) -> Option<Self> {
        // One that has gone again is nobody.
        let there = stream.peer_cred().ok().and_then(|peer| peer.pid());
        (there == Some(other)).then(|| {
            let (hears, says) = stream.into_split();
            let hears = BufReader::new(hears).lines();
            Self { hears, says }
        })
    }

    async fn say(&mut self, what: &impl Serialize) -> Result<()> {
        let mut line = serde_json::to_vec(what)?;
        line.push(b'\n');
        self.says.write_all(&line).await
    }

    async fn hear<T: for<'a> Deserialize<'a>>(&mut self) -> Result<Option<T>> {
        let line = self.hears.next_line().await?;
        Ok(line.map(|line| serde_json::from_str(&line)).transpose()?)
    }
}

/// The holder's end.
pub(super) struct Lead(Side);

/// Where the program in a new terminal comes to its holder.
struct Door {
    folder: PathBuf,
    listener: UnixListener,
}

impl Drop for Door {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl Door {
    fn open() -> Result<Self> {
        let name = hex(&random::<8>().map_err(Error::other)?);
        let folder = std::env::temp_dir().join(format!("cdeck-{name}"));
        make_private_dir(&folder)?;
        let listener = UnixListener::bind(folder.join("s"))?;
        Ok(Self { folder, listener })
    }

    fn at(&self) -> PathBuf {
        self.folder.join("s")
    }

    /// Wait for the process `leader`; whoever else comes is sent away.
    async fn lets_in(self, leader: u32) -> Result<Lead> {
        let leader = i32::try_from(leader).map_err(Error::other)?;
        let comes = async {
            loop {
                let (stream, _) = self.listener.accept().await?;
                if let Some(side) = Side::with(leader, stream) {
                    return Ok(Lead(side));
                }
            }
        };
        let came = tokio::time::timeout(COMES, comes).await;
        came.map_err(|_| bad("the program of the terminal did not come"))?
    }
}

impl Lead {
    async fn asks(&mut self, wish: &Wish) -> Result<Lock> {
        self.0.say(wish).await?;
        let gone = || bad("the program of the terminal is gone");
        self.0.hear().await?.ok_or_else(gone)
    }

    async fn starts(&mut self, start: Start) -> Result<Lock> {
        self.asks(&Wish::Start(start)).await
    }

    pub(super) async fn unlocks(&mut self, password: Option<String>) -> Result<Lock> {
        self.asks(&Wish::Unlock(password)).await
    }
}

/// Open a terminal whose first program is `first`, and have it start what `start` says.
pub(super) async fn begun(
    start: Start,
    mut first: Vec<OsString>,
    size: PtySize,
    dress: impl FnOnce(CommandBuilder) -> CommandBuilder,
) -> Result<(Opened, Lead, Lock)> {
    let door = Door::open()?;
    first.push(door.at().into());
    let opened = open(dress(CommandBuilder::from_argv(first)), size)?;
    let mut lead = door.lets_in(opened.leader()).await?;
    let lock = lead.starts(start).await?;
    Ok((opened, lead, lock))
}

/// `terminal-run <socket>`
pub fn main(args: &[String]) -> ExitCode {
    let run = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let ended = run.and_then(|run| {
        let socket = args.first().ok_or_else(|| bad("which socket?"))?;
        let holder = nix::unistd::getppid().as_raw();
        run.block_on(here(Path::new(socket), holder, Path::new(SUDO)))
    });
    match ended {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            eprintln!("cdeck: this terminal did not begin: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Come to the holder of this terminal, the process `holder`, and hear what to start.
async fn greets(socket: &Path, holder: i32) -> Result<(Side, Start)> {
    let stream = UnixStream::connect(socket).await?;
    let side = Side::with(holder, stream);
    let mut side = side.ok_or_else(|| bad("somebody else holds it"))?;
    match side.hear().await? {
        Some(Wish::Start(start)) => Ok((side, start)),
        _ => Err(bad("nothing to start")),
    }
}

/// Be the first program of a terminal whose holder is the process `holder`. The exit code of what it
/// started.
async fn here(socket: &Path, holder: i32, sudo: &Path) -> Result<i32> {
    let (mut side, start) = greets(socket, holder).await?;
    // Ctrl-C is for what runs here. A handler, other than ignoring it, is not handed on to that.
    let _interrupts = signal(SignalKind::interrupt())?;
    let _quits = signal(SignalKind::quit())?;
    until_open(&mut side, sudo, start.waits).await?;
    let mut child = started(&start)?;
    tokio::select! {
        status = child.wait() => status.map(group::code),
        why = unlocks_as_asked(&mut side, sudo) => Err(why),
    }
}

/// Say how the lock is, and wait until it is open where that `is_needed`.
async fn until_open(side: &mut Side, sudo: &Path, is_needed: bool) -> Result<()> {
    let mut lock = Lock::Open;
    if is_needed {
        lock = asked(sudo).await;
    }
    side.say(&lock).await?;
    while lock != Lock::Open {
        lock = next_lock(side, sudo).await?;
    }
    Ok(())
}

fn started(start: &Start) -> Result<Child> {
    let (program, args) = start.argv.split_first().ok_or_else(|| bad("no program"))?;
    let mut command = tokio::process::Command::new(program);
    command.args(args).current_dir(&start.folder).spawn()
}

/// Unlock it as often as that is asked for. Without a holder there is no terminal either, whose end
/// then ends what runs here.
async fn unlocks_as_asked(side: &mut Side, sudo: &Path) -> Error {
    while next_lock(side, sudo).await.is_ok() {}
    std::future::pending().await
}

/// Do the next wish, and say how the lock is then.
async fn next_lock(side: &mut Side, sudo: &Path) -> Result<Lock> {
    let gone = || bad("its holder is gone");
    let wish = side.hear().await?.ok_or_else(gone)?;
    let lock = match wish {
        Wish::Unlock(Some(password)) => unlocked(sudo, &password).await,
        Wish::Unlock(None) => asked(sudo).await,
        Wish::Start(_) => return Err(bad("it has started")),
    };
    side.say(&lock).await?;
    Ok(lock)
}

async fn answers(sudo: &Path, args: &[&str], typed: Option<String>) -> Result<Ran> {
    let mut command = Command::new(sudo);
    command.env("LC_ALL", "C").args(args);
    awaited(command, typed, ANSWERS).await
}

/// Whether it is open, or needs no password here.
async fn asked(sudo: &Path) -> Lock {
    let ran = answers(sudo, &["-n", "true"], None).await;
    let is_open = ran.is_ok_and(|ran| ran.ok);
    if is_open { Lock::Open } else { Lock::Shut }
}

async fn unlocked(sudo: &Path, password: &str) -> Lock {
    let ran = answers(sudo, &["-S", "-v"], Some(format!("{password}\n"))).await;
    match ran {
        Ok(ran) if ran.ok => Lock::Open,
        Ok(ran) => Lock::Refused(last_of(&ran.stderr)),
        Err(error) => Lock::Refused(format!("{}: {error}", sudo.display())),
    }
}

/// What `sudo` says last, which is why it refused.
fn last_of(said: &str) -> String {
    let last = said.lines().rfind(|line| !line.trim().is_empty());
    let last = last.unwrap_or("It did not answer in time.").trim();
    last.strip_prefix("sudo: ").unwrap_or(last).to_owned()
}

#[cfg(test)]
#[path = "within_tests.rs"]
mod tests;
