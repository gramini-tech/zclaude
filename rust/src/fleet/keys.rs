//! Who this machine is: one key pair, made at the first start, in `~/.cdeck/keys`. `private` is an
//! age identity that only its owner can read, `public` what others may know. The key that a machine
//! proves itself with on a line, and signs with, is made from it.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::age::{Identity, Recipient};
use super::computer;
use crate::model::cipher;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::{Home, hex};
use crate::model::store;

const LINE: &[u8] = b"cdeck-line-v1";
const COMPUTER: &str = "# computer: ";

/// Why there is no key.
#[derive(Debug, thiserror::Error)]
pub enum NoKey {
    #[error("{path} can be read by others who use this machine, so it is not used")]
    Readable { path: PathBuf },
    #[error("{path}: {why}")]
    File { path: PathBuf, why: String },
    #[error("this system gives no random numbers")]
    Random,
}

impl NoKey {
    /// The command that repairs it.
    #[must_use]
    pub fn cure(&self) -> Option<String> {
        match self {
            Self::Readable { path } => Some(format!("chmod 600 '{}'", path.display())),
            Self::File { .. } | Self::Random => None,
        }
    }
}

/// The public half of the key that a machine has on a line, as DER.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct Public(Vec<u8>);

impl Public {
    #[must_use]
    pub fn of(der: &[u8]) -> Self {
        Self(der.to_vec())
    }

    #[must_use]
    pub fn signed(&self, text: &[u8], signature: &[u8]) -> bool {
        cipher::ed25519_signed(&self.0, text, signature)
    }

    #[must_use]
    pub fn der(&self) -> &[u8] {
        &self.0
    }

    /// The key alone. `None`: it is of another kind than the keys of machines.
    #[must_use]
    pub fn raw(&self) -> Option<&[u8; 32]> {
        cipher::ed25519_raw(&self.0)
    }
}

impl Serialize for Public {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&STANDARD.encode(&self.0))
    }
}

impl TryFrom<String> for Public {
    type Error = base64::DecodeError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        STANDARD.decode(text).map(Self)
    }
}

/// A machine's name for others: made of its public keys, so nobody can take another's.
#[must_use]
pub fn id_of(sealed_to: &Recipient, line: &Public) -> String {
    let mut hash = Sha256::new();
    hash.update(sealed_to.bytes());
    hash.update(line.der());
    hex(&hash.finalize()).chars().take(32).collect()
}

/// This machine's keys.
#[derive(Clone)]
pub struct Keys {
    pub identity: Identity,
    pub public: Recipient,
    pub line: Public,
    pub id: String,
    seed: [u8; 32],
}

impl Keys {
    /// Those of `home`; made, where there are none, and also where another computer made them:
    /// a copied disk is a machine of its own.
    pub fn of(home: &Home) -> Result<Self, NoKey> {
        let private = home.keys().join("private");
        there(&private)?.map_or_else(|| one_made(home, &private), Ok)
    }

    #[must_use]
    pub fn from_identity(identity: Identity) -> Option<Self> {
        let public = identity.recipient()?;
        let seed = identity.derive(LINE)?;
        let line = Public(cipher::ed25519_public(&seed)?);
        Some(Self {
            id: id_of(&public, &line),
            identity,
            public,
            line,
            seed,
        })
    }

    /// Signed as this machine. Empty, which no check passes, where the library fails.
    #[must_use]
    pub fn sign(&self, text: &[u8]) -> Vec<u8> {
        cipher::ed25519_sign(&self.seed, text).unwrap_or_default()
    }

    /// What the private half of the line's key is made from.
    #[must_use]
    pub const fn seed(&self) -> &[u8; 32] {
        &self.seed
    }
}

/// Of two programs that start at once the second takes the key of the first.
fn one_made(home: &Home, private: &Path) -> Result<Keys, NoKey> {
    let _held = one_at_a_time(home)?;
    there(private)?.map_or_else(|| create(home, private), Ok)
}

