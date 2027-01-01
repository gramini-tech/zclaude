//! What the fleet has in the owner's Firestore: its sealed store, so that it can be picked up
//! when no machine is left, and the claims by which its machines renew logins. One sign-in to
//! Google holds as many fleets as there are.

use serde_json::{Value, json};

use super::claim::{Claim, Found};
use super::cloud::account::{Done, Fault, SignIn};
use super::cloud::{Cloud, For, fresh};
use super::store::Sealed;

const STORE: &str = "store";
const CLAIM: &str = "claim";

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

/// Every fleet that whoever signed in has there, with its stores.
///
/// # Errors
///
/// Firestore did not give them all.
pub async fn fleets(cloud: &Cloud) -> Done<Vec<There>> {
    let mut all = Vec::new();
    for fleet in cloud.all().await? {
        let is = cloud.account.sign_in().clone();
        all.extend(Offsite::of(is, fleet.id)?.stores().await?);
    }
    Ok(all)
}

/// One fleet's part of it.
pub struct Offsite {
    pub cloud: Cloud,
    /// The fleet's id.
    pub fleet: String,
}

impl Offsite {
    /// # Errors
    ///
    /// This system has no way to the web.
    pub fn of(is: SignIn, fleet: String) -> Done<Self> {
        let cloud = Cloud::new(is, fleet.clone())?;
        Ok(Self { cloud, fleet })
    }

    /// The fleet's stores there: one, but for two leaders who both made the first one. A file that is
    /// none is passed over.
    ///
    /// # Errors
    ///
    /// Firestore did not give them.
    pub async fn stores(&self) -> Done<Vec<There>> {
        let mut all = Vec::new();
        for file in self.cloud.named(STORE).await? {
            let text = self.cloud.read(&file).await?;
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
            self.cloud.is_called(name).await?;
        }
        let Some((first, others)) = there.split_first() else {
            let id = fresh(For::File)?;
            let made = self.cloud.make(&id, STORE, text.as_bytes());
            return made.await.map(drop);
        };
        self.cloud.write(&first.file, text.into()).await?;
        for other in others {
            self.cloud.remove(&other.file).await?;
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
            self.cloud.remove(&there.file).await?;
        }
        for what in Shared::ALL {
            for file in self.cloud.named(what.0).await? {
                self.cloud.remove(&file).await?;
            }
        }
        self.cloud.is_gone().await
    }

    /// # Errors
    ///
    /// Firestore did not say whether it was made.
    pub async fn claims(&self, name: &str, claim: &Claim) -> Done<bool> {
        self.cloud
            .make(name, CLAIM, json!(claim).to_string().as_bytes())
            .await
    }

    /// The claim in the file `name`. One that is not read is nobody's result.
    ///
    /// # Errors
    ///
    /// Firestore did not say.
    pub async fn claim(&self, name: &str) -> Done<Option<Found>> {
        let Some((text, age_ms)) = self.cloud.read_aged(name).await? else {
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
        self.cloud
            .write(name, json!(claim).to_string().into())
            .await
    }
}
