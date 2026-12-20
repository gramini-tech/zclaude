//! What the handlers share: the registry as the daemon reads it, the real Keychain
//! runner, and the small JSON builders every reply is shaped with.

use std::path::PathBuf;

use crate::model::paths::Home;
use crate::model::registry::Registry;

use crate::accounts::keychain::SystemKeychain;

/// The working directory relative paths resolve against.
#[must_use]
pub fn cwd() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
}

/// The registry of this home, read tolerantly (a broken file is empty).
#[must_use]
pub fn registry(home: &Home) -> Registry {
    Registry::read(&home.registry(), &cwd()).0
}

/// The machine's Keychain.
#[must_use]
pub fn keychain() -> SystemKeychain {
    SystemKeychain
}
