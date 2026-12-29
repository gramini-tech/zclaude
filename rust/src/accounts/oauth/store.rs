//! Where a sign-in is kept: one item of the machine's secure store (service `cdeck`, account
//! `oauth:<profile directory>`), or a 0600 `oauth-login.json` in the profile's own directory where
//! there is no store or the login is longer than an item of it may be. One copy at any time:
//! saving in one place takes the other away. A sign-in never syncs: each machine has its own.

use std::path::{Path, PathBuf};

use crate::accounts::fsx::mkdir_private;
use crate::accounts::store::{patch_state, read_state};
use crate::model::env::Env;
use crate::model::keychain::{self, Keychain, OwnItem};
use crate::model::paths::Home;
use crate::model::store::{self, Read};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use super::login::Login;
use super::{Fault, pkce};

/// The longest item the store takes: the Windows Credential Manager's limit is 2,560 bytes.
const LONGEST: Option<usize> = if cfg!(windows) { Some(2_560) } else { None };

/// The field of `state.json` with this machine's id at `OpenAI`.
const HOST_ID: &str = "hostId";

/// Where one sign-in is kept: its name in the secure store, and its file where there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    pub account: String,
    pub file: PathBuf,
}

impl Spot {
    /// The spot of a profile's login.
    #[must_use]
    pub fn of_profile(root: &Path) -> Self {
        let dirname = root
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        Self {
            account: format!("oauth:{dirname}"),
            file: file(root),
        }
    }

    /// What is kept there; `None` when there is nothing.
    ///
    /// # Errors
    ///
    /// The store refused, or what it holds is no sign-in: neither is taken for "not signed in".
    pub fn load<T: DeserializeOwned>(
        &self,
        env: &Env,
        kc: &impl Keychain,
    ) -> Result<Option<T>, String> {
        if keychain::available(env) {
            let kept = keychain::read(kc, &item()?, &self.account).map_err(|e| e.to_string())?;
            if let Some(text) = kept {
                return serde_json::from_str(&text)
                    .map(Some)
                    .map_err(|e| format!("the kept sign-in is not read ({e}); sign in again"));
            }
        }
        let at = &self.file;
        match store::read_json(at) {
            Read::Missing => Ok(None),
            Read::Json(value) => {
                crate::model::logger::keep_out(&value.to_string());
                serde_json::from_value(value)
                    .map(Some)
                    .map_err(|e| format!("{} is not a sign-in ({e}); sign in again", at.display()))
            }
            Read::Unreadable(why) => Err(format!("{} is not read ({why})", at.display())),
        }
    }

    /// Keep it there. Answers where: `keychain` or `file`.
    ///
    /// # Errors
    ///
    /// It was written nowhere; the copy kept before is still there.
    pub fn save<T: Serialize>(
        &self,
        kept: &T,
        env: &Env,
        kc: &impl Keychain,
    ) -> Result<&'static str, String> {
        let text = serde_json::to_string(kept).map_err(|e| e.to_string())?;
        let has_store = keychain::available(env);
        if has_store && LONGEST.is_none_or(|most| text.len() <= most) {
            self.enter_store(&text, kc)?;
            let _ = std::fs::remove_file(&self.file);
            return Ok("keychain");
        }
        self.write(kept)?;
        if has_store {
            // It has outgrown the store: the item left there would be read before the file.
            self.leave_store(kc)?;
        }
        Ok("file")
    }

    fn enter_store(&self, text: &str, kc: &impl Keychain) -> Result<(), String> {
        keychain::write(kc, &item()?, &self.account, text).map_err(|e| e.to_string())
    }

    /// Take the copy in the secure store away; whether there was one.
    fn leave_store(&self, kc: &impl Keychain) -> Result<bool, String> {
        keychain::remove(kc, &item()?, &self.account).map_err(|e| e.to_string())
    }

    /// Write its file.
    fn write(&self, kept: &impl Serialize) -> Result<(), String> {
        let kept = serde_json::to_value(kept).map_err(|e| e.to_string())?;
        if let Some(folder) = self.file.parent() {
            mkdir_private(folder).map_err(|e| e.to_string())?;
        }
        store::write_json_atomic(&self.file, &kept, 0o600).map_err(|e| e.to_string())
    }

    /// Take every copy away. Answers where one was.
    pub fn forget(&self, env: &Env, kc: &impl Keychain) -> Vec<&'static str> {
        let mut from = Vec::new();
        let in_store = keychain::available(env) && self.leave_store(kc).unwrap_or(false);
        if in_store {
            from.push("keychain");
        }
        if std::fs::remove_file(&self.file).is_ok() {
            from.push("file");
        }
        from
    }
}

