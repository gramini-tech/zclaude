//! Which machine may renew a login. Every machine has the refresh token, so that each can go on
//! alone; but the company takes it once, and answers a second use by signing everybody out. So the
//! machines agree beforehand on a file in the owner's account at Google, and Google lets exactly one of
//! them make it. Whoever makes the file renews, and leaves the new login in it for the others.
//!
//! What may go wrong in between goes by these rules:
//!
//! - It has [`TURN_MS`] from before the file was made until it asks the company. A machine that
//!   fell asleep meanwhile finds the time over and gives the claim up.
//! - A file without a login is taken over only when the old token is nearly at its end, and never
//!   within [`QUIET_MS`]: by then its maker has long asked, or given up. Whoever takes over reads
//!   that file once more right before it asks, since its maker may have woken up meanwhile.
//! - What the file says goes before what a machine has on its own disk, which may have been set
//!   back or copied.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::entries::Login;
use super::turn::{Turn, asked, given_up};

/// How long after its claim a machine may still ask the company.
pub const TURN_MS: i64 = 60_000;
/// How long a claim without a result is left alone.
pub const QUIET_MS: i64 = 10 * 60_000;
/// The hundredths of a token's life at which a claim without a result is taken over.
const LAST: i64 = 10;
/// Files that are gone through at once, one naming the next. A laptop that wakes for seconds all
/// night leaves a claim that was given up each time.
const MOST: usize = 256;

/// Shelf, or the company, cannot be reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Away;

/// What stands in a claim's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    /// The machine that made it, and which of its attempts.
    pub by: String,
    pub attempt: String,
    /// The file to claim in its place, should nothing come of this one.
    pub next: String,
    pub came: Came,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Came {
    /// Not known yet.
    Nothing,
    /// It was given up before the company was asked.
    GivenUp,
    /// The new login, as `World` seals it, and the machines that can open it.
    Login { sealed: String, to: Vec<String> },
    /// The company refused, in these words.
    Refused(String),
}

/// A claim as it lies at Google, and how long ago it was made, by Shelf's clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub claim: Claim,
    pub age_ms: i64,
}

/// What the company answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    New {
        grant: Value,
        from_ms: i64,
        until_ms: i64,
    },
    /// For good: the login has ended.
    Refused(String),
    /// Nothing that says whether the token was used.
    Unclear,
}

/// The store of the fleet at Google, and the files of the claims.
pub trait Shelf: Sync {
    /// The login as the store has it, where that is later than this machine's.
    fn look(&self) -> impl Future<Output = Result<Option<Login>, Away>> + Send;
    /// The name of a file that nobody has made yet, and a word that no other attempt has.
    fn fresh(&self) -> impl Future<Output = Result<[String; 2], Away>> + Send;
    /// Make the file `name`; `false` where it is there already.
    fn make(&self, name: &str, claim: &Claim) -> impl Future<Output = Result<bool, Away>> + Send;
    /// `None`: nobody has made it.
    fn read(&self, name: &str) -> impl Future<Output = Result<Option<Found>, Away>> + Send;
    fn write(&self, name: &str, claim: &Claim) -> impl Future<Output = Result<(), Away>> + Send;
}

/// The company that the login is for.
pub trait Company: Sync {
    /// It is ready to be asked at once.
    type Line: Send;

    fn reach(&self) -> impl Future<Output = Result<Self::Line, Away>> + Send;
    fn renew(&self, line: Self::Line, grant: &Value) -> impl Future<Output = Answer> + Send;
}

/// This machine, and the others of its fleet.
pub trait Machine: Sync {
    /// This one's id.
    fn me(&self) -> &str;
    /// The clock on the wall, which goes on while the machine sleeps.
    fn now(&self) -> i64;
    /// Sealed to every machine of the fleet.
    fn seal(&self, login: &Login) -> Option<Came>;
    /// `None`: it was not sealed to this machine.
    fn open(&self, sealed: &str) -> Option<Login>;
    /// Whether a machine has joined that is not among `to`.
    fn is_short(&self, to: &[String]) -> bool;
    /// The login that `machine` has, over the line to it.
    fn ask(&self, machine: &str) -> impl Future<Output = Option<Login>> + Send;
    /// Keep the login on this machine's disk, for all to be told.
    fn keep(&self, login: &Login) -> impl Future<Output = ()> + Send;
}

/// Everything around a renewal.
pub trait World: Shelf + Company + Machine {}

impl<W: Shelf + Company + Machine> World for W {}

/// How an attempt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    /// There is a later login, and it is kept here.
    Newer(Login),
    /// Another machine is at it, or Shelf or the company is not reached: again in a while.
    Later,
    /// It needs a new sign-in.
    Ended(String),
}

/// Renew `held`, unless another machine does.
pub async fn renew(world: &impl World, held: &Login) -> Done {
    renewed(world, held).await.unwrap_or(Done::Later)
}

async fn renewed(world: &impl World, held: &Login) -> Result<Done, Away> {
    let in_store = world.look().await?;
    match (in_store.filter(|one| one.is_after(held)), &held.claim) {
        (Some(newer), _) => Ok(kept(world, newer).await),
        (None, Some(name)) => followed(world, held, name.clone()).await,
        (None, None) => Ok(Done::Later),
    }
}

