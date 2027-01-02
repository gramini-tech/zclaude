//! The place at Google where a fleet's copy lies, which is one of two: a folder in the owner's Drive, or the
//! Firestore of the browser deck that the fleet is connected to. Both hold files that carry a name, and let
//! exactly one machine make the file of an id, which is all that a fleet needs of them.

use serde_json::{Value, json};

use super::cloud::account::SignIn as OfDeck;
use super::cloud::{self, Cloud, For};
use super::drive::{Drive, SignIn as OfDrive};
use super::entries::{Entries, Key, Kind};
use super::google::{Done, Signed};

/// The fleet's sign-in to the one place where it is kept.
#[derive(Clone, PartialEq, Eq)]
pub enum SignIn {
    Drive(OfDrive),
    Cloud(OfDeck),
}

impl SignIn {
    /// The one that `entries` have.
    #[must_use]
    pub fn of(entries: &Entries) -> Option<Self> {
        let deck = entries.get(&Kind::Cloud.alone()).map(Self::Cloud);
        deck.or_else(|| entries.get(&Kind::Drive.alone()).map(Self::Drive))
    }

    /// What has to be written so that there is this one and no other: two places would be two truths.
    #[must_use]
    pub fn alone(&self) -> [(Key, Option<Value>); 2] {
        let (drive, deck) = match self {
            Self::Drive(is) => (Some(json!(is)), None),
            Self::Cloud(is) => (None, Some(json!(is))),
        };
        [(Kind::Drive.alone(), drive), (Kind::Cloud.alone(), deck)]
    }

    #[must_use]
    pub fn email(&self) -> &str {
        match self {
            Self::Drive(is) => &is.email,
            Self::Cloud(is) => &is.email,
        }
    }

    /// The word for it in commands and calls, and what people call the place.
    #[must_use]
    pub const fn words(&self) -> [&'static str; 2] {
        match self {
            Self::Drive(_) => ["drive", "Google Drive"],
            Self::Cloud(_) => ["cloud", "Firestore"],
        }
    }
}

/// The files of one fleet.
pub enum Depot {
    Drive(Drive),
    Cloud(Cloud),
}

/// The same of either place.
macro_rules! either {
    ($of:expr, $it:ident => $does:expr) => {
        match $of {
            Depot::Drive($it) => $does,
            Depot::Cloud($it) => $does,
        }
    };
}

impl Depot {
    /// # Errors
    ///
    /// This system has no way to the web.
    pub fn of(is: SignIn, fleet: String) -> Done<Self> {
        match is {
            SignIn::Drive(is) => Drive::new(is, fleet).map(Self::Drive),
            SignIn::Cloud(is) => Cloud::new(is, fleet).map(Self::Cloud),
        }
    }

    /// Whoever is signed in there.
    #[must_use]
    pub const fn signed(&self) -> &Signed {
        match self {
            Self::Drive(drive) => &drive.signed,
            Self::Cloud(cloud) => &cloud.account.signed,
        }
    }

    /// A name that nobody has given to a file yet.
    ///
    /// # Errors
    ///
    /// None was to be had.
    pub async fn fresh(&self, what: For) -> Done<String> {
        match self {
            Self::Drive(drive) => drive.fresh().await,
            Self::Cloud(_) => cloud::fresh(what),
        }
    }

    /// Whether `name` is one that a claim can have here. One that was agreed on at the other place is not.
    #[must_use]
    pub fn is_for_a_claim(&self, name: &str) -> bool {
        name.starts_with(cloud::CLAIMS) == matches!(self, Self::Cloud(_))
    }

    /// The files with `what` in them, the oldest first.
    ///
    /// # Errors
    ///
    /// Google did not say.
    pub async fn named(&self, what: &str) -> Done<Vec<String>> {
        either!(self, it => it.named(what).await)
    }

    /// What is in the file `id`; `None`: there is none.
    ///
    /// # Errors
    ///
    /// Google did not give it, or not as it was written.
    pub async fn read(&self, id: &str) -> Done<Option<Vec<u8>>> {
        either!(self, it => it.read(id).await)
    }

    /// The same, and how long ago the file was made, by the clock at Google.
    ///
    /// # Errors
    ///
    /// Google did not give it, or not as it was written.
    pub async fn read_aged(&self, id: &str) -> Done<Option<(Vec<u8>, i64)>> {
        match self {
            Self::Cloud(cloud) => cloud.read_aged(id).await,
            Self::Drive(drive) => {
                let read = drive.read(id).await?;
                Ok(read.zip(drive.age_ms(id).await?))
            }
        }
    }

    /// How long ago the file `id` was made, by the clock at Google.
    ///
    /// # Errors
    ///
    /// Google did not say.
    pub async fn age_ms(&self, id: &str) -> Done<Option<i64>> {
        either!(self, it => it.age_ms(id).await)
    }

    /// Make the file `id` with `what` in it; `false`: there is one already.
    ///
    /// # Errors
    ///
    /// Google did not say either.
    pub async fn make(&self, id: &str, what: &str, bytes: &[u8]) -> Done<bool> {
        either!(self, it => it.make(id, what, bytes).await)
    }

    /// Write `bytes` over what is in the file `id`.
    ///
    /// # Errors
    ///
    /// It was not written; what was before still is there.
    pub async fn write(&self, id: &str, bytes: Vec<u8>) -> Done<()> {
        either!(self, it => it.write(id, bytes).await)
    }

    /// Take the file `id` away. One that is gone is as good.
    ///
    /// # Errors
    ///
    /// It may still be there.
    pub async fn remove(&self, id: &str) -> Done<()> {
        either!(self, it => it.remove(id).await)
    }

    /// Write down what the fleet is called, where the place has a list of them. In Drive each store says it.
    ///
    /// # Errors
    ///
    /// It is not written down.
    pub async fn is_called(&self, name: &str) -> Done<()> {
        match self {
            Self::Drive(_) => Ok(()),
            Self::Cloud(cloud) => cloud.is_called(name).await,
        }
    }

    /// Take the fleet's name off that list.
    ///
    /// # Errors
    ///
    /// It may still be there.
    pub async fn is_gone(&self) -> Done<()> {
        match self {
            Self::Drive(_) => Ok(()),
            Self::Cloud(cloud) => cloud.is_gone().await,
        }
    }
}
