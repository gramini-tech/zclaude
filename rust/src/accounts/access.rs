//! What lets an account in, now: its key, the token of its sign-in, or the one its vendor's
//! program prints, with the address and the headers its calls go with. The router, the
//! catalogues and the usage pages all ask here, so a key is read from the machine's store once and
//! a sign-in is refreshed by one caller, whoever asks first.
//!
//! What is held is held for the process, by the profile's own directory. A key is read again after
//! [`KEY_MS`]; a sign-in is refreshed shortly before it runs out, and what the refresh gave is
//! kept before anybody uses it, since the token it replaces is dead at the company. A login whose
//! refresh is refused for good is [`Kept::Dead`] until somebody signs in again.
//!
//! Claude Code's own logins are not here: `router::machine` reads those, and never refreshes them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use crate::accounts::clock::Now;
use crate::accounts::oauth::login::{Login, RefreshLocks, Refused, refresh, revoke};
use crate::accounts::oauth::store as logins;
use crate::accounts::store::{GivenKey, delete_key, key_at, key_home, load_key, save_key};
use crate::accounts::support;
use crate::model::env::Env;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::time::{js, now_ms};
use crate::providers::keyed::table::{Row, fill};
use crate::providers::keyed::{Source, Tokens};
use crate::providers::{Access, AuthKind, Credential, ProviderId, keyed, zai};

/// How long a key read from the store is held.
const KEY_MS: i64 = 10 * 60_000;
/// How long after a login could not be saved it is tried again.
const SAVE_AGAIN_MS: i64 = 60_000;

/// Held in the account's directory while its sign-in is refreshed or moved.
const TURN: &str = "oauth-login.lock";

/// What is held of one account.
#[derive(Debug, Clone)]
enum Kept {
    Key {
        key: String,
        read_at: i64,
    },
    Login {
        login: Box<Login>,
        /// When it last could not be saved: it is only in memory until it is.
        unsaved: Option<i64>,
    },
    /// The company refused the refresh for good, in these words.
    Dead(String),
}

static HELD: Mutex<BTreeMap<PathBuf, Kept>> = Mutex::new(BTreeMap::new());
static REFRESHES: LazyLock<RefreshLocks> = LazyLock::new(RefreshLocks::default);

fn held() -> MutexGuard<'static, BTreeMap<PathBuf, Kept>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Drop what is held of the account in this directory: its key or its sign-in changed.
pub fn forget(root: &Path) {
    held().remove(root);
    Tokens::shared().forget(&root.to_string_lossy());
}

/// The accounts of one home, as requests need them. Every call may read a file, run a program or
/// ask a company, so async callers put it off the runtime's workers.
#[derive(Debug, Clone, Copy)]
pub struct Keeper<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
}

