//! The Keychain as renewal uses it: read a login, and write back a refreshed one
//! into the profile's own item (never the default login's: `model::keychain`'s
//! `OwnItem` refuses it). Where Claude Code keeps a login in a file (Linux, Windows)
//! renewal writes that file instead and this store is not enabled. The protocol is
//! `model::keychain`'s; this trait is the seam renewal's tests replace.

use crate::model::credentials::{self, ReadError};
use crate::model::env::Env;
use crate::model::keychain;

/// Where a login can be read and written; injectable so tests never reach a real Keychain.
pub trait Keychain {
    /// Whether logins live in a Keychain here (macOS) or only in `.credentials.json` files
    /// (`keychain::claude_uses_keychain`).
    fn enabled(&self) -> bool;
    fn read(&self, service: &str, account: &str) -> Result<Option<String>, ReadError>;
    fn write(&self, service: &str, account: &str, secret: &str) -> Result<(), String>;
}

/// The real one: `/usr/bin/security`, pinned, nothing from `PATH`.
#[derive(Debug, Clone, Copy)]
pub struct SystemKeychain {
    enabled: bool,
}

impl SystemKeychain {
    #[must_use]
    pub fn new(env: &Env) -> Self {
        Self {
            enabled: keychain::claude_uses_keychain(env),
        }
    }
}

impl Keychain for SystemKeychain {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn read(&self, service: &str, account: &str) -> Result<Option<String>, ReadError> {
        credentials::read_keychain(&credentials::SystemSecurity, service, account)
    }

    fn write(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        keychain::OwnItem::new(service)
            .and_then(|item| keychain::write(&keychain::SystemKeychain, &item, account, secret))
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::{Keychain, ReadError};

    /// An in-memory Keychain that records every write; `shut_out` makes every read refuse.
    #[derive(Default)]
    pub struct Memory {
        pub items: RefCell<BTreeMap<String, String>>,
        pub writes: RefCell<Vec<String>>,
        pub shut_out: bool,
        pub refuse_writes_to: Option<String>,
    }

    impl Keychain for Memory {
        fn enabled(&self) -> bool {
            true
        }

        fn read(&self, service: &str, _account: &str) -> Result<Option<String>, ReadError> {
            if self.shut_out {
                return Err(ReadError::ShutOut(service.to_owned()));
            }
            Ok(self.items.borrow().get(service).cloned())
        }

        fn write(&self, service: &str, _account: &str, secret: &str) -> Result<(), String> {
            if self.refuse_writes_to.as_deref() == Some(service) {
                return Err("refused".into());
            }
            self.writes.borrow_mut().push(service.to_owned());
            self.items
                .borrow_mut()
                .insert(service.to_owned(), secret.to_owned());
            Ok(())
        }
    }
}