/// Go from the file `name` to the one that it names, up to the first that nobody has made.
async fn followed(world: &impl World, held: &Login, mut name: String) -> Result<Done, Away> {
    // The claims without a result that this one is made in place of.
    let mut over = Vec::new();
    for _ in 0..MOST {
        let Some(found) = world.read(&name).await? else {
            return claimed(world, held, &name, &over).await;
        };
        let is_open = found.claim.came == Came::Nothing;
        let next = match of_another(world, held, &name, found).await {
            Next::Done(done) => return Ok(done),
            Next::Claim(next) => next,
        };
        let before = std::mem::replace(&mut name, next);
        if is_open {
            over.push(before);
        }
    }
    Ok(Done::Later)
}

async fn kept(world: &impl World, login: Login) -> Done {
    world.keep(&login).await;
    match &login.ended {
        Some(why) => Done::Ended(why.clone()),
        None => Done::Newer(login),
    }
}

/// Where to go on.
enum Next {
    Done(Done),
    /// With this file.
    Claim(String),
}

/// Make the file `name`, and ask the company if it is this machine that made it.
async fn claimed(
    world: &impl World,
    held: &Login,
    name: &str,
    over: &[String],
) -> Result<Done, Away> {
    // Before the claim: who cannot reach the company has nothing to claim.
    let line = world.reach().await?;
    let [next, attempt] = world.fresh().await?;
    let claim = Claim {
        by: world.me().to_owned(),
        attempt,
        next,
        came: Came::Nothing,
    };
    // Before the file is made: its answer may take as long as it likes.
    let since = world.now();
    if !is_mine(world, name, &claim).await? {
        return Ok(Done::Later);
    }
    let name = name.to_owned();
    let turn = Turn { since, name, claim };
    for name in over {
        let came = world
            .read(name)
            .await
            .map(|found| found.map(|f| f.claim.came));
        if came != Ok(Some(Came::Nothing)) {
            return Ok(given_up(world, &turn).await);
        }
    }
    Ok(asked(world, held, turn, line).await)
}

async fn is_mine(world: &impl World, name: &str, claim: &Claim) -> Result<bool, Away> {
    if let Ok(is_made) = world.make(name, claim).await {
        return Ok(is_made);
    }
    // Without an answer it may have been made all the same.
    let found = world.read(name).await?;
    Ok(found.is_some_and(|found| found.claim.attempt == claim.attempt))
}

/// What becomes of `held` where another machine made the file, or this one in an earlier life.
async fn of_another(world: &impl World, held: &Login, name: &str, found: Found) -> Next {
    let Found { claim, age_ms } = found;
    match &claim.came {
        Came::GivenUp => return Next::Claim(claim.next),
        Came::Refused(why) => {
            return Next::Done(refused(world, held, why.clone()).await);
        }
        Came::Login { sealed, to } => {
            if let Some(login) = world.open(sealed) {
                if world.is_short(to) {
                    left(world, name, &claim, world.seal(&login)).await;
                }
                return Next::Done(kept(world, login).await);
            }
        }
        Came::Nothing => {}
    }
    let theirs = world.ask(&claim.by).await;
    if let Some(login) = theirs.filter(|login| login.is_after(held)) {
        return Next::Done(kept(world, login).await);
    }
    let is_lost = claim.came == Came::Nothing && age_ms >= QUIET_MS;
    if is_lost && share_left(held, world.now()) <= LAST {
        return Next::Claim(claim.next);
    }
    Next::Done(Done::Later)
}

/// Which part of the life of its token is left, in hundredths.
#[must_use]
pub fn share_left(login: &Login, now: i64) -> i64 {
    let life = i128::from(login.until_ms) - i128::from(login.from_ms);
    let left = i128::from(login.until_ms) - i128::from(now);
    (left * 100 / life.max(1)).clamp(0, 100) as i64
}

/// Leave in the file what came of the claim. Where Shelf is not reached, the machine that has the
/// login still tells the others.
pub(super) async fn left(world: &impl World, name: &str, claim: &Claim, came: Option<Came>) {
    let Some(came) = came else {
        return;
    };
    let claim = Claim {
        came,
        ..claim.clone()
    };
    let _ = world.write(name, &claim).await;
}

pub(super) async fn refused(world: &impl World, held: &Login, why: String) -> Done {
    let ended = Some(why);
    let login = held.clone();
    kept(world, Login { ended, ..login }).await
}

/// Write into its file a login that this machine has and whose file is still empty: it ended, or
/// Google did, in between.
pub async fn file(world: &impl World, held: &Login) -> Result<(), Away> {
    let Some(name) = &held.came_by else {
        return Ok(());
    };
    if let Some(found) = world.read(name).await?
        && found.claim.came == Came::Nothing
        && found.claim.by == world.me()
    {
        left(world, name, &found.claim, world.seal(held)).await;
    }
    Ok(())
}

#[cfg(test)]
#[path = "claim_tests.rs"]
mod tests;
