//! cdeck's own secrets, each under a service name of its own, in whatever secure store the
//! machine has. Which items may be touched is a type: [`OwnItem`] cannot name the default login's
//! bare `Claude Code-credentials`, which belongs to Claude Code.
//!
//!   macOS    the login Keychain, through the pinned `/usr/bin/security`, in the shape Claude Code
//!            uses itself ([`mac`])
//!   Linux    the Secret Service on the session bus (`org.freedesktop.secrets`: GNOME Keyring,
//!            `KWallet`) when one is running ([`secret_service`]); else the file fallback
//!   Windows  the Credential Manager, generic credentials ([`wincred`])
//!   none     0600 files under `CDECK_HOME`, each area's own fallback ([`Store::Files`]);
//!            `cdeck self doctor` names the store in use
//!
//! Claude Code's own logins follow Claude Code, not this choice: on macOS they are Keychain items
//! too ([`crate::model::credentials`]), elsewhere `.credentials.json` files; [`claude_uses_keychain`]
//! says which, and nothing here writes a login.
//!
//! Every write is read back before it is reported done, on every store: this is a secret.

pub mod mac;
#[cfg(target_os = "linux")]
pub mod secret_service;
#[cfg(windows)]
pub mod wincred;

use crate::model::env::Env;

#[derive(Debug, thiserror::Error)]
pub enum KeychainError {
    /// The item is not cdeck's: the default login is never served or written.
    #[error("{0} is not a cdeck item")]
    NotOwn(String),
    /// The store refused this process: a locked keyring, or an SSH session with no part in the
    /// desktop session's Keychain. Never read as "absent".
    #[error(
        "the secure store is shut out for {0} (a locked keyring, or an SSH session that cannot reach the desktop session's Keychain)"
    )]
    ShutOut(String),
    #[error("{0}")]
    Failed(String),
}

/// A machine's secure store, as the three operations cdeck needs.
pub trait Keychain: Send + Sync {
    /// An item's text; `None` when there is none. A refusal is an error, never "absent".
    fn read(&self, service: &str, account: &str) -> Result<Option<String>, KeychainError>;
    /// Write an item (replacing any) and read it back.
    fn write(&self, service: &str, account: &str, secret: &str) -> Result<(), KeychainError>;
    /// Remove an item; whether there was one (a missing item is not an error).
    fn remove(&self, service: &str, account: &str) -> Result<bool, KeychainError>;
    /// Whether this machine keeps secrets in it.
    fn is_there(&self, env: &Env) -> bool {
        available(env)
    }
}

/// The real store of this machine, never one from a test's script.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemKeychain;

impl Keychain for SystemKeychain {
    fn read(&self, service: &str, account: &str) -> Result<Option<String>, KeychainError> {
        platform::read(service, account)
    }

    fn write(&self, service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
        platform::write(service, account, secret)
    }

    fn remove(&self, service: &str, account: &str) -> Result<bool, KeychainError> {
        platform::remove(service, account)
    }
}

#[cfg(target_os = "linux")]
use self::secret_service as platform;
#[cfg(target_os = "macos")]
use mac as platform;
#[cfg(windows)]
use wincred as platform;

/// Where cdeck's own secrets are kept on this machine, for this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Store {
    /// The macOS login Keychain.
    MacKeychain,
    /// The Secret Service, on the session bus.
    SecretService,
    /// The Windows Credential Manager.
    CredentialManager,
    /// No secure store here (a headless server, or `CDECK_NO_KEYCHAIN`): 0600 files under `CDECK_HOME`.
    Files,
}

impl Store {
    /// The store in use now. On Linux a Secret Service that is not on the bus this process can
    /// reach counts as none, so the same machine may answer differently from a desktop session and
    /// from cron; each area's file fallback takes the latter.
    #[must_use]
    pub fn now(env: &Env) -> Self {
        if env.flag("CDECK_NO_KEYCHAIN") {
            Self::Files
        } else {
            Self::of_this_system()
        }
    }

