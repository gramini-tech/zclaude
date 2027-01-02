//! The fleet's files in the Firestore of its browser deck, each a document of its own, with pieces beside it
//! where it is too large for one. Whoever made a file first is told apart by the store itself.
//!
//! ```text
//! people/{uid}                                       since, in seconds: older sign-ins are refused
//! people/{uid}/fleets/{fleet}                        name, for picking it up again
//! people/{uid}/fleets/{fleet}/files/{id}             name, parts, size, sha, bytes where it fits
//! people/{uid}/fleets/{fleet}/files/{id}/parts/{n}   bytes
//! ```

pub mod account;
mod ask;
mod document;
#[cfg(test)]
mod emulated;
mod lists;
mod since;
mod writing;

use account::{Account, SignIn};
use document::{Fields, piece_of, whole};
use futures_util::{StreamExt as _, TryStreamExt as _, stream};

use super::google::{Done, Fault};
use crate::model::cipher;
use crate::model::paths::hex;

/// So many pieces are fetched side by side.
const ABREAST: usize = 4;
/// How often a file is read again that was written meanwhile.
const AGAIN: usize = 2;

/// What a new name begins with. The store's rules let nobody take a claim away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    File,
    Claim,
}

/// A fleet of whoever is signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub name: String,
}

/// The files of one fleet.
pub struct Cloud {
    pub account: Account,
    fleet: String,
}

/// What the name of a claim begins with.
pub(super) const CLAIMS: &str = "claim-";

/// A name that nobody has given to a file yet.
///
/// # Errors
///
/// This system gives no random numbers.
pub fn fresh(what: For) -> Done<String> {
    let odd = cipher::random::<16>().map_err(|why| Fault::Refused(why.to_string()))?;
    let start = match what {
        For::File => "file-",
        For::Claim => CLAIMS,
    };
    Ok(format!("{start}{}", hex(&odd)))
}

/// What is in a file, and how long ago it was made, by the clock at Google.
type Aged = (Vec<u8>, i64);

impl Cloud {
    /// # Errors
    ///
    /// This system has no way to the web.
    pub fn new(is: SignIn, fleet: String) -> Done<Self> {
        let account = Account::new(is)?;
        Ok(Self { account, fleet })
    }

    fn fleets(&self) -> String {
        format!("{}/fleets", self.account.person())
    }

    fn folder(&self) -> String {
        format!("{}/{}", self.fleets(), self.fleet)
    }

    fn file(&self, id: &str) -> String {
        format!("{}/files/{id}", self.folder())
    }

    fn part(&self, id: &str, part: &str) -> String {
        format!("{}/parts/{part}", self.file(id))
    }

    /// The paths of the pieces that the file `id` has, by what its document says.
    fn parts_of(&self, id: &str, fields: &Fields) -> Vec<String> {
        let sha = fields.text("sha").unwrap_or_default();
        let count = fields.count("parts").unwrap_or(0);
        let count = usize::try_from(count).unwrap_or(0);
        (0..count)
            .map(|n| self.part(id, &piece_of(sha, n)))
            .collect()
    }

    /// What is in the file `id`; `None`: there is none.
    ///
    /// # Errors
    ///
    /// The store did not give it, or not as it was written.
    pub async fn read(&self, id: &str) -> Done<Option<Vec<u8>>> {
        let aged = self.read_aged(id).await?;
        Ok(aged.map(|(all, _)| all))
    }

    /// The same, and how long ago the file was made, by the clock at Google.
    ///
    /// # Errors
    ///
    /// The store did not give it, or not as it was written.
    pub async fn read_aged(&self, id: &str) -> Done<Option<Aged>> {
        for _ in 0..AGAIN {
            match self.read_once(id).await {
                // It may have been written anew between its document and its pieces.
                Err(Fault::Odd(_)) => {}
                done => return done,
            }
        }
        self.read_once(id).await
    }

    async fn read_once(&self, id: &str) -> Done<Option<Aged>> {
        let Some((document, now)) = self.account.document(&self.file(id)).await? else {
            return Ok(None);
        };
        let age = document.age_ms(now)?;
        let parts = self.parts_of(id, &document.fields);
        let all = if parts.is_empty() {
            document.fields.bytes().unwrap_or_default()
        } else {
            self.joined(parts).await?
        };
        let sha = document.fields.text("sha").unwrap_or_default();
        whole(all, sha).map(|all| Some((all, age)))
    }

    async fn joined(&self, parts: Vec<String>) -> Done<Vec<u8>> {
        let fetched = stream::iter(parts).map(|path: String| async move {
            let part = self.account.document(&path).await?;
            let bytes = part.and_then(|(part, _)| part.fields.bytes());
            bytes.ok_or_else(|| Fault::Odd("a piece of a file is missing".to_owned()))
        });
        let all: Vec<Vec<u8>> = fetched.buffered(ABREAST).try_collect().await?;
        Ok(all.concat())
    }

    /// How long ago the file `id` was made, by the clock at Google.
    ///
    /// # Errors
    ///
    /// The store did not say.
    pub async fn age_ms(&self, id: &str) -> Done<Option<i64>> {
        let path = format!("{}?mask.fieldPaths=size", self.file(id));
        let there = self.account.document(&path).await?;
        there
            .map(|(document, now)| document.age_ms(now))
            .transpose()
    }
}
