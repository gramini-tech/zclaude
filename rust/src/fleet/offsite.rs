//! What the fleet has at Google, in the owner's own account: its sealed store, so that it can be picked up
//! when no machine is left, and the claims by which its machines renew logins. One sign-in to
//! Google holds as many fleets as there are.

use serde_json::{Value, json};

use super::claim::{Claim, Found};
use super::cloud::For;
use super::depot::{Depot, SignIn};
use super::google::{Done, Fault};
use super::store::Sealed;

pub(super) const STORE: &str = "store";
pub(super) const CLAIM: &str = "claim";

/// What a file holds of all that the fleet's machines share beside the store: how it is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shared(pub &'static str);

impl Shared {
    /// The list of the files.
    pub const LIST: Self = Self("files");
    /// What is in many of them.
    pub const PACK: Self = Self("pack");
    /// What there is of the chat, one for each month.
    pub const TALK: Self = Self("talk");
    /// Some lines of it, or a picture.
    pub const TOLD: Self = Self("told");

    const ALL: [Self; 4] = [Self::LIST, Self::PACK, Self::TALK, Self::TOLD];
}

/// A store of a fleet as it lies there.
#[derive(Debug, Clone, PartialEq)]
pub struct There {
    pub file: String,
    pub sealed: Sealed,
    /// The key that opens it, behind the fleet's passphrase.
    pub locked: Option<String>,
}

/// Every store that is in files of that name at `depot`. A file that is none is passed over.
async fn stores_in(depot: &Depot) -> Done<Vec<There>> {
    let mut all = Vec::new();
    for file in depot.named(STORE).await? {
        let text = depot.read(&file).await?;
        let read = text.and_then(|text| serde_json::from_slice::<Value>(&text).ok());
        let Some(read) = read else { continue };
        let locked = read.get("locked").and_then(Value::as_str);
        let sealed = Sealed::from_text(&read);
        all.extend(sealed.map(|sealed| There {
            file,
            sealed,
            locked: locked.map(ToOwned::to_owned),
        }));
    }
    Ok(all)
}

/// Every fleet that whoever signed in has there, with its stores.
///
/// # Errors
///
/// Google did not give them all.
pub async fn fleets(is: &SignIn) -> Done<Vec<There>> {
    let depot = Depot::of(is.clone(), String::new())?;
    let Depot::Cloud(cloud) = &depot else {
        return stores_in(&depot).await;
    };
    let mut all = Vec::new();
    for fleet in cloud.all().await? {
        all.extend(Offsite::of(is.clone(), fleet.id)?.stores().await?);
    }
    Ok(all)
}

/// One fleet's part of it.
pub struct Offsite {
    pub depot: Depot,
    pub is: SignIn,
    /// The fleet's id.
    pub fleet: String,
}

impl Offsite {
    /// # Errors
    ///
    /// This system has no way to the web.
    pub fn of(is: SignIn, fleet: String) -> Done<Self> {
        let depot = Depot::of(is.clone(), fleet.clone())?;
        Ok(Self { depot, is, fleet })
    }

    /// The fleet's stores there: one, but for two leaders who both made the first one.
    ///
    /// # Errors
    ///
    /// Google did not give them.
    pub async fn stores(&self) -> Done<Vec<There>> {
        let mut all = stores_in(&self.depot).await?;
        all.retain(|there| there.sealed.head.fleet == self.fleet);
        Ok(all)
    }

    /// Put `sealed` in the place of all of `there`.
    ///
    /// # Errors
    ///
    /// It is not there; what was before still is.
    pub async fn keep(&self, there: &[There], sealed: &Sealed, locked: Option<&str>) -> Done<()> {
        let text = sealed.to_text(json!({ "locked": locked })).to_string();
        let name = &sealed.head.name;
        if there
            .first()
            .is_none_or(|one| one.sealed.head.name != *name)
        {
            self.depot.is_called(name).await?;
        }
        let Some((first, others)) = there.split_first() else {
            let id = self.depot.fresh(For::File).await?;
            let made = self.depot.make(&id, STORE, text.as_bytes());
            return made.await.map(drop);
        };
        self.depot.write(&first.file, text.into()).await?;
        for other in others {
            self.depot.remove(&other.file).await?;
        }
        Ok(())
    }

    /// Remove the fleet's stores and its files. The claims stay, which say nothing without them: a machine that
    /// comes back must not find a name free that was taken.
    ///
    /// # Errors
    ///
    /// Not all of them are gone.
    pub async fn erase(&self) -> Done<()> {
        for there in self.stores().await? {
            self.depot.remove(&there.file).await?;
        }
        for what in Shared::ALL {
            for file in self.depot.named(what.0).await? {
                self.depot.remove(&file).await?;
            }
        }
        self.depot.is_gone().await
    }

    /// # Errors
    ///
    /// Google did not say whether it was made.
    pub async fn claims(&self, name: &str, claim: &Claim) -> Done<bool> {
        self.depot
            .make(name, CLAIM, json!(claim).to_string().as_bytes())
            .await
    }

    /// The claim in the file `name`. One that is not read is nobody's result.
    ///
    /// # Errors
    ///
    /// Google did not say.
    pub async fn claim(&self, name: &str) -> Done<Option<Found>> {
        let Some((text, age_ms)) = self.depot.read_aged(name).await? else {
            return Ok(None);
        };
        let claim = serde_json::from_slice(&text);
        let claim = claim.map_err(|why| Fault::Odd(format!("a claim: {why}")))?;
        Ok(Some(Found { claim, age_ms }))
    }

    /// # Errors
    ///
    /// It was not written.
    pub async fn write(&self, name: &str, claim: &Claim) -> Done<()> {
        self.depot
            .write(name, json!(claim).to_string().into())
            .await
    }
}
