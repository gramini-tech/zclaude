//! Who may mint the next token for a login, and where that token has to land
//! (Node's credentials/lineage.js; memory `oauth-one-refresher`).
//!
//! An Anthropic login is a lineage: an access token and the refresh token that
//! mints the next pair. The server rotates the refresh token on every use and
//! retires the old one at once, so a lineage has room for exactly one
//! refresher; the loser of a race gets `invalid_grant`, and Claude Code answers
//! that by signing out. Two rules follow, and this module is the only place in
//! the Rust tree that mints a token:
//!
//! 1. A lineage is refreshed only when nothing else can be holding it. The
//!    default login belongs to Claude Code (the CLI, the editor extension and
//!    the desktop app refresh it on their own clock, taking no lock), and so
//!    does any profile with a live unrouted session. An unknown session list
//!    reads as busy.
//! 2. A refresh that does happen is written into every copy that held the old
//!    token, Keychain and file, before anything else runs. The file is only
//!    written where it already exists.
//!
//! The default login is still read as a guard: a login copied into a profile
//! by hand shares its lineage, and refreshing that copy would sign the default
//! login out. It is never written.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use crate::model::credentials::{self, Login, OAuth};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::model::store;
use crate::providers::ProviderId;
use serde_json::{Value, json};

use crate::harness::processes::Ps;
use crate::model::web;
use crate::service::busy;
use crate::service::keychain::Keychain;

pub const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
/// Claude Code's public OAuth client. A refresh grant is bound to the client it was issued for.
pub const OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
/// How long the token endpoint is given to be reached, and to answer. The grant is spent when it
/// arrives there and its answer is the only copy of the new token, so giving up early can lose the
/// login (23 Dec 2026: 10 s, no answer, `invalid_grant` an hour later). Both tries fit
/// inside the credentials lock's 60 s.
const REFRESH_CONNECT: Duration = Duration::from_secs(8);
const REFRESH_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    /// The default login: Claude Code's, read only here.
    Slot,
    Profile,
}

/// One place a login can be: a Keychain item and the plaintext file beside the config directory.
#[derive(Debug, Clone)]
pub struct Store {
    pub kind: StoreKind,
    pub name: String,
    pub service: String,
    pub file: PathBuf,
    pub login: Option<OAuth>,
    /// Why the Keychain would not answer.
    pub unreadable: Option<String>,
    /// Fingerprint of the Keychain copy's refresh token.
    pub lineage: Option<String>,
    /// The same for the plaintext copy.
    pub file_lineage: Option<String>,
}

/// What a refresh runs against.
pub struct Machine<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
    pub keychain: &'a dyn Keychain,
    pub ps: Ps<'a>,
    pub token_url: &'a str,
    pub cwd: PathBuf,
}

/// An Anthropic profile's name and canonical config directory.
fn anthropic_profiles(machine: &Machine<'_>) -> Vec<(String, String)> {
    Registry::read(&machine.home.registry(), &machine.cwd)
        .0
        .profiles
        .into_iter()
        .filter(|p| p.provider == ProviderId::Anthropic)
        .filter_map(|p| Some((p.name.clone(), p.dir()?.to_owned())))
        .collect()
}

fn place(kind: StoreKind, name: &str, login: &Login) -> Store {
    Store {
        kind,
        name: name.to_owned(),
        service: login.keychain_service(),
        file: login.file(),
        login: None,
        unreadable: None,
        lineage: None,
        file_lineage: None,
    }
}

impl Machine<'_> {
    /// One store as it stands: its login from each copy that answers, and why
    /// the Keychain would not when it did not. A Keychain that refuses looks
    /// exactly like a store that holds nothing, and reading it as empty is how
    /// a tool decides nobody else has the lineage.
    #[must_use]
    pub fn read_store(&self, mut store: Store) -> Store {
        let file_login = std::fs::read_to_string(&store.file)
            .ok()
            .and_then(|text| credentials::parse_login(&text));
        let account = credentials::credential_account(self.env);
        let keychain_login = if self.keychain.enabled() {
            match self.keychain.read(&store.service, &account) {
                Ok(text) => text.and_then(|t| credentials::parse_login(&t)),
                Err(error) => {
                    store.unreadable = Some(error.to_string());
                    None
                }
            }
        } else {
            file_login.clone()
        };
        store.lineage = keychain_login.as_ref().and_then(OAuth::lineage);
        store.file_lineage = file_login.as_ref().and_then(OAuth::lineage);
        store.login = keychain_login;
        store
    }

    #[must_use]
    pub fn profile_store(&self, name: &str, dir: &str) -> Store {
        self.read_store(place(
            StoreKind::Profile,
            name,
            &Login::Profile {
                canonical_dir: dir.to_owned(),
            },
        ))
    }

    /// Every store that could hold an Anthropic login: the default login, then one per Anthropic profile.
    #[must_use]
    pub fn all_stores(&self, known: Option<&Store>) -> Vec<Store> {
        let home_dir = self.env.pick("HOME").map(PathBuf::from).unwrap_or_default();
        let slot = self.read_store(place(
            StoreKind::Slot,
            "the default login",
            &Login::Default { home_dir },
        ));
        let mut stores = vec![slot];
        for (name, dir) in anthropic_profiles(self) {
            match known.filter(|k| k.name == name) {
                Some(held) => stores.push(held.clone()),
                None => stores.push(self.profile_store(&name, &dir)),
            }
        }
        stores
    }
}

