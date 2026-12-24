//! The `oauthAccount` block of a Claude Code config file, and nothing else in
//! it. Claude Code keeps the signed-in account's identity there; cdeck reads it
//! to say which account a login is, and writes it in one place only: putting a
//! profile's own previous identity back when a sign-in landed on the wrong
//! account. The default login's `~/.claude.json` is never written.

use std::io;
use std::path::Path;

use crate::model::paths::canonical_config_dir;
use crate::model::registry::Binding;
use crate::model::store;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::accounts::paths::config_file_in;

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error(
        "{path} is not valid JSON. Nothing was changed; move it aside and sign in again to rebuild it."
    )]
    Unparseable { path: String },
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// How a signed-in account reads in a list (Node's `describeIdentity`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub email: Option<String>,
    pub organization: Option<String>,
    pub organization_uuid: Option<String>,
    pub account_uuid: Option<String>,
    pub seat: Option<String>,
    /// The plan size the credential's `rateLimitTier` names, cached when the profile was last used.
    pub tier: Option<String>,
    pub organization_tier: Option<String>,
}

/// What a config file holds.
#[derive(Debug, PartialEq)]
pub enum Config {
    Missing,
    Json(Value),
    Unparseable,
}

fn read_config(path: &Path) -> Config {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Config::Missing,
        Err(_) => return Config::Unparseable,
    };
    match serde_json::from_str(&text) {
        Ok(value) => Config::Json(value),
        Err(_) => Config::Unparseable,
    }
}

fn oauth_account(config: &Value) -> Option<&Value> {
    config.get("oauthAccount").filter(|v| v.is_object())
}

/// The account Claude Code believes it is signed in as: the raw block.
pub fn read_identity_block(config_dir: &str) -> Result<Option<Value>, IdentityError> {
    let path = config_file_in(config_dir);
    match read_config(&path) {
        Config::Json(config) => Ok(oauth_account(&config).cloned()),
        Config::Missing => Ok(None),
        Config::Unparseable => Err(IdentityError::Unparseable {
            path: path.display().to_string(),
        }),
    }
}

fn text(account: &Value, key: &str) -> Option<String> {
    account.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// A description of an identity block that a list can print.
#[must_use]
pub fn describe_identity(account: Option<&Value>) -> Option<Identity> {
    let account = account?;
    Some(Identity {
        email: text(account, "emailAddress"),
        organization: text(account, "organizationName"),
        organization_uuid: text(account, "organizationUuid"),
        account_uuid: text(account, "accountUuid"),
        seat: text(account, "seatTier"),
        tier: text(account, "userRateLimitTier"),
        organization_tier: text(account, "organizationRateLimitTier"),
    })
}

/// The account an identity names, or `None` when it names none: both uuids are required.
#[must_use]
pub fn binding_of(identity: Option<&Identity>) -> Option<Binding> {
    let identity = identity?;
    Binding::from_value(&serde_json::to_value(identity).unwrap_or(Value::Null))
}

/// Whether two bindings name one account. Uuids only; the labels are decoration.
#[must_use]
pub fn same_binding(a: Option<&Binding>, b: Option<&Binding>) -> bool {
    a.is_some_and(|a| b.is_some_and(|b| a.same_account(b)))
}

/// Replace the identity block, leaving every other key exactly as it was, through
/// the one atomic writer. The caller holds the config lock while this runs.
pub fn write_identity_block(
    config_dir: &str,
    account: Option<&Value>,
) -> Result<(), IdentityError> {
    let path = config_file_in(config_dir);
    let mut next = match read_config(&path) {
        Config::Missing => Map::new(),
        Config::Json(Value::Object(config)) => config,
        Config::Json(_) | Config::Unparseable => {
            return Err(IdentityError::Unparseable {
                path: path.display().to_string(),
            });
        }
    };
    match account {
        Some(account) => {
            next.insert("oauthAccount".into(), account.clone());
        }
        None => {
            let _ = next.shift_remove("oauthAccount");
        }
    }
    let mut text = serde_json::to_string_pretty(&Value::Object(next)).unwrap_or_default();
    text.push('\n');
    store::write_text_atomic(&path, &text, 0o600)?;
    Ok(())
}

/// The identity of the config directory `dir` names, or `None` when it cannot be read or names none.
#[must_use]
pub fn identity_in(dir: &str) -> Option<Identity> {
    let canonical = canonical_config_dir(dir, std::path::Path::new("/")).ok()?;
    describe_identity(read_identity_block(&canonical).ok()?.as_ref())
}

/// The `oauthAccount` block of the config file at `path`, `None` when absent or unreadable.
#[must_use]
pub fn block_in(path: &Path) -> Option<Value> {
    let Config::Json(config) = read_config(path) else {
        return None;
    };
    oauth_account(&config).cloned()
}

/// The account key (`<accountUuid>/<organizationUuid>`) the config file at `path` is signed in as.
#[must_use]
pub fn account_key_in(path: &Path) -> Option<String> {
    binding_of(describe_identity(block_in(path).as_ref()).as_ref()).map(|b| b.account_key())
}

/// Where a Claude login's usage, pace and sessions are filed, for every writer and reader
/// (the usage poller, the router's ranking and its own header readings, the listings,
/// launch): the account its config is signed in to now, else the account the profile is
/// bound to, else `slot:<name>`. The binding matters on a machine whose login came by
/// `cdeck sync login`, which writes the credential but no `oauthAccount` block (mini,
/// 21 Dec 2026: the poller filed four accounts under `slot:` while the ranking read their
/// uuids, and ranked a full account as empty).
#[must_use]
pub fn filed_under(signed_in: Option<&Identity>, bound: Option<&Binding>, slot: &str) -> String {
    binding_of(signed_in)
        .or_else(|| bound.cloned())
        .map_or_else(|| format!("slot:{slot}"), |b| b.account_key())
}

/// [`filed_under`] for a login whose config file is at `config_file`.
#[must_use]
pub fn filed_under_file(config_file: &Path, bound: Option<&Binding>, slot: &str) -> String {
    filed_under(
        describe_identity(block_in(config_file).as_ref()).as_ref(),
        bound,
        slot,
    )
}
