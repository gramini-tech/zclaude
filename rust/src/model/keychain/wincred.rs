//! Windows: cdeck's own items in the Credential Manager, as generic credentials. The
//! `keyring` crate speaks `CredWriteW`, `CredReadW` and `CredDeleteW` (advapi32) for this crate,
//! which forbids `unsafe`; a credential is named `<account>.<service>`, the store's one key, and
//! holds the secret as UTF-8. A generic credential travels with the user's profile (roaming,
//! when the account does) and is read only by a process running as that user.
//!
//! Claude Code itself keeps no credential here: 2.1.220 on Windows reads `~\.claude\.credentials.json`
//! ([`super::claude_uses_keychain`]).

use keyring::{Entry, Error};

use crate::model::keychain::{Keychain, KeychainError, same_secret};

/// The machine's Credential Manager.
#[derive(Debug, Default, Clone, Copy)]
pub struct Store;

impl Keychain for Store {
    fn read(&self, service: &str, account: &str) -> Result<Option<String>, KeychainError> {
        let entry = entry(service, account)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(Error::NoEntry) => Ok(None),
            Err(other) => Err(failed(other, service)),
        }
    }

    fn write(&self, service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
        entry(service, account)?
            .set_password(secret)
            .map_err(|e| failed(e, service))?;
        match self.read(service, account)? {
            Some(stored) if same_secret(stored.as_bytes(), secret.as_bytes()) => Ok(()),
            _ => Err(KeychainError::Failed(format!(
                "The {service} item did not read back as written; nothing was changed elsewhere."
            ))),
        }
    }

    fn remove(&self, service: &str, account: &str) -> Result<bool, KeychainError> {
        match entry(service, account)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(Error::NoEntry) => Ok(false),
            Err(other) => Err(failed(other, service)),
        }
    }
}

/// The Credential Manager itself.
pub fn read(service: &str, account: &str) -> Result<Option<String>, KeychainError> {
    Store.read(service, account)
}

/// The Credential Manager itself.
pub fn write(service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
    Store.write(service, account, secret)
}

/// The Credential Manager itself.
pub fn remove(service: &str, account: &str) -> Result<bool, KeychainError> {
    Store.remove(service, account)
}

fn entry(service: &str, account: &str) -> Result<Entry, KeychainError> {
    Entry::new(service, account).map_err(|e| failed(e, service))
}

/// The store's own errors, as cdeck's. `NoStorageAccess` is a profile that cannot reach its
/// credentials (a service account, a mandatory profile): a refusal.
fn failed(error: Error, service: &str) -> KeychainError {
    match error {
        Error::NoStorageAccess(_) => KeychainError::ShutOut(service.to_owned()),
        other => KeychainError::Failed(format!(
            "the Credential Manager refused the {service} item: {other}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real store, in the test account's own Credential Manager, under a name no other
    /// test uses: a round trip through Windows itself.
    #[test]
    fn a_secret_round_trips_through_the_credential_manager() {
        let store = Store;
        let service = "cdeck-test-wincred";
        let account = "lane-platforms";
        let first = store.read(service, account);
        if matches!(first, Err(KeychainError::ShutOut(_))) {
            // Signed in over ssh, an account has no Credential Manager.
            return;
        }
        assert_eq!(first.unwrap(), None);
        store.write(service, account, "{\"key\":\"x\"}").unwrap();
        assert_eq!(
            store.read(service, account).unwrap().as_deref(),
            Some("{\"key\":\"x\"}")
        );
        assert!(store.remove(service, account).unwrap());
        assert!(!store.remove(service, account).unwrap());
    }
}
