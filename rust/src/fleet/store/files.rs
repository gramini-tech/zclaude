//! The files that the store is made of.

use std::{fs, io};

use prost::Message as _;
use sha2::{Digest as _, Sha256};

use super::{Done, NEXT, SIGNED, STORE, Sealed, Store, Trouble, WAITING};
use crate::fleet::age;
use crate::fleet::entries::Entries;
use crate::fleet::keys::NoKey;
use crate::model::store::write_private;
use crate::wire::made::Head;

impl Store {
    pub(super) fn read(&self, name: &'static str) -> Done<Option<Vec<u8>>> {
        match fs::read(self.at.join(name)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Trouble::File(name, error)),
        }
    }

    pub(super) fn open(&self, name: &'static str, file: &[u8]) -> Done<Entries> {
        let plain = age::open(file, &self.keys.identity).map_err(|e| Trouble::Shut(name, e))?;
        serde_json::from_slice(&plain).map_err(|_| Trouble::Damaged(name))
    }

    pub(super) fn put(&self, name: &'static str, bytes: &[u8]) -> Done<()> {
        write_private(&self.at.join(name), bytes).map_err(|e| Trouble::File(name, e))
    }

    /// The store as the leader wrote it.
    pub fn sealed(&self) -> Done<Sealed> {
        let file = self.read(STORE)?.ok_or(Trouble::Damaged(STORE))?;
        let sha: &[u8] = &Sha256::digest(&file);
        for name in [SIGNED, NEXT] {
            let head = self.read(name)?;
            let head = head.and_then(|head| Head::decode(&*head).ok());
            if let Some(head) = head.filter(|head| head.sha256 == sha) {
                return Ok(Sealed { head, file });
            }
        }
        Err(Trouble::Damaged(STORE))
    }

    pub(super) fn write(&self, sealed: &Sealed) -> Done<()> {
        let head = sealed.head.encode_to_vec();
        self.put(NEXT, &head)?;
        self.put(STORE, &sealed.file)?;
        self.put(SIGNED, &head)
    }

    pub(super) fn waiting(&self) -> Done<Entries> {
        let file = self.read(WAITING)?;
        file.map_or_else(|| Ok(Entries::default()), |file| self.open(WAITING, &file))
    }

    pub(super) fn wait(&self, waiting: &Entries) -> Done<()> {
        let plain = serde_json::to_vec(waiting).map_err(|e| Trouble::File(WAITING, e.into()))?;
        let file = age::seal(&plain, &[self.keys.public]).ok_or(NoKey::Random)?;
        self.put(WAITING, &file)
    }
}