/// Whether cdeck may mint the next token in a lineage, and who holds it.
#[derive(Debug, Clone)]
pub struct Right {
    pub allowed: bool,
    pub reason: String,
    pub holders: Vec<Store>,
}

/// Node's `refreshRight`. `busy` is `None` when the session list could not be established.
#[must_use]
pub fn refresh_right(
    lineage: Option<&str>,
    stores: &[Store],
    busy: Option<&BTreeSet<String>>,
) -> Right {
    let refuse = |reason: &str, holders: Vec<Store>| Right {
        allowed: false,
        reason: reason.to_owned(),
        holders,
    };
    let Some(lineage) = lineage else {
        return refuse("there is no refresh token to spend", Vec::new());
    };
    let holders: Vec<Store> = stores
        .iter()
        .filter(|s| {
            s.lineage.as_deref() == Some(lineage) || s.file_lineage.as_deref() == Some(lineage)
        })
        .cloned()
        .collect();
    if holders.is_empty() {
        return refuse("no store holds this login", holders);
    }
    if holders.iter().any(|s| s.kind == StoreKind::Slot) {
        return refuse(
            "this login is also the default Claude Code login, which Claude Code and the editor extension refresh on their own clock",
            holders,
        );
    }
    let Some(busy) = busy else {
        return refuse(
            "which profiles have a session running could not be established",
            holders,
        );
    };
    if let Some(live) = holders.iter().find(|s| busy.contains(&s.name)) {
        let reason = format!(
            "\"{}\" has a session running, which refreshes this login itself",
            live.name
        );
        return refuse(&reason, holders);
    }
    let reason = if holders.len() > 1 {
        format!(
            "{} stores hold it, and all of them are written",
            holders.len()
        )
    } else {
        "nothing else holds it".to_owned()
    };
    Right {
        allowed: true,
        reason,
        holders,
    }
}

/// What asking the token endpoint came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Grant {
    Ok {
        blob: Value,
        rotated: bool,
    },
    /// The server named the grant as the problem: this lineage is finished.
    Dead(String),
    /// Anything ambiguous: a wrong "dead" verdict retires a live login.
    Transient(String),
}

/// Node's `refreshCredential`: one refresh-token grant, and the login with the new tokens applied.
#[must_use]
pub fn refresh_credential(blob: &Value, token_url: &str, now_ms: f64) -> Grant {
    let oauth = blob.get("claudeAiOauth").and_then(Value::as_object);
    let Some(refresh_token) = oauth
        .and_then(|o| o.get("refreshToken"))
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
    else {
        return Grant::Dead("no refresh token stored".into());
    };
    let client = match web::waiting()
        .connect_timeout(REFRESH_CONNECT)
        .timeout(REFRESH_TIMEOUT)
        .build()
    {
        Ok(client) => client,
        Err(error) => return Grant::Transient(error.to_string()),
    };
    let body = json!({ "grant_type": "refresh_token", "refresh_token": refresh_token, "client_id": OAUTH_CLIENT_ID });
    let ask = || client.post(token_url).json(&body).send();
    let response = match ask().or_else(|error| {
        if error.is_connect() {
            return Err(error);
        }
        // Sent, and no answer: the endpoint may never have had it, and then asking again saves the
        // login; if it was spent, asking again says so now and not when the token has run out.
        tracing::warn!(%error, "token refresh unanswered; asking once more");
        ask()
    }) {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(%error, "token refresh failed");
            return Grant::Transient(error.without_url().to_string());
        }
    };
    let status = response.status();
    let payload: Value = response.json().unwrap_or(Value::Null);
    if !status.is_success() {
        let reason = payload.get("error").and_then(Value::as_str);
        return if reason == Some("invalid_grant") && matches!(status.as_u16(), 400 | 401 | 403) {
            Grant::Dead("invalid_grant".into())
        } else {
            Grant::Transient(
                reason.map_or_else(|| format!("HTTP {}", status.as_u16()), str::to_owned),
            )
        };
    }
    let Some(access) = payload.get("access_token").and_then(Value::as_str) else {
        return Grant::Transient("no access token in the response".into());
    };
    let new_refresh = payload.get("refresh_token").and_then(Value::as_str);
    let rotated = new_refresh.is_some_and(|t| t != refresh_token);
    Grant::Ok {
        blob: apply_grant(
            blob,
            &payload,
            access,
            rotated.then_some(new_refresh).flatten(),
            now_ms,
        ),
        rotated,
    }
}

