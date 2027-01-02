//! One login of the fleet that this machine renews: with the claims at Google, by which its
//! machines agree on who does it, or as the leader alone.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

use super::offsite::looked_into;
use super::renew::QUARTER;
use super::share::Kept;
use super::{Links, pool};
use crate::accounts::company::Lineage;
use crate::fleet::age;
use crate::fleet::claim::{
    self, Answer, Away, Came, Claim, Company, Done, Found, Machine, Shelf, share_left,
};
use crate::fleet::cloud::For;
use crate::fleet::entries::{Key, Login};
use crate::fleet::google::Fault;
use crate::fleet::logins;
use crate::fleet::members::Member;
use crate::fleet::offsite::Offsite;
use crate::model::cipher;
use crate::model::paths::hex;
use crate::model::time::now_ms;
use crate::router::server::Router;

/// One login on this machine, about to be renewed.
pub(super) struct At {
    links: Arc<Links>,
    router: Arc<Router>,
    kept: Arc<Kept>,
    key: Key,
    /// The sign-in that it comes from, as this machine counts it.
    sign_in: i64,
    lineage: Lineage,
}

/// `login` as the one that comes after what a machine has, by whose count its `sign_in` was then: the
/// account may have been given another name since, and a sign-in counts from there.
fn after(login: Login, sign_in: i64) -> Login {
    Login {
        sign_in: login.sign_in.max(sign_in),
        ..login
    }
}

impl At {
    /// `None`: nothing renews it.
    pub(super) fn of(
        links: &Arc<Links>,
        router: &Arc<Router>,
        kept: &Arc<Kept>,
        (key, held): (&Key, &Login),
    ) -> Option<Self> {
        Some(Self {
            links: Arc::clone(links),
            router: Arc::clone(router),
            kept: Arc::clone(kept),
            key: key.clone(),
            sign_in: held.sign_in,
            lineage: Lineage::of(key.kind, &held.grant)?,
        })
    }

    async fn keep(&self, login: Login) {
        let (home, key) = (self.links.home.clone(), self.key.clone());
        let kept = pool::blocking(move || logins::keep(&home, &key, &login)).await;
        if let Err(why) = kept {
            tracing::error!(key = %self.key, %why, "a renewed login was not kept on this machine");
        }
        self.links.read_again(&self.router).await;
    }

    /// Without a place at Google there are no claims: the leader renews, and nobody beside it.
    pub(super) async fn alone(&self, held: Login) -> Done {
        if self.lineage.reach().await.is_err() {
            return Done::Later;
        }
        let ended = match self.lineage.renew().await {
            Answer::Unclear => return Done::Later,
            Answer::Refused(why) => why,
            Answer::New {
                grant,
                from_ms,
                until_ms,
            } => {
                let login = Login {
                    grant,
                    from_ms,
                    until_ms,
                    renewed: held.renewed + 1,
                    claim: None,
                    came_by: None,
                    ..held
                };
                self.keep(login.clone()).await;
                return Done::Newer(login);
            }
        };
        let is = Login {
            ended: Some(ended.clone()),
            ..held
        };
        self.keep(is).await;
        Done::Ended(ended)
    }

    /// The login is from before `offsite`. The file for its renewal is agreed on first, and
    /// counts once it is in the store there.
    pub(super) async fn gives_it_a_claim(&self, offsite: &Offsite, held: Login) -> Done {
        if let Ok(claim) = offsite.depot.fresh(For::Claim).await {
            let claim = Some(claim);
            self.keep(Login { claim, ..held }).await;
        }
        Done::Later
    }
}

/// The same, with the folder by which the machines agree.
pub(super) struct World {
    at: At,
    offsite: Arc<Offsite>,
    /// Whether the last answer of Google was one by which the machines cannot agree at all.
    is_of_no_use: AtomicBool,
}

impl World {
    pub(super) const fn of(at: At, offsite: Arc<Offsite>) -> Self {
        let is_of_no_use = AtomicBool::new(false);
        Self {
            at,
            offsite,
            is_of_no_use,
        }
    }

    fn heard<T>(&self, answer: Result<T, Fault>) -> Result<T, Away> {
        let fault = answer.as_ref().err();
        let is_of_no_use = fault.is_some_and(Fault::is_for_all);
        self.is_of_no_use.store(is_of_no_use, Ordering::Relaxed);
        self.at.links.folder_says(fault.map(ToString::to_string));
        answer.map_err(|_| Away)
    }