/// The file a login is written to where the store does not take it.
#[must_use]
pub fn file(root: &Path) -> PathBuf {
    root.join("oauth-login.json")
}

fn item() -> Result<OwnItem, String> {
    OwnItem::new("cdeck").map_err(|e| e.to_string())
}

/// The login kept for a profile directory ([`Spot::load`]).
pub fn load(root: &Path, env: &Env, kc: &impl Keychain) -> Result<Option<Login>, String> {
    Spot::of_profile(root).load(env, kc)
}

/// Keep a login for a profile directory ([`Spot::save`]).
pub fn save(
    root: &Path,
    login: &Login,
    env: &Env,
    kc: &impl Keychain,
) -> Result<&'static str, String> {
    Spot::of_profile(root).save(login, env, kc)
}

/// Take a profile's login away ([`Spot::forget`]).
pub fn forget(root: &Path, env: &Env, kc: &impl Keychain) -> Vec<&'static str> {
    Spot::of_profile(root).forget(env, kc)
}

/// This machine's id at `OpenAI`: random, and saved before the first sign-in sends it, so every
/// later one names the same machine.
///
/// # Errors
///
/// It could not be drawn or saved.
pub fn host_id(home: &Home) -> Result<String, Fault> {
    if let Some(kept) = read_state(home).get(HOST_ID).and_then(|id| id.as_str()) {
        return Ok(kept.to_owned());
    }
    let id = format!("urn:uuid:{}", pkce::uuid()?);
    patch_state(home, &json!({ HOST_ID: id }))
        .map_err(|e| Fault::Later(format!("this machine's id was not saved ({e})")))?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::keychain::fake::Memory;

    fn login(token: &str) -> Login {
        serde_json::from_value(json!({
            "company": "xai", "accessToken": token, "refreshToken": "r-1", "expiresAtMs": 5,
            "clientId": "c", "site": "https://auth.x.ai", "tokenUrl": "https://auth.x.ai/t",
            "apiBase": "https://api.x.ai/v1"
        }))
        .unwrap()
    }

    #[test]
    fn a_login_has_one_copy_and_goes_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("grok");
        let kc = Memory::default();
        let without = Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]);
        assert_eq!(load(&root, &without, &kc), Ok(None));
        assert_eq!(save(&root, &login("a"), &without, &kc), Ok("file"));
        assert_eq!(load(&root, &without, &kc), Ok(Some(login("a"))));
        let with = Env::default();
        if !keychain::available(&with) {
            return;
        }
        assert_eq!(save(&root, &login("b"), &with, &kc), Ok("keychain"));
        assert!(!file(&root).exists(), "the file's copy went");
        assert_eq!(load(&root, &with, &kc), Ok(Some(login("b"))));
        *kc.shut_out.lock().unwrap() = true;
        assert!(
            load(&root, &with, &kc).is_err(),
            "refused is not signed out"
        );
        *kc.shut_out.lock().unwrap() = false;
        assert_eq!(forget(&root, &with, &kc), ["keychain"]);
        assert_eq!(load(&root, &with, &kc), Ok(None));
    }

    #[test]
    fn a_machine_has_one_id() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let first = host_id(&home).unwrap();
        assert!(first.starts_with("urn:uuid:"));
        assert_eq!(host_id(&home).unwrap(), first);
    }
}
