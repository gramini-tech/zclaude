//! FOLD: check against `accounts::store`
//!
//! A Z.ai profile's key at launch (store.js `loadCredential`): the Keychain
//! item `zclaude` / `zai:<profile directory name>` on macOS, else the 0600 file
//! in the profile's own directory. Read only: signing in and rotating keys
//! belong to the accounts area. A Keychain that cannot be read is an error said
//! as one, never a reason to look for the key in a file it was never written to.

use std::path::Path;

use crate::model::credentials::{SystemSecurity, read_keychain};
use crate::model::env::Env;
use serde_json::Value;

use crate::launch::prepare::LoginRecord;

const KEYCHAIN_SERVICE: &str = "zclaude";

/// Why no key could be had.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyError {
    /// No key stored: the profile has not been signed in.
    Missing,
    /// The store could not be read.
    Unreadable(String),
}

fn profile_root(record: &LoginRecord) -> &Path {
    Path::new(&record.dir)
        .parent()
        .unwrap_or_else(|| Path::new(&record.dir))
}

fn file_key(root: &Path) -> Result<String, KeyError> {
    let text = match std::fs::read_to_string(root.join("zai-credentials.json")) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(KeyError::Missing);
        }
        Err(error) => return Err(KeyError::Unreadable(error.to_string())),
    };
    let value: Value =
        serde_json::from_str(&text).map_err(|e| KeyError::Unreadable(e.to_string()))?;
    value
        .get("apiKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_owned)
        .ok_or(KeyError::Missing)
}

/// The profile's stored Z.ai key.
pub fn load_zai_key(record: &LoginRecord, env: &Env) -> Result<String, KeyError> {
    let root = profile_root(record);
    let keychain = cfg!(target_os = "macos") && !env.flag("ZCLAUDE_NO_KEYCHAIN");
    if !keychain {
        return file_key(root);
    }
    let name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&record.name);
    let account = format!("zai:{name}");
    read_keychain(&SystemSecurity, KEYCHAIN_SERVICE, &account)
        .map_err(|e| KeyError::Unreadable(e.to_string()))?
        .map(|k| k.trim().to_owned())
        .filter(|k| !k.is_empty())
        .ok_or(KeyError::Missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::prepare::Provider;
    use crate::launch::share::Share;

    fn record(root: &Path) -> LoginRecord {
        LoginRecord {
            name: "glm".into(),
            provider: Provider::Zai,
            dir: root.join("home").to_string_lossy().into_owned(),
            share: Share {
                config: false,
                history: false,
            },
            bound: None,
        }
    }

    #[test]
    fn the_file_store_gives_the_trimmed_key_and_says_when_there_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(file_key(dir.path()), Err(KeyError::Missing));
        std::fs::write(
            dir.path().join("zai-credentials.json"),
            r#"{"version":1,"apiKey":"  id.secret \n"}"#,
        )
        .unwrap();
        assert_eq!(file_key(dir.path()).as_deref(), Ok("id.secret"));
        std::fs::write(
            dir.path().join("zai-credentials.json"),
            r#"{"apiKey":"  "}"#,
        )
        .unwrap();
        assert_eq!(file_key(dir.path()), Err(KeyError::Missing));
        std::fs::write(dir.path().join("zai-credentials.json"), "{oops").unwrap();
        assert!(matches!(file_key(dir.path()), Err(KeyError::Unreadable(_))));
    }

    #[test]
    fn without_a_keychain_the_profiles_own_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("zai-credentials.json"), r#"{"apiKey":"k"}"#).unwrap();
        let env = Env::from_pairs([("ZCLAUDE_NO_KEYCHAIN", "1")]);
        assert_eq!(load_zai_key(&record(dir.path()), &env).as_deref(), Ok("k"));
    }
}