    #[cfg(target_os = "macos")]
    fn of_this_system() -> Self {
        Self::MacKeychain
    }

    #[cfg(target_os = "linux")]
    fn of_this_system() -> Self {
        linux_store()
    }

    #[cfg(windows)]
    fn of_this_system() -> Self {
        Self::CredentialManager
    }

    /// The name a person knows the store by, for lines that say where a key is.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::MacKeychain => "Keychain",
            Self::SecretService => "Secret Service",
            Self::CredentialManager => "Credential Manager",
            Self::Files => "files",
        }
    }
}

/// Whether this process keeps cdeck's own secrets in the machine's secure store (Node's
/// `keychainAvailable`, which knew only the macOS Keychain).
#[must_use]
pub fn available(env: &Env) -> bool {
    Store::now(env) != Store::Files
}

/// Whether Claude Code itself reads a login from the Keychain here: macOS only (its
/// `credentials/keychain.js`; 2.1.220 on Windows and 2.1.353 on Linux read `.credentials.json`).
#[must_use]
pub fn claude_uses_keychain(env: &Env) -> bool {
    cfg!(target_os = "macos") && !env.flag("CDECK_NO_KEYCHAIN")
}

/// What `self doctor` says about the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    /// The store answers, and its collection (where it has one) is unlocked.
    Ready(Store),
    /// A Secret Service is on the bus but its default collection is locked.
    Locked,
    /// No secure store; why, in a sentence.
    Files(String),
}

/// One look at the store for a person: [`available`] with the reason attached.
#[must_use]
pub fn health(env: &Env) -> Health {
    if env.flag("CDECK_NO_KEYCHAIN") {
        return Health::Files("CDECK_NO_KEYCHAIN is set".to_owned());
    }
    system_health()
}

#[cfg(target_os = "linux")]
fn system_health() -> Health {
    linux_health()
}

#[cfg(not(target_os = "linux"))]
fn system_health() -> Health {
    Health::Ready(Store::of_this_system())
}

/// Linux's store: a Secret Service that is on the session bus right now, else none.
#[cfg(target_os = "linux")]
fn linux_store() -> Store {
    if secret_service::running() {
        Store::SecretService
    } else {
        Store::Files
    }
}

/// Linux's answer for a person, by what is on the session bus ([`secret_service::status`]).
#[cfg(target_os = "linux")]
fn linux_health() -> Health {
    use secret_service::Status;
    match secret_service::status() {
        Status::Running => Health::Ready(Store::SecretService),
        Status::Locked => Health::Locked,
        Status::Absent(why) => Health::Files(why),
    }
}

/// A Keychain item that is cdeck's own: its Z.ai keys (`cdeck`), its own
/// secrets and shadows (`cdeck-<word>`) and the profiles' logins
/// (`Claude Code-credentials-<8 hex>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnItem {
    service: String,
}

impl OwnItem {
    pub fn new(service: &str) -> Result<Self, KeychainError> {
        let word = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        };
        let own = service == "cdeck"
            || service.strip_prefix("cdeck-").is_some_and(word)
            || service
                .strip_prefix("Claude Code-credentials-")
                .is_some_and(|h| {
                    h.len() == 8
                        && h.chars()
                            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
                });
        if own {
            Ok(Self {
                service: service.to_owned(),
            })
        } else {
            Err(KeychainError::NotOwn(service.to_owned()))
        }
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }
}

/// Constant-time equality for a read-back, as Node's uses.
#[must_use]
pub fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// An item's text; `None` when there is none. A refusal is an error, never "absent".
pub fn read(
    kc: &impl Keychain,
    item: &OwnItem,
    account: &str,
) -> Result<Option<String>, KeychainError> {
    let found = kc.read(item.service(), account)?;
    if let Some(secret) = &found {
        crate::model::logger::keep_out(secret);
    }
    Ok(found)
}

