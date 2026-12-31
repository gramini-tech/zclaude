//! The leader keeps the fleet's store in the owner's Google Drive, so that a machine which is
//! alone finds what the others did, and a fleet can be picked up when all its machines are off.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;

use super::inbox::Known;
use super::share::Kept;
use super::{Links, pool};
use crate::fleet::entries::{Entries, Kind};
use crate::fleet::google::{Fault, SignIn};
use crate::fleet::offsite::{Offsite, There};
use crate::fleet::store::{Sealed, Trouble, version};
use crate::model::time::now_ms;
use crate::router::server::Router;

/// How often it is tried again, and how often a leader sees whether another one wrote there.
const AGAIN: Duration = Duration::from_secs(60);

/// What this machine knows of the folder.
#[derive(Default)]
pub(super) struct Folder {
    is: Option<Arc<Offsite>>,
    /// The version that was put there, and when.
    kept: Option<((u64, u64), i64)>,
    fault: Option<String>,
    /// The list of shared files that was put there with all that is in it.
    pub(super) files: Option<String>,
    /// Which file has what of the chat.
    pub(super) talk: Option<Known>,
    /// A sign-in by which a fleet is about to be picked up.
    pub(super) picking: Option<SignIn>,
}

impl Folder {
    /// For the people at a deck.
    pub(super) fn said(&self) -> Value {
        let Some(is) = &self.is else {
            return Value::Null;
        };
        json!({
            "email": is.drive.google.sign_in().email,
            "kept_ms": self.kept.map(|(_, at)| at),
            "fault": self.fault,
        })
    }
}

impl Links {
    pub(super) fn folder(&self) -> std::sync::MutexGuard<'_, Folder> {
        self.folder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The fleet's folder, where the owner signed in to Google.
    pub(super) fn offsite(&self) -> Option<Arc<Offsite>> {
        let kept = self.kept()?;
        let sign_in: SignIn = kept.held.entries.get(&Kind::Google.alone())?;
        let fleet = kept.held.head.fleet.clone();
        let is_same =
            |is: &Arc<Offsite>| *is.drive.google.sign_in() == sign_in && is.fleet == fleet;
        let known = self.folder().is.clone().filter(is_same);
        known.or_else(|| self.opened(sign_in, fleet))
    }

    fn opened(&self, sign_in: SignIn, fleet: String) -> Option<Arc<Offsite>> {
        let drive = self.drive_of(sign_in).ok()?;
        let is = Arc::new(Offsite { drive, fleet });
        *self.folder() = Folder {
            is: Some(Arc::clone(&is)),
            ..Folder::default()
        };
        Some(is)
    }

    /// Another machine may have written there while this one was asleep or away.
    pub(super) fn look_there_again(&self) {
        let mut folder = self.folder();
        folder.kept = None;
        folder.talk = None;
        drop(folder);
        self.renewed.send_replace(());
    }

    /// Say why the folder does not serve, or that it does again.
    pub(super) fn folder_says(&self, fault: Option<String>) {
        let mut folder = self.folder();
        if folder.fault != fault {
            if let Some(why) = &fault {
                tracing::warn!(%why, "the fleet's folder in Google Drive");
            }
            folder.fault = fault;
        }
    }

    /// As long as this machine leads, bring each new version of the store there.
    pub(super) async fn keep_offsite(self: Arc<Self>, router: Arc<Router>) {
        let mut renewed = self.renewed.subscribe();
        loop {
            renewed.mark_unchanged();
            let said = said_more(self.inbox().map(|chat| chat.grew()));
            let since = Instant::now();
            self.brings(&router).await;
            tokio::select! {
                // The first change goes at once, for it may be a new machine; others come in groups.
                _ = renewed.changed() => tokio::time::sleep_until(since + self.pace.gather).await,
                () = said => tokio::time::sleep_until(since + self.pace.gather).await,
                () = tokio::time::sleep(AGAIN) => {}
            }
        }
    }

    pub(super) fn leads(&self) -> bool {
        self.leader().is_some() && self.leader() == self.me()
    }

    async fn brings(self: &Arc<Self>, router: &Arc<Router>) {
        if let Some(offsite) = self.offsite().filter(|_| self.leads()) {
            let done = async {
                self.brought(&offsite, router).await?;
                self.seals_anew(router).await?;
                // Neither waits for what keeps the other one back.
                let (files, talk) =
                    tokio::join!(self.brings_files(&offsite), self.brings_talk(&offsite));
                files.and(talk)
            };
            let done = done.await;
            self.folder_says(done.err());
        }
    }

    /// Bring the store there if it is another one than was brought last. What another leader put
    /// there meanwhile comes into it first.
    async fn brought(
        self: &Arc<Self>,
        offsite: &Offsite,
        router: &Arc<Router>,
    ) -> Result<(), String> {
        let kept = self.kept_or()?;
        let was = self.folder().kept.map(|(version, _)| version);
        if was == Some(version(&kept.held.head)) {
            return Ok(());
        }
        let (there, theirs) = read(offsite, &kept).await?;
        let (sealed, locked) = self.led(router, &kept, theirs).await?;
        let put = offsite.keep(&there, &sealed, locked.as_deref()).await;
        put.map_err(|fault| said(&fault))?;
        self.folder().kept = Some((version(&sealed.head), now_ms()));
        Ok(())
    }

    /// This machine's store as the leader has it with `theirs` in it, and the key that opens it
    /// behind the passphrase.
    async fn led(
        self: &Arc<Self>,
        router: &Arc<Router>,
        kept: &Kept,
        theirs: Entries,
    ) -> Result<(Sealed, Option<String>), String> {
        let term = self.term_of(&kept.store.keys.id);
        let term = term.ok_or("this machine does not lead any more")?;
        let made = self.with_store(router, move |store| {
            store.lead(term, theirs)?;
            let recovery = store.held()?.entries.recovery();
            Ok((store.sealed()?, recovery.map(|recovery| recovery.locked)))
        });
        made.await
    }
}

/// Wait until something is said in the inbox.
async fn said_more(grew: Option<watch::Receiver<()>>) {
    match grew {
        Some(mut grew) => drop(grew.changed().await),
        None => std::future::pending().await,
    }
}

pub(super) fn said(fault: &Fault) -> String {
    fault.to_string()
}

/// The stores that are there, and what is in them.
async fn read(offsite: &Offsite, kept: &Arc<Kept>) -> Result<(Vec<There>, Entries), String> {
    let there = offsite.stores().await.map_err(|fault| said(&fault))?;
    let theirs = looked_into(kept, &there).await?;
    Ok((there, theirs))
}

/// What is in the stores `there`, together.
pub(super) async fn looked_into(kept: &Arc<Kept>, there: &[There]) -> Result<Entries, String> {
    let (kept, there) = (Arc::clone(kept), there.to_vec());
    let all = pool::blocking(move || {
        let mut all = Entries::default();
        for one in &there {
            all.merge(kept.store.look_into(&one.sealed)?);
        }
        Ok::<_, Trouble>(all)
    });
    let all = all.await;
    all.map_err(|why| format!("the fleet's store in Google Drive is not taken: {why}"))
}