fn one_at_a_time(home: &Home) -> Result<Lock, NoKey> {
    let fleet = home.fleet();
    store::make_private_dir(&fleet).map_err(|error| no_file(&fleet, &error))?;
    let held = Lock::acquire(&fleet.join("lock"), Policy::STORE);
    held.map_err(|error| no_file(&fleet, &error))
}

/// Those that this computer has already.
fn there(private: &Path) -> Result<Option<Keys>, NoKey> {
    let text = text_of(private)?.filter(|text| !is_copied(text));
    text.map(|text| read(private, &text)).transpose()
}

fn read(at: &Path, text: &str) -> Result<Keys, NoKey> {
    if store::is_open_to_others(at) {
        let path = at.to_owned();
        return Err(NoKey::Readable { path });
    }
    let key = text.lines().find(|line| !line.starts_with('#'));
    let identity = key.and_then(|key| Identity::from_text(key.trim()));
    let keys = identity.and_then(Keys::from_identity);
    keys.ok_or_else(|| no_file(at, &"it holds no age identity"))
}

fn create(home: &Home, private: &Path) -> Result<Keys, NoKey> {
    // A store that is there already came with a copied disk, sealed to the other computer.
    let fleet = home.fleet();
    super::store::clear(&fleet).map_err(|error| no_file(&fleet, &error))?;
    let identity = Identity::create().map_err(|_| NoKey::Random)?;
    let keys = Keys::from_identity(identity).ok_or(NoKey::Random)?;
    let public = home.keys().join("public");
    store::write_text_atomic(&public, &format!("{}\n", keys.public), 0o644)
        .map_err(|error| no_file(&public, &error))?;
    let here = computer::id().map_or_else(String::new, |id| format!("{COMPUTER}{id}\n"));
    let text = format!(
        "# Keep this file to yourself: it opens every login of your fleet.\n\
         # public key: {}\n{here}{}\n",
        keys.public,
        keys.identity.to_text()
    );
    store::write_private(private, text.as_bytes()).map_err(|error| no_file(private, &error))?;
    Ok(keys)
}

fn no_file(path: &Path, why: &impl ToString) -> NoKey {
    NoKey::File {
        path: path.to_owned(),
        why: why.to_string(),
    }
}

/// What is in the file, if there is one.
fn text_of(file: &Path) -> Result<Option<String>, NoKey> {
    store::there(std::fs::read_to_string(file)).map_err(|error| no_file(file, &error))
}

/// Whether another computer than this one wrote the file.
fn is_copied(text: &str) -> bool {
    let of = text.lines().find_map(|line| line.strip_prefix(COMPUTER));
    let here = of.and_then(|_| computer::id());
    here.is_some_and(|here| of != Some(&here))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::store::Store;

    #[test]
    fn programs_that_start_at_once_have_one_key() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let ids = std::thread::scope(|all| {
            let each = [(); 8].map(|()| all.spawn(|| Store::of(&home).unwrap().keys.id));
            each.map(|one| one.join().unwrap())
        });
        assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
        Store::of(&home).unwrap().held().unwrap();
    }

    #[test]
    fn a_machine_keeps_its_key_and_a_copy_of_its_disk_gets_another() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let keys = Keys::of(&home).unwrap();
        assert_eq!(Keys::of(&home).unwrap().id, keys.id);
        assert!(keys.line.signed(b"text", &keys.sign(b"text")));

        let private = home.keys().join("private");
        let text = std::fs::read_to_string(&private).unwrap();
        let Some(here) = computer::id() else { return };
        let before = Store::of(&home).unwrap().held().unwrap();
        store::write_private(&private, text.replace(&here, "another").as_bytes()).unwrap();
        let copy = Store::of(&home).unwrap();
        assert_ne!(copy.keys.id, keys.id);
        let alone = copy.held().unwrap();
        assert_ne!(alone.head.fleet, before.head.fleet, "a fleet of its own");
    }

    #[cfg(unix)]
    #[test]
    fn a_key_that_others_can_read_is_refused_with_the_command_that_repairs_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        Keys::of(&home).unwrap();
        let private = home.keys().join("private");
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o644)).unwrap();
        let refused = Keys::of(&home).err().unwrap();
        assert!(refused.cure().unwrap().starts_with("chmod 600 "));
    }
}