/// Write an item (replacing any) and read it back: a store can lose a long value and
/// report nothing, and this is a secret.
pub fn write(
    kc: &impl Keychain,
    item: &OwnItem,
    account: &str,
    secret: &str,
) -> Result<(), KeychainError> {
    if secret.is_empty() {
        return Err(KeychainError::Failed("a secret is required".to_owned()));
    }
    crate::model::logger::keep_out(secret);
    kc.write(item.service(), account, secret)?;
    match kc.read(item.service(), account)? {
        Some(stored) if same_secret(stored.as_bytes(), secret.as_bytes()) => Ok(()),
        _ => Err(KeychainError::Failed(format!(
            "The {} item did not read back as written; nothing was changed elsewhere.",
            item.service()
        ))),
    }
}

/// Remove an item; whether there was one (a missing item is not an error).
pub fn remove(kc: &impl Keychain, item: &OwnItem, account: &str) -> Result<bool, KeychainError> {
    kc.remove(item.service(), account)
}

#[cfg(test)]
pub(crate) mod fake {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use super::{Keychain, KeychainError};
    use crate::model::env::Env;

    /// A store in memory that every test can drive: items by (service, account), a switch that
    /// makes every call refuse, one that loses writes, and the log of what was asked.
    #[derive(Default)]
    pub struct Memory {
        items: Mutex<BTreeMap<(String, String), String>>,
        pub shut_out: Mutex<bool>,
        /// Writes are accepted and then forgotten.
        pub loses_writes: Mutex<bool>,
        calls: Mutex<Vec<String>>,
    }

    impl Memory {
        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Keychain for Memory {
        fn is_there(&self, env: &Env) -> bool {
            !env.flag("CDECK_NO_KEYCHAIN")
        }

        fn read(&self, service: &str, account: &str) -> Result<Option<String>, KeychainError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("read {service} {account}"));
            if *self.shut_out.lock().unwrap() {
                return Err(KeychainError::ShutOut(service.to_owned()));
            }
            Ok(self
                .items
                .lock()
                .unwrap()
                .get(&(service.to_owned(), account.to_owned()))
                .cloned())
        }

