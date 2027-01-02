//! The daemon renews the logins of the fleet, for everybody on this machine who needs one: the
//! leader at half the life of a token, any other machine when that did not happen.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use super::Links;
use super::renewal::{At, World};
use super::share::Kept;
use crate::accounts::company;
use crate::fleet::claim::{self, Done, share_left};
use crate::fleet::entries::{Key, Kind, Login, NEVER};
use crate::fleet::logins::{self, Wanted};
use crate::fleet::offsite::Offsite;
use crate::model::pool;
use crate::model::time::now_ms;
use crate::router::server::Router;

/// How often it is looked which logins are due.
const LOOK: Duration = Duration::from_secs(60);
/// The hundredths of a token's life at which it is renewed, by the leader and by any other.
const HALF: i64 = 50;
pub(super) const QUARTER: i64 = 25;

/// One renewal at a time of each login.
#[derive(Default)]
pub(super) struct Turns(std::sync::Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>);

impl Turns {
    fn of(&self, key: &Key) -> Arc<tokio::sync::Mutex<()>> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(all.entry(key.clone()).or_default())
    }
}

/// The logins that the store of `kept` has, and what renews each.
fn all_of(kept: &Kept) -> Vec<(Key, Login)> {
    let entries = &kept.held.entries;
    let of = |kind: Kind| {
        let all = entries.all::<Login>(kind);
        all.map(move |(name, login)| (kind.of(name), login))
    };
    of(Kind::Login).chain(of(Kind::McpLogin)).collect()
}

impl Links {
    pub(super) async fn renew_logins(self: Arc<Self>, router: Arc<Router>) {
        let mut wanted = logins::renews(&self.home);
        // Whose files are known to have what came of them.
        let filed = Arc::new(tokio::sync::Mutex::new(BTreeSet::new()));
        let mut look = tokio::time::interval(LOOK);
        loop {
            tokio::select! {
                Some(wanted) = wanted.recv() => {
                    let (links, router) = (Arc::clone(&self), Arc::clone(&router));
                    tokio::spawn(async move {
                        let Wanted { key, held, done } = wanted;
                        links.renew(&router, &key, &held).await;
                        // Whoever asked may have given up.
                        let _ = done.try_send(());
                    });
                }
                _ = look.tick() => {
                    // One that hangs holds up nobody who asks meanwhile.
                    let (links, router) = (Arc::clone(&self), Arc::clone(&router));
                    let filed = Arc::clone(&filed);
                    tokio::spawn(async move {
                        let Ok(mut filed) = filed.try_lock() else {
                            return;
                        };
                        links.renew_the_due(&router).await;
                        links.file(&mut filed, &router).await;
                    });
                }
            }
        }
    }

    /// Renew each login that is near enough to its end.
    pub(super) async fn renew_the_due(self: &Arc<Self>, router: &Arc<Router>) {
        let Some(kept) = self.kept() else {
            return;
        };
        let (now, least) = (now_ms(), if self.leads() { HALF } else { QUARTER });
        let outside = kept.held.entries.known_outside();
        let is_due = |(key, login): &(Key, Login)| {
            let is_old = login.until_ms != NEVER && share_left(login, now) <= least;
            // One machine is enough to shut out another that was taken out.
            let is_known = self.leads() && outside.iter().any(|(known, _)| known == key);
            login.ended.is_none() && (is_old || is_known)
        };
        let due = all_of(&kept).into_iter().filter(is_due);
        let done = due.map(|(key, login)| async move { self.renew(router, &key, &login).await });
        futures_util::future::join_all(done).await;
    }

    /// Bring a login later than `held` to `key`, if there is one to be had now.
    async fn renew(self: &Arc<Self>, router: &Arc<Router>, key: &Key, held: &Login) {
        let turn = self.turns.of(key);
        let _one = turn.lock().await;
        if let Some((at, held)) = self.at(router, key, held) {
            let done = self.renewed_at(at, held).await;
            told(key, &done);
            if let Done::Newer(login) = done {
                self.look_at_the_plan(router, key, login).await;
            }
        }
    }

    /// A plan can change between two sign-ins, and how much an account can take with it.
    async fn look_at_the_plan(self: &Arc<Self>, router: &Arc<Router>, key: &Key, login: Login) {
        let (home, at) = (self.home.clone(), key.clone());
        let look = move || {
            let grant = company::with_the_plan_of_now(&login.grant)?;
            logins::keep(&home, &at, &Login { grant, ..login }).ok()
        };
        if pool::blocking(look).await == Some(true) {
            self.read_again(router).await;
        }
    }

    /// The login at `key` as one to be renewed. `None`: it was meanwhile, or has ended, or nothing
    /// renews it.
    fn at(self: &Arc<Self>, router: &Arc<Router>, key: &Key, held: &Login) -> Option<(At, Login)> {
        let kept = self.kept()?;
        let now: Login = kept.held.entries.get(key)?;
        let is_same = !now.is_after(held) && now.ended.is_none();
        let at = is_same.then(|| At::of(self, router, &kept, (key, &now)))?;
        Some((at?, now))
    }

    async fn renewed_at(&self, at: At, held: Login) -> Done {
        // A sign-in to Google that has ended serves no machine: it is as if there were no folder.
        let offsite = self.offsite();
        let offsite = offsite.filter(|offsite| !offsite.depot.signed().has_ended());
        let here = |offsite: &Arc<Offsite>| {
            let claim = held.claim.as_ref();
            claim.is_some_and(|claim| offsite.depot.is_for_a_claim(claim))
        };
        let has_claim = offsite.as_ref().is_some_and(here);
        match (offsite, has_claim) {
            (Some(offsite), true) => World::of(at, offsite).renewed(held).await,
            (Some(offsite), false) if self.leads() => at.gives_it_a_claim(&offsite, held).await,
            (None, _) if self.leads() => at.alone(held).await,
            // The leader has to go first.
            _ => Done::Later,
        }
    }

    /// Put into its file each login that this machine got and could not put there.
    async fn file(self: &Arc<Self>, filed: &mut BTreeSet<String>, router: &Arc<Router>) {
        let Some((kept, offsite)) = self.kept().zip(self.offsite()) else {
            return;
        };
        let is_left = |(_, held): &(Key, Login)| {
            let came_by = held.came_by.as_ref();
            came_by.is_some_and(|name| !filed.contains(name))
        };
        let left = all_of(&kept).into_iter().filter(is_left);
        let tried = left.filter_map(|(key, held)| {
            let at = At::of(self, router, &kept, (&key, &held))?;
            let offsite = Arc::clone(&offsite);
            Some(async move {
                let done = claim::file(&World::of(at, offsite), &held).await;
                done.ok().and(held.came_by)
            })
        });
        let done = futures_util::future::join_all(tried).await;
        filed.extend(done.into_iter().flatten());
    }
}

fn told(key: &Key, done: &Done) {
    match done {
        Done::Newer(_) => tracing::info!(%key, "a login was renewed"),
        Done::Ended(why) => tracing::warn!(%key, %why, "a login has ended"),
        Done::Later => tracing::info!(%key, "a login is renewed later"),
    }
}
