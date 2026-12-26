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
use serde_json::json;

use super::login::Login;
use super::{Fault, pkce};

/// The longest item the store takes: the Windows Credential Manager's limit is 2,560 bytes.
const LONGEST: Option<usize> = if cfg!(windows) { Some(2_560) } else { None };

/// The field of `state.json` with this machine's id at `OpenAI`.
const HOST_ID: &str = "hostId";

fn account(root: &Path) -> String {
    let dirname = root
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    format!("oauth:{dirname}")
}

/// The file a login is written to where the store does not take it.
#[must_use]
pub fn file(root: &Path) -> PathBuf {
    root.join("oauth-login.json")
}

fn item() -> Result<OwnItem, String> {
    OwnItem::new("cdeck").map_err(|e| e.to_string())
}

/// The login kept for a profile directory; `None` when there is none.
///
/// # Errors
///
/// The store refused, or what it holds is no login: neither is taken for "not signed in".
pub fn load(root: &Path, env: &Env, kc: &impl Keychain) -> Result<Option<Login>, String> {
    if keychain::available(env) {
        let kept = keychain::read(kc, &item()?, &account(root)).map_err(|e| e.to_string())?;
        if let Some(text) = kept {
            return serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| format!("the kept sign-in is not read ({e}); sign in again"));
        }
    }
    let at = file(root);
    match store::read_json(&at) {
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

/// Keep a login. Answers where: `keychain` or `file`.
///
/// # Errors
///
/// It was written nowhere; the copy kept before is still there.
pub fn save(
    root: &Path,
    login: &Login,
    env: &Env,
    kc: &impl Keychain,
) -> Result<&'static str, String> {
    let at = file(root);
    let text = serde_json::to_string(login).map_err(|e| e.to_string())?;
    if keychain::available(env) && LONGEST.is_none_or(|most| text.len() <= most) {
        keychain::write(kc, &item()?, &account(root), &text).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&at);
        return Ok("keychain");
    }
    mkdir_private(root).map_err(|e| e.to_string())?;
    let value = serde_json::to_value(login).map_err(|e| e.to_string())?;
    store::write_json_atomic(&at, &value, 0o600).map_err(|e| e.to_string())?;
    if keychain::available(env) {
        // It has outgrown the store: the item left there would be read before the file.
        keychain::remove(kc, &item()?, &account(root)).map_err(|e| e.to_string())?;
    }
    Ok("file")
}

/// Take every copy away. Answers where one was.
pub fn forget(root: &Path, env: &Env, kc: &impl Keychain) -> Vec<&'static str> {
    let mut from = Vec::new();
    let in_store = keychain::available(env)
        && item()
            .and_then(|item| keychain::remove(kc, &item, &account(root)).map_err(|e| e.to_string()))
            .unwrap_or(false);
    if in_store {
        from.push("keychain");
    }
    if std::fs::remove_file(file(root)).is_ok() {
        from.push("file");
    }
    from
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
