//! A machine's turn: it has made the claim's file, and asks the company for a new login.

use super::claim::{Answer, Came, Claim, Done, TURN_MS, World, left, refused};
use super::entries::Login;

/// A claim that was made, for as long as it holds.
pub struct Turn {
    pub since: i64,
    pub name: String,
    pub claim: Claim,
}

impl Turn {
    fn is_on(&self, now: i64) -> bool {
        (0..TURN_MS).contains(&(now - self.since))
    }

    /// The login that comes after `held`, if the company gave one.
    fn after(&self, held: &Login, answer: &Answer) -> Option<Login> {
        let Answer::New {
            grant,
            from_ms,
            until_ms,
        } = answer
        else {
            return None;
        };
        Some(Login {
            grant: grant.clone(),
            until_ms: *until_ms,
            from_ms: *from_ms,
            sign_in: held.sign_in,
            renewed: held.renewed + 1,
            claim: Some(self.claim.next.clone()),
            came_by: Some(self.name.clone()),
            ended: None,
        })
    }
}

/// Say that the company was not asked. Where Firestore does not hear it, the claim is taken over in
/// its time.
pub async fn given_up(world: &impl World, turn: &Turn) -> Done {
    left(world, &turn.name, &turn.claim, Some(Came::GivenUp)).await;
    Done::Later
}

/// Ask the company, if there is still time.
pub async fn asked<W: World>(world: &W, held: &Login, turn: Turn, line: W::Line) -> Done {
    // Nothing may come between this look at the clock and the asking.
    if !turn.is_on(world.now()) {
        return given_up(world, &turn).await;
    }
    let mut answer = world.renew(line, &held.grant).await;
    if answer == Answer::Unclear {
        answer = asked_again(world, held, &turn).await;
    }
    if let Some(login) = turn.after(held, &answer) {
        // Its own disk comes first: whatever happens next, the login is there.
        world.keep(&login).await;
        left(world, &turn.name, &turn.claim, world.seal(&login)).await;
        return Done::Newer(login);
    }
    let Answer::Refused(why) = answer else {
        return Done::Later;
    };
    let came = Came::Refused(why.clone());
    left(world, &turn.name, &turn.claim, Some(came)).await;
    refused(world, held, why).await
}

/// The first may never have arrived, and then this saves the login. If it did, the login is lost,
/// and this says so now.
async fn asked_again<W: World>(world: &W, held: &Login, turn: &Turn) -> Answer {
    match world.reach().await {
        Ok(line) if turn.is_on(world.now()) => world.renew(line, &held.grant).await,
        _ => Answer::Unclear,
    }
}