/// Node's `applyGrant`: `{...oauth, accessToken, expiresAt?, refreshToken? (if rotated), scopes?}`, in that key order.
fn apply_grant(
    blob: &Value,
    payload: &Value,
    access: &str,
    rotated: Option<&str>,
    now_ms: f64,
) -> Value {
    let mut out = blob.clone();
    if let Some(oauth) = out.get_mut("claudeAiOauth").and_then(Value::as_object_mut) {
        oauth.insert("accessToken".into(), access.into());
        if let Some(seconds) = payload
            .get("expires_in")
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite())
        {
            oauth.insert("expiresAt".into(), number(now_ms + seconds * 1000.0));
        }
        if let Some(token) = rotated {
            oauth.insert("refreshToken".into(), token.into());
        }
        if let Some(scope) = payload.get("scope").and_then(Value::as_str) {
            oauth.insert(
                "scopes".into(),
                Value::Array(scope.split(' ').map(Value::from).collect()),
            );
        }
    }
    out
}

/// A millisecond count as JavaScript prints it: an integer when it is one.
#[allow(clippy::cast_possible_truncation)]
fn number(ms: f64) -> Value {
    if ms.fract() == 0.0 && ms.abs() < 9.0e15 {
        Value::from(ms as i64)
    } else {
        Value::from(ms)
    }
}

/// How a refresh ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Refreshed {
    Ok {
        rotated: bool,
        written: Vec<String>,
        /// Stores left holding a spent token: `(store, why)`.
        failed: Vec<(String, String)>,
    },
    Dead(String),
    Transient(String),
    NotOurs(String),
}

impl Machine<'_> {
    /// The one way anything mints a token: decide whether the lineage is
    /// ours to refresh, refresh it once, write it everywhere it lives. The
    /// caller holds the credentials lock; `known` is the store it just read.
    #[must_use]
    pub fn refresh_lineage(&self, lineage: Option<&str>, known: &Store, now_ms: f64) -> Refreshed {
        // Read inside the lock, not before it: the decision about who owns this
        // lineage is only worth anything if nothing can move it in between.
        let stores = self.all_stores(Some(known));
        let profiles = anthropic_profiles(self);
        let busy = busy::busy_profiles(self.home, &profiles, self.ps);
        let right = refresh_right(lineage, &stores, busy.as_ref());
        if !right.allowed {
            tracing::debug!(reason = %right.reason, "not ours to refresh");
            return Refreshed::NotOurs(right.reason);
        }
        self.refresh_and_fan_out(&right.holders, lineage, now_ms)
    }

    /// The fan-out is not best-effort. The moment the server answers, every
    /// copy of the old refresh token is dead, so a store that cannot be
    /// written is a login that will stop working, and it is named.
    fn refresh_and_fan_out(
        &self,
        holders: &[Store],
        lineage: Option<&str>,
        now_ms: f64,
    ) -> Refreshed {
        let Some(source) = holders.iter().find_map(|s| s.login.as_ref()) else {
            return Refreshed::Dead("no store holds this login any more".into());
        };
        let (blob, rotated) = match refresh_credential(&source.blob, self.token_url, now_ms) {
            Grant::Ok { blob, rotated } => (blob, rotated),
            Grant::Dead(detail) => return Refreshed::Dead(detail),
            Grant::Transient(detail) => return Refreshed::Transient(detail),
        };
        let secret = blob.to_string();
        let account = credentials::credential_account(self.env);
        let mut written = Vec::new();
        let mut failed = Vec::new();
        for store in holders {
            match self.write_store(store, lineage, &secret, &account) {
                Ok(()) => written.push(store.name.clone()),
                Err(why) => {
                    tracing::error!(store = %store.name, "a store was left holding a spent token");
                    failed.push((store.name.clone(), why));
                }
            }
        }
        tracing::info!(
            rotated,
            ?written,
            failed = failed.len(),
            "lineage refreshed"
        );
        Refreshed::Ok {
            rotated,
            written,
            failed,
        }
    }

    fn write_store(
        &self,
        store: &Store,
        lineage: Option<&str>,
        secret: &str,
        account: &str,
    ) -> Result<(), String> {
        if store.kind == StoreKind::Slot {
            return Err("the default login is never written".into());
        }
        if self.keychain.enabled() && store.lineage.as_deref() == lineage {
            self.keychain.write(&store.service, account, secret)?;
        }
        // Only where a file already is: creating one would put on disk a secret the Keychain was keeping off it.
        if store.file_lineage.as_deref() == lineage
            || (!self.keychain.enabled() && store.lineage.as_deref() == lineage)
        {
            store::write_text_atomic(&store.file, &format!("{secret}\n"), 0o600)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

impl Machine<'_> {
    /// The Anthropic profiles in the registry, `(name, canonical config dir)`.
    #[must_use]
    pub fn anthropic_profiles(&self) -> Vec<(String, String)> {
        anthropic_profiles(self)
    }
}