        fn write(&self, service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("write {service} {account}"));
            if *self.shut_out.lock().unwrap() {
                return Err(KeychainError::ShutOut(service.to_owned()));
            }
            if !*self.loses_writes.lock().unwrap() {
                self.items
                    .lock()
                    .unwrap()
                    .insert((service.to_owned(), account.to_owned()), secret.to_owned());
            }
            Ok(())
        }

        fn remove(&self, service: &str, account: &str) -> Result<bool, KeychainError> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("remove {service} {account}"));
            if *self.shut_out.lock().unwrap() {
                return Err(KeychainError::ShutOut(service.to_owned()));
            }
            Ok(self
                .items
                .lock()
                .unwrap()
                .remove(&(service.to_owned(), account.to_owned()))
                .is_some())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::env::Env;

    #[test]
    fn only_cdecks_own_items_can_be_named() {
        for own in [
            "cdeck",
            "cdeck-sync-key",
            "cdeck-shadow-work",
            "Claude Code-credentials-0a1b2c3d",
        ] {
            assert!(OwnItem::new(own).is_ok(), "{own}");
        }
        for not_own in [
            "Claude Code-credentials",
            "cdecks",
            "cdeck-",
            "Claude Code-credentials-0A1B2C3D",
            "other",
        ] {
            assert!(OwnItem::new(not_own).is_err(), "{not_own}");
        }
    }

    #[test]
    fn a_write_is_read_back_and_a_remove_says_whether_there_was_one() {
        let kc = fake::Memory::default();
        let item = OwnItem::new("cdeck").unwrap();
        write(&kc, &item, "zai:work", "{\"key\":\"x\"}").unwrap();
        assert_eq!(
            read(&kc, &item, "zai:work").unwrap().as_deref(),
            Some("{\"key\":\"x\"}")
        );
        assert!(remove(&kc, &item, "zai:work").unwrap());
        assert!(!remove(&kc, &item, "zai:work").unwrap());
        assert_eq!(
            kc.calls(),
            [
                "write cdeck zai:work",
                "read cdeck zai:work",
                "read cdeck zai:work",
                "remove cdeck zai:work",
                "remove cdeck zai:work",
            ]
        );
    }

    #[test]
    fn a_write_the_store_loses_is_an_error_and_an_empty_secret_is_never_written() {
        let kc = fake::Memory::default();
        *kc.loses_writes.lock().unwrap() = true;
        let item = OwnItem::new("cdeck").unwrap();
        assert!(matches!(
            write(&kc, &item, "a", "s"),
            Err(KeychainError::Failed(_))
        ));
        assert_eq!(kc.calls(), ["write cdeck a", "read cdeck a"]);
        assert!(matches!(
            write(&kc, &item, "a", ""),
            Err(KeychainError::Failed(_))
        ));
    }

    #[test]
    fn a_refusal_is_never_absence() {
        let kc = fake::Memory::default();
        let item = OwnItem::new("cdeck-sync-vault").unwrap();
        write(&kc, &item, "me", "v").unwrap();
        *kc.shut_out.lock().unwrap() = true;
        assert!(matches!(
            read(&kc, &item, "me"),
            Err(KeychainError::ShutOut(_))
        ));
        assert!(matches!(
            write(&kc, &item, "me", "v2"),
            Err(KeychainError::ShutOut(_))
        ));
        assert!(matches!(
            remove(&kc, &item, "me"),
            Err(KeychainError::ShutOut(_))
        ));
    }

    #[test]
    fn the_store_follows_the_platform_and_the_flag() {
        let on = Env::default();
        let off = Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]);
        assert_eq!(Store::now(&off), Store::Files);
        assert!(!available(&off));
        if cfg!(target_os = "macos") {
            assert_eq!(Store::now(&on), Store::MacKeychain);
            assert!(claude_uses_keychain(&on));
        } else {
            assert!(!claude_uses_keychain(&on), "Claude Code reads a file here");
        }
        assert!(!claude_uses_keychain(&off));
        assert!(matches!(health(&off), Health::Files(_)));
    }

    /// The one writer: no source file outside `model/keychain` may hand a store a write, so every
    /// change goes through [`OwnItem`], which cannot name the default login's item.
    #[test]
    fn no_other_source_writes_the_keychain() {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        walk(&src, &mut files);
        let verbs = [
            "\"add-generic-password\"",
            "\"delete-generic-password\"",
            "\"add-internet-password\"",
        ];
        let inside = |f: &std::path::PathBuf| {
            f.strip_prefix(&src).is_ok_and(|r| {
                r == std::path::Path::new("model/keychain.rs") || r.starts_with("model/keychain")
            })
        };
        let offenders: Vec<String> = files
            .iter()
            .filter(|f| !inside(f))
            .filter(|f| {
                let text = std::fs::read_to_string(f).unwrap();
                verbs.iter().any(|v| text.contains(v))
            })
            .map(|f| f.display().to_string())
            .collect();
        assert!(
            offenders.is_empty(),
            "Keychain written outside model/keychain: {offenders:?}"
        );
        assert!(files.len() > 100, "the walk found the sources");
    }
}

/// What holds for every input (`sh scripts/proofs.sh`).
#[cfg(kani)]
mod proofs {
    use super::same_secret;

    #[kani::proof]
    #[kani::unwind(10)]
    fn two_secrets_are_the_same_only_when_every_byte_is() {
        let (a, b): ([u8; 8], [u8; 8]) = kani::any();
        let len: usize = kani::any_where(|len| *len <= 8);
        assert_eq!(same_secret(&a, &b[..len]), a[..] == b[..len]);
    }
}