    /// Renew by the claims. Where Google answers and lets no machine agree with another, the leader goes
    /// on without them before the login ends, unless another machine in reach has a later one. It waits
    /// when nothing answers, and when this machine alone is refused: then the others may be at it.
    pub(super) async fn renewed(self, held: Login) -> Done {
        let done = claim::renew(&self, &held).await;
        let is_last = share_left(&held, now_ms()) <= QUARTER;
        let is_cut = self.is_of_no_use.load(Ordering::Relaxed) && self.at.links.leads();
        if done != Done::Later || !is_last || !is_cut {
            return done;
        }
        match self.ask("").await.filter(|theirs| theirs.is_after(&held)) {
            Some(newer) => Done::Newer(newer),
            None => self.at.alone(held).await,
        }
    }
}

impl Shelf for World {
    async fn look(&self) -> Result<Option<Login>, Away> {
        let there = self.heard(self.offsite.stores().await)?;
        let At {
            links, kept, key, ..
        } = &self.at;
        if there.is_empty() && links.leads() {
            links.look_there_again();
        }
        let entries = looked_into(kept, &there).await.map_err(Fault::Odd);
        let entries = self.heard(entries)?;
        // Until the leader has brought it there, the others may not know of the claim.
        let there: Login = entries.get(key).ok_or(Away)?;
        let there = after(there, self.at.sign_in);
        let mine: Login = kept.held.entries.get(key).ok_or(Away)?;
        let is_agreed = mine.is_after(&there) || mine.claim == there.claim;
        if there.is_after(&mine) {
            return Ok(Some(there));
        }
        is_agreed.then_some(None).ok_or(Away)
    }

    async fn fresh(&self) -> Result<[String; 2], Away> {
        let name = self.heard(self.offsite.depot.fresh(For::Claim).await)?;
        let attempt = cipher::random::<16>().map_err(|_| Away)?;
        Ok([name, hex(&attempt)])
    }

    async fn make(&self, name: &str, claim: &Claim) -> Result<bool, Away> {
        self.heard(self.offsite.claims(name, claim).await)
    }

    async fn read(&self, name: &str) -> Result<Option<Found>, Away> {
        self.heard(self.offsite.claim(name).await)
    }

    async fn write(&self, name: &str, claim: &Claim) -> Result<(), Away> {
        self.heard(self.offsite.write(name, claim).await)
    }
}

impl Company for World {
    type Line = ();

    async fn reach(&self) -> Result<(), Away> {
        self.at.lineage.reach().await
    }

    async fn renew(&self, (): (), _: &Value) -> Answer {
        self.at.lineage.renew().await
    }
}

impl World {
    /// The machines of the fleet as they are now.
    fn members(&self) -> Vec<(String, Member)> {
        let now = self.at.links.kept();
        let kept = now.as_ref().unwrap_or(&self.at.kept);
        kept.held.entries.members()
    }
}

impl Machine for World {
    fn me(&self) -> &str {
        &self.at.kept.store.keys.id
    }

    fn now(&self) -> i64 {
        now_ms()
    }

    fn seal(&self, login: &Login) -> Option<Came> {
        let members = self.members();
        let to: Vec<_> = members.iter().filter_map(|(_, m)| m.recipient()).collect();
        let file = age::seal(&serde_json::to_vec(login).ok()?, &to)?;
        Some(Came::Login {
            sealed: STANDARD.encode(file),
            to: members.into_iter().map(|(id, _)| id).collect(),
        })
    }

    fn open(&self, sealed: &str) -> Option<Login> {
        let file = STANDARD.decode(sealed).ok()?;
        let plain = age::open(&file, &self.at.kept.store.keys.identity).ok()?;
        let login = serde_json::from_slice(&plain).ok()?;
        Some(after(login, self.at.sign_in))
    }

    fn is_short(&self, to: &[String]) -> bool {
        self.members().iter().any(|(id, _)| !to.contains(id))
    }

    /// What another machine has comes by the store within a second, so this one's is read anew.
    async fn ask(&self, _: &str) -> Option<Login> {
        self.at.links.read_again(&self.at.router).await;
        self.at.links.kept()?.held.entries.get(&self.at.key)
    }

    async fn keep(&self, login: &Login) {
        self.at.keep(login.clone()).await;
    }
}
