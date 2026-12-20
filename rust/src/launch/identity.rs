//! FOLD: duplicate of `accounts::identity`, deleted at the fold
//!
//! Which account a Claude Code config file says it is signed in as
//! (credentials/identity.js), read from the file with no Keychain access.

use std::path::{Path, PathBuf};

use crate::model::paths::canonical_config_dir;
use crate::model::store::{self, Read};
use serde_json::Value;

use crate::launch::envs::Vars;

const CONFIG_BASENAME: &str = ".claude.json";

fn home_dir(vars: &Vars) -> PathBuf {
    vars.get("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .unwrap_or_default()
}

/// The default login's config file, `~/.claude.json`, beside its directory rather than in it.
#[must_use]
pub fn default_config_file(vars: &Vars) -> PathBuf {
    home_dir(vars).join(CONFIG_BASENAME)
}

/// A profile's config file, inside its config directory.
#[must_use]
pub fn config_file_in(dir: &str) -> PathBuf {
    Path::new(dir).join(CONFIG_BASENAME)
}

/// The default login's directory, `~/.claude`. `CLAUDE_CONFIG_DIR` is ignored on
/// purpose: this names the login plain `claude` uses, even from inside a profile's shell.
#[must_use]
pub fn default_login_dir(vars: &Vars) -> String {
    let dir = home_dir(vars).join(".claude");
    let cwd = std::env::current_dir().unwrap_or_default();
    canonical_config_dir(&dir.to_string_lossy(), &cwd)
        .unwrap_or_else(|_| dir.to_string_lossy().into_owned())
}

/// The `oauthAccount` block of a config file, `None` when absent or unreadable.
#[must_use]
pub fn identity_block(path: &Path) -> Option<Value> {
    let Read::Json(config) = store::read_json(path) else {
        return None;
    };
    config
        .get("oauthAccount")
        .filter(|v| v.is_object())
        .cloned()
}

/// `<accountUuid>/<organizationUuid>`; both are required (an address can hold two metered accounts).
#[must_use]
pub fn account_key(block: &Value) -> Option<String> {
    let text = |field: &str| {
        block
            .get(field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    Some(format!(
        "{}/{}",
        text("accountUuid")?,
        text("organizationUuid")?
    ))
}

#[must_use]
pub fn email(block: &Value) -> Option<String> {
    block
        .get("emailAddress")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_uuids_make_a_key_and_one_does_not() {
        let both: Value =
            serde_json::json!({"accountUuid": "a", "organizationUuid": "o", "emailAddress": "e@x"});
        assert_eq!(account_key(&both).as_deref(), Some("a/o"));
        assert_eq!(email(&both).as_deref(), Some("e@x"));
        assert_eq!(account_key(&serde_json::json!({"accountUuid": "a"})), None);
    }

    #[test]
    fn reads_the_block_from_a_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CONFIG_BASENAME);
        assert!(identity_block(&path).is_none());
        std::fs::write(
            &path,
            r#"{"oauthAccount":{"accountUuid":"a","organizationUuid":"o"}}"#,
        )
        .unwrap();
        assert_eq!(
            account_key(&identity_block(&path).unwrap()).as_deref(),
            Some("a/o")
        );
    }
}
