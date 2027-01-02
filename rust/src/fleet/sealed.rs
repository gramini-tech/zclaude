//! Files of the fleet at Google that only its machines can open.

use super::cloud::For;
use super::google::Fault;
use super::offsite::{Offsite, Shared};
use super::seal::Seal;
use crate::model::pool;

type Done<T> = Result<T, String>;

/// How much goes into one file: what is cut for it then goes in one request.
pub const FULL: u64 = 4 << 20;

fn said(fault: &Fault) -> String {
    fault.to_string()
}

pub struct SealedFiles<'a> {
    pub offsite: &'a Offsite,
    pub seal: Seal,
}

impl SealedFiles<'_> {
    /// The files there with `what` in them.
    ///
    /// # Errors
    ///
    /// Google did not name them.
    pub async fn named(&self, what: Shared) -> Done<Vec<String>> {
        let named = self.offsite.depot.named(what.0).await;
        named.map_err(|fault| said(&fault))
    }

    /// How long ago `file` was made; `None`: it is not there.
    ///
    /// # Errors
    ///
    /// Google did not say.
    pub async fn age_ms(&self, file: &str) -> Done<Option<i64>> {
        let age = self.offsite.depot.age_ms(file).await;
        age.map_err(|fault| said(&fault))
    }

    /// What is in `file`; `None`: it is not there.
    ///
    /// # Errors
    ///
    /// Google did not give it, or it does not open.
    pub async fn read(&self, file: &str) -> Done<Option<Vec<u8>>> {
        let Some(read) = self
            .offsite
            .depot
            .read(file)
            .await
            .map_err(|fault| said(&fault))?
        else {
            return Ok(None);
        };
        let seal = self.seal.clone();
        let opened = pool::blocking(move || seal.open(&read)).await;
        let opened =
            opened.map_err(|why| format!("a file of the fleet at Google does not open: {why}"));
        opened.map(Some)
    }

    async fn closed(&self, plain: Vec<u8>) -> Done<Vec<u8>> {
        let seal = self.seal.clone();
        let closed = pool::blocking(move || seal.close(&plain)).await;
        closed.ok_or_else(|| "this system gives no random numbers".to_owned())
    }

    /// Make a file with `what` in it; its name.
    ///
    /// # Errors
    ///
    /// Google did not take it.
    pub async fn make(&self, what: Shared, plain: Vec<u8>) -> Done<String> {
        let closed = self.closed(plain).await?;
        let file = self.offsite.depot.fresh(For::File).await;
        let file = file.map_err(|fault| said(&fault))?;
        let made = self.offsite.depot.make(&file, what.0, &closed);
        made.await.map_err(|fault| said(&fault))?;
        Ok(file)
    }

    /// Put `plain` in the place of what is in `file`.
    ///
    /// # Errors
    ///
    /// Google did not take it; what was before still is there.
    pub async fn write(&self, file: &str, plain: Vec<u8>) -> Done<()> {
        let closed = self.closed(plain).await?;
        let written = self.offsite.depot.write(file, closed).await;
        written.map_err(|fault| said(&fault))
    }

    /// # Errors
    ///
    /// Not all of them are gone.
    pub async fn remove(&self, files: &[String]) -> Done<()> {
        for file in files {
            self.offsite
                .depot
                .remove(file)
                .await
                .map_err(|fault| said(&fault))?;
        }
        Ok(())
    }
}
