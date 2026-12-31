//! What the handlers share: the registry as the daemon reads it, the machine's secure
//! store, and the small JSON builders every reply is shaped with.

use std::path::PathBuf;

use crate::model::paths::Home;
use crate::model::registry::Registry;

use crate::model::keychain::SystemKeychain;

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

/// The machine's secure store for cdeck's own secrets (`model::keychain`). Claude Code's
/// logins are read through `model::credentials::SystemSecurity` where they are Keychain items.
#[must_use]
pub fn keychain() -> SystemKeychain {
    SystemKeychain
}

/// What a profile that is not signed in is told to do.
#[must_use]
pub fn how_to_sign_in(name: &str) -> String {
    format!(
        "sign in: `cdeck account login {name}` or the console's sign-in, once for all your machines"
    )
}
