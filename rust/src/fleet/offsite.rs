//! What the fleet has in the owner's Google Drive: its sealed store, so that it can be picked up
//! when no machine is left, and the claims by which its machines renew logins. One sign-in to
//! Google holds as many fleets as there are.

use serde_json::{Value, json};

use super::claim::{Claim, Found};
use super::drive::Drive;
use super::google::Fault;
use super::store::Sealed;

type Done<T> = Result<T, Fault>;

/// What every file with a fleet's store is called; what it is a store of stands in it.
const STORE: &str = "cdeck-fleet";
const CLAIM: &str = "cdeck-claim";

/// What a file holds of all that the fleet's machines share beside the store: how it is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shared(&'static str);

impl Shared {
    /// The list of the files.
    pub const LIST: Self = Self("cdeck-files");
    /// What is in many of them.
    pub const PACK: Self = Self("cdeck-pack");
    /// What there is of the chat, one for each month.
    pub const TALK: Self = Self("cdeck-talk");
    /// Some lines of it, or a picture.
    pub const TOLD: Self = Self("cdeck-told");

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

/// Every fleet in the folder of `drive`. A file that is none is passed over.
///
/// # Errors
///
/// Drive did not give them all.
pub async fn fleets(drive: &Drive) -> Done<Vec<There>> {
    let mut all = Vec::new();
    for file in drive.named(STORE).await? {
        let text = drive.read(&file).await?;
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

/// One fleet's part of it.
pub struct Offsite {
    pub drive: Drive,
    /// The fleet's id.
    pub fleet: String,
}

impl Offsite {
    /// The fleet's stores there: one, but for two leaders who both made the first one.
    ///
    /// # Errors
    ///
    /// Drive did not give them.
    pub async fn stores(&self) -> Done<Vec<There>> {
        let mut all = fleets(&self.drive).await?;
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
        let Some((first, others)) = there.split_first() else {
            let id = self.fresh().await?;
            return self
                .drive
                .make(&id, STORE, text.as_bytes())
                .await
                .map(|_| ());
        };
        self.drive.write(&first.file, text.into()).await?;
        for other in others {
            self.drive.remove(&other.file).await?;
        }
        Ok(())
    }

    /// What the files of the fleet with `what` in them are called there.
    #[must_use]
    pub fn called(&self, what: Shared) -> String {
        format!("{}-{}", what.0, self.fleet)
    }

    /// Remove the fleet's stores and its files. The claims stay, which say nothing without them: a machine that
    /// comes back must not find a name free that was taken.
    ///
    /// # Errors
    ///
    /// Not all of them are gone.
    pub async fn erase(&self) -> Done<()> {
        for there in self.stores().await? {
            self.drive.remove(&there.file).await?;
        }
        for what in Shared::ALL {
            for file in self.drive.named(&self.called(what)).await? {
                self.drive.remove(&file).await?;
            }
        }
        Ok(())
    }

    /// The name of a file that nobody has made yet.
    ///
    /// # Errors
    ///
    /// Drive gave none.
    pub async fn fresh(&self) -> Done<String> {
        let mut ids = self.drive.fresh(1).await?;
        ids.pop()
            .ok_or_else(|| Fault::Refused("it gave no name for a file".to_owned()))
    }

    /// # Errors
    ///
    /// Drive did not say whether it was made.
    pub async fn claims(&self, name: &str, claim: &Claim) -> Done<bool> {
        self.drive
            .make(name, CLAIM, json!(claim).to_string().as_bytes())
            .await
    }

    /// The claim in the file `name`. One that is not read is nobody's result.
    ///
    /// # Errors
    ///
    /// Drive did not say.
    pub async fn claim(&self, name: &str) -> Done<Option<Found>> {
        let Some(text) = self.drive.read(name).await? else {
            return Ok(None);
        };
        let claim = serde_json::from_slice(&text);
        let claim = claim.map_err(|why| Fault::Refused(format!("a claim is not read: {why}")))?;
        let age_ms = self.drive.age_ms(name).await?;
        Ok(age_ms.map(|age_ms| Found { claim, age_ms }))
    }

    /// # Errors
    ///
    /// It was not written.
    pub async fn write(&self, name: &str, claim: &Claim) -> Done<()> {
        self.drive
            .write(name, json!(claim).to_string().into())
            .await
    }
}