impl Keeper<'_> {
    /// How a request of this account is sent.
    ///
    /// # Errors
    ///
    /// The account cannot be used now; the message says what to do.
    pub fn access(&self, registry: &Registry, profile: &Profile) -> Result<Access, String> {
        let root = key_home(self.home, registry, &profile.name).0;
        let kind = profile
            .scheme()
            .map(|scheme| scheme.kind)
            .ok_or_else(|| format!("{} has no way to sign in", profile.provider))?;
        let endpoint = profile.endpoint.clone().or_else(|| {
            (profile.provider == ProviderId::Zai).then(|| zai::anthropic_base(self.env))
        });
        let row = keyed::row(profile.provider.as_str());
        let mut access = match kind {
            AuthKind::NoAuth => Access::new(
                profile.server.as_ref().map(|server| server.url.as_str()),
                Credential::None,
            ),
            AuthKind::MintedKey | AuthKind::ApiKey => {
                let key = self.held_key(&root)?.ok_or_else(|| {
                    format!(
                        "{0} has no key here: run `cdeck account login {0}`",
                        profile.name
                    )
                })?;
                Access::new(endpoint.as_deref(), Credential::Secret(key))
            }
            AuthKind::SubscriptionOAuth => {
                let login = self.login(&root, &profile.name)?;
                let mut access = Access::new(
                    Some(login.base_url()),
                    Credential::Login(login.access_token.clone()),
                );
                if let Some((name, value)) = login.account_header() {
                    access.headers.push((name.to_owned(), value.to_owned()));
                }
                access
            }
            AuthKind::VendorProgram => {
                let argv = row
                    .and_then(Row::command_argv)
                    .ok_or_else(|| format!("{} has no command", profile.provider))?;
                let token = Tokens::shared()
                    .get(
                        &root.to_string_lossy(),
                        &Source::Command(&argv),
                        "",
                        js(now_ms()),
                    )
                    .map_err(|why| format!("{}: {why}", profile.name))?;
                Access::new(endpoint.as_deref(), Credential::Secret(token))
            }
            AuthKind::OAuthLineage => {
                return Err(format!("{}'s login is Claude Code's own", profile.name));
            }
        };
        if let Some(row) = row
            && let Some(token) = row.token()
        {
            let mut values = row.values_in(endpoint.as_deref().unwrap_or(&row.base));
            values.extend(profile.asked.clone());
            let secret = access.credential.token().unwrap_or_default();
            let address = fill(&token.url, &values)
                .map_err(|name| format!("{} needs {name}: add the account again", profile.name))?;
            let exchanged = Tokens::shared()
                .get(
                    &root.to_string_lossy(),
                    &Source::Exchange(token, &address),
                    secret,
                    js(now_ms()),
                )
                .map_err(|why| format!("{}: {why}", profile.name))?;
            access = Access::new(endpoint.as_deref(), Credential::Secret(exchanged));
        }
        access.headers.extend(profile.headers.clone());
        access.asked.clone_from(&profile.asked);
        Ok(access)
    }

    /// The company refused `refused`: whether another token is to be had for the account now.
    #[must_use]
    pub fn again(&self, registry: &Registry, profile: &Profile, refused: &str) -> bool {
        let root = key_home(self.home, registry, &profile.name).0;
        let other = || {
            self.access(registry, profile)
                .is_ok_and(|access| access.credential.token() != Some(refused))
        };
        Tokens::shared().forget(&root.to_string_lossy());
        if profile.scheme().map(|s| s.kind) != Some(AuthKind::SubscriptionOAuth) {
            held().remove(&root);
            return other();
        }
        // Somebody else may have refreshed it already, or only the token had for it was old.
        if other() {
            return true;
        }
        let Ok(Some(login)) = self.held_login(&root) else {
            return false;
        };
        if login.refresh_token.is_none() {
            let why = format!(
                "{} is signed out by its company; sign in again",
                login.company
            );
            held().insert(root, Kept::Dead(why));
            return false;
        }
        self.renew(&root, &login).is_ok() && other()
    }

    /// Whether the account has nothing to sign a request with until the person signs in. A store
    /// that cannot be read says nothing about that.
    #[must_use]
    pub fn signed_out(&self, registry: &Registry, profile: &Profile) -> bool {
        let root = key_home(self.home, registry, &profile.name).0;
        match profile.scheme().map(|scheme| scheme.kind) {
            Some(AuthKind::MintedKey | AuthKind::ApiKey) => {
                matches!(self.held_key(&root), Ok(None))
            }
            Some(AuthKind::SubscriptionOAuth) => match self.held_login(&root) {
                Ok(login) => login.is_none(),
                Err(_) => matches!(held().get(&root), Some(Kept::Dead(_))),
            },
            _ => false,
        }
    }

    /// Keep the login a sign-in ended with.
    ///
    /// # Errors
    ///
    /// It could not be written.
    pub fn signed_in(&self, root: &Path, login: &Login) -> Result<&'static str, String> {
        let place = logins::save(root, login, self.env, &support::keychain())?;
        forget(root);
        Ok(place)
    }

    /// End the account's sign-in: at its company, where that takes it, and on this machine.
    /// Answers where a copy was.
    #[must_use]
    pub fn sign_out(&self, registry: &Registry, profile: &Profile) -> Vec<String> {
        if profile.scheme().map(|scheme| scheme.kind) == Some(AuthKind::SubscriptionOAuth) {
            let root = key_home(self.home, registry, &profile.name).0;
            if let Ok(Some(login)) = logins::load(&root, self.env, &support::keychain()) {
                revoke(&login);
            }
        }
        self.drop_credential(registry, profile)
    }

    /// Take the account's credential off this machine. Answers where a copy was.
    fn drop_credential(&self, registry: &Registry, profile: &Profile) -> Vec<String> {
        let root = key_home(self.home, registry, &profile.name).0;
        let kc = support::keychain();
        match profile.scheme().map(|scheme| scheme.kind) {
            Some(AuthKind::MintedKey | AuthKind::ApiKey) => {
                delete_key(self.home, registry, &profile.name, self.env, &kc)
            }
            Some(AuthKind::SubscriptionOAuth) => {
                let from = logins::forget(&root, self.env, &kc);
                forget(&root);
                let _ = std::fs::remove_file(root.join(TURN));
                let _ = std::fs::remove_dir(&root);
                from.into_iter().map(str::to_owned).collect()
            }
            _ => {
                forget(&root);
                Vec::new()
            }
        }
    }

    /// A model account is kept under its name: take what it holds along to a new one, before the
    /// registry says so. The old copy goes once the new one is there.
    ///
    /// # Errors
    ///
    /// The credential could not be read or written under the new name; the old one stands.
    pub fn moved(&self, registry: &Registry, profile: &Profile, to: &str) -> Result<(), String> {
        if !profile.is_model_account() {
            return Ok(());
        }
        let kc = support::keychain();
        let from = key_home(self.home, registry, &profile.name).0;
        match profile.scheme().map(|scheme| scheme.kind) {
            Some(AuthKind::MintedKey | AuthKind::ApiKey) => {
                let Some(key) = load_key(self.home, &profile.name, self.env, &kc)? else {
                    return Ok(());
                };
                let given = GivenKey {
                    api_key: key.api_key,
                    email: key.email,
                    user_id: key.user_id,
                    key_name: key.key_name,
                    source: "manual".to_owned(),
                };
                save_key(self.home, registry, to, &given, self.env, &kc, Now::real())
                    .map_err(|e| e.to_string())?;
                self.drop_credential(registry, profile);
            }
            Some(AuthKind::SubscriptionOAuth) => {
                // No refresh may run between the read and the removal: it would be lost.
                let turn = Lock::acquire(&from.join(TURN), Policy::CREDENTIALS)
                    .map_err(|e| e.to_string())?;
                let Some(login) = self.held_login(&from)? else {
                    return Ok(());
                };
                self.signed_in(&key_home(self.home, registry, to).0, &login)?;
                drop(turn);
                self.drop_credential(registry, profile);
            }
            _ => forget(&from),
        }
        Ok(())
    }

    /// The key as it is held, or read from the store.
    fn held_key(&self, root: &Path) -> Result<Option<String>, String> {
        let now = now_ms();
        if let Some(Kept::Key { key, read_at }) = held().get(root)
            && now - read_at < KEY_MS
        {
            return Ok(Some(key.clone()));
        }
        let Some((key, _)) = key_at(root, self.env, &support::keychain())? else {
            held().remove(root);
            return Ok(None);
        };
        let kept = Kept::Key {
            key: key.clone(),
            read_at: now,
        };
        held().insert(root.to_owned(), kept);
        Ok(Some(key))
    }

    /// The login as it is held, or read from the store.
    fn held_login(&self, root: &Path) -> Result<Option<Login>, String> {
        let now = now_ms();
        let found = held().get(root).cloned();
        match found {
            Some(Kept::Dead(why)) => Err(why),
            Some(Kept::Login { login, unsaved }) => {
                if unsaved.is_some_and(|tried| now - tried >= SAVE_AGAIN_MS) {
                    self.keep(root, &login);
                }
                Ok(Some(*login))
            }
            Some(Kept::Key { .. }) | None => {
                let login = logins::load(root, self.env, &support::keychain())?;
                if let Some(login) = &login {
                    let kept = Kept::Login {
                        login: Box::new(login.clone()),
                        unsaved: None,
                    };
                    held().insert(root.to_owned(), kept);
                }
                Ok(login)
            }
        }
    }

    /// The login with a token good for a while yet.
    fn login(&self, root: &Path, name: &str) -> Result<Login, String> {
        let login = self
            .held_login(root)
            .map_err(|why| format!("{name}: {why} (`cdeck account login {name}`)"))?
            .ok_or_else(|| format!("{name} is signed out: run `cdeck account login {name}`"))?;
        let now = now_ms();
        if !login.needs_refresh(now) {
            return Ok(login);
        }
        match self.renew(root, &login) {
            Ok(renewed) => Ok(renewed),
            // Its company does not answer, and the token still has minutes to run.
            Err(Refused::Later(_)) if login.expires_in_ms(now).is_some_and(|ms| ms > 0) => {
                Ok(login)
            }
            Err(why) => Err(format!("{name}: {why}")),
        }
    }

    /// Refresh a login, one caller at a time on this machine, and keep the result. A daemon that
    /// is being replaced may have refreshed it already: what the store holds is read first.
    fn renew(&self, root: &Path, login: &Login) -> Result<Login, Refused> {
        let done = REFRESHES.refresh(login, |login| {
            let _turn = Lock::acquire(&root.join(TURN), Policy::CREDENTIALS)
                .map_err(|e| Refused::Later(e.to_string()))?;
            let stored = logins::load(root, self.env, &support::keychain())
                .ok()
                .flatten();
            let unsaved = matches!(
                held().get(root),
                Some(Kept::Login {
                    unsaved: Some(_),
                    ..
                })
            );
            if let Some(stored) = stored
                && !unsaved
                && stored.lineage() != login.lineage()
            {
                held().insert(
                    root.to_owned(),
                    Kept::Login {
                        login: Box::new(stored.clone()),
                        unsaved: None,
                    },
                );
                return Ok(stored);
            }
            let renewed = refresh(login)?;
            self.keep(root, &renewed);
            Ok(renewed)
        });
        if let Err(Refused::Again(why)) = &done {
            held().insert(root.to_owned(), Kept::Dead(why.clone()));
        }
        done
    }

    /// Hold a login and write it down; one that cannot be written stays in memory and is tried
    /// again, since the token it replaced is dead.
    fn keep(&self, root: &Path, login: &Login) {
        let unsaved = match logins::save(root, login, self.env, &support::keychain()) {
            Ok(_) => None,
            Err(why) => {
                tracing::error!(
                    login = %login.describe(), %why,
                    "a refreshed sign-in could not be saved; it is held in memory and tried again"
                );
                Some(now_ms())
            }
        };
        held().insert(
            root.to_owned(),
            Kept::Login {
                login: Box::new(login.clone()),
                unsaved,
            },
        );
    }
}
