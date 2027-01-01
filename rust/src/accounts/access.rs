//! What lets an account in, now: its key, the token of its sign-in, or the one its vendor's
//! program prints, with the address and the headers its calls go with. The router, the
//! catalogues and the usage pages all ask here.
//!
//! Keys and sign-ins are the fleet's: they stand in its store under the account's name, for all its
//! machines. Nobody renews a sign-in here. Who finds one at its end asks for a newer one
//! ([`crate::fleet::logins::newer`]).

use crate::accounts::oauth::login::{Login, revoke};
use crate::accounts::oauth::store as logins;
use crate::accounts::store::load_key;
use crate::fleet::entries::{self, Kind};
use crate::fleet::store::Store;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Profile;
use crate::model::time::{js, now_ms};
use crate::providers::keyed::table::{Row, fill};
use crate::providers::keyed::{Source, Tokens};
use crate::providers::{Access, AuthKind, Credential, ProviderId, keyed, zai};

/// What the store has of an account that lets it in.
const LETS_IN: [Kind; 3] = [Kind::ApiKey, Kind::Login, Kind::YearToken];

/// A token refused this soon after it came is not renewed again: the company refuses the account
/// then, whatever it goes by.
const JUST_CAME_MS: i64 = 60_000;

/// The accounts of one home, as requests need them. Every call may read a file, run a program or
/// ask a company, so async callers put it off the runtime's workers.
#[derive(Debug, Clone, Copy)]
pub struct Keeper<'a> {
    pub home: &'a Home,
    pub env: &'a Env,
}

fn kind_of(profile: &Profile) -> Option<AuthKind> {
    profile.scheme().map(|scheme| scheme.kind)
}

/// The access that a sign-in gives.
fn by_login(login: &Login) -> Access {
    let token = Credential::Login(login.access_token.clone());
    let mut access = Access::new(Some(login.base_url()), token);
    let header = login.account_header();
    let header = header.map(|(name, value)| (name.to_owned(), value.to_owned()));
    access.headers.extend(header);
    access
}

/// The login in `newer`, unless it ended.
fn still(newer: &entries::Login) -> Result<Login, String> {
    if let Some(why) = &newer.ended {
        return Err(why.clone());
    }
    Login::of(&newer.grant).map_err(|why| why.to_string())
}

impl Keeper<'_> {
    /// How a request of this account is sent.
    ///
    /// # Errors
    ///
    /// The account cannot be used now; the message says what to do.
    pub fn access(&self, profile: &Profile) -> Result<Access, String> {
        let endpoint = profile.endpoint.clone().or_else(|| {
            (profile.provider == ProviderId::Zai).then(|| zai::anthropic_base(self.env))
        });
        let endpoint = endpoint.as_deref();
        let mut access = self.let_in(profile, endpoint)?;
        if let Some(token) = self.exchanged(profile, &access, endpoint)? {
            access = Access::new(endpoint, Credential::Secret(token));
        }
        access.headers.extend(profile.headers.clone());
        access.asked.clone_from(&profile.asked);
        Ok(access)
    }

    /// The access that the account's own credential gives.
    fn let_in(&self, profile: &Profile, endpoint: Option<&str>) -> Result<Access, String> {
        let name = &profile.name;
        match kind_of(profile) {
            None => Err(format!("{} has no way to sign in", profile.provider)),
            Some(AuthKind::NoAuth) => {
                let server = profile.server.as_ref().map(|server| server.url.as_str());
                Ok(Access::new(server, Credential::None))
            }
            Some(AuthKind::MintedKey | AuthKind::ApiKey) => {
                let key = load_key(self.home, name)?;
                let key = key.ok_or_else(|| {
                    format!("{name} has no key: run `cdeck account login {name}`")
                })?;
                Ok(Access::new(endpoint, Credential::Secret(key.api_key)))
            }
            Some(AuthKind::SubscriptionOAuth) => Ok(by_login(&self.login(name)?)),
            Some(AuthKind::VendorProgram) => {
                let row = keyed::row(profile.provider.as_str());
                let argv = row.and_then(Row::command_argv);
                let argv = argv.ok_or_else(|| format!("{} has no command", profile.provider))?;
                let token = self.told(profile, &Source::Command(&argv), "")?;
                Ok(Access::new(endpoint, Credential::Secret(token)))
            }
        }
    }

    /// The token that a provider gives for the credential, where it wants one of its own.
    fn exchanged(
        &self,
        profile: &Profile,
        access: &Access,
        endpoint: Option<&str>,
    ) -> Result<Option<String>, String> {
        let row = keyed::row(profile.provider.as_str());
        let Some((row, token)) = row.and_then(|row| Some((row, row.token()?))) else {
            return Ok(None);
        };
        let mut values = row.values_in(endpoint.unwrap_or(&row.base));
        values.extend(profile.asked.clone());
        let address = fill(&token.url, &values).map_err(|name| {
            let whose = &profile.name;
            format!("{whose} needs {name}: add the account again")
        })?;
        let secret = access.credential.token().unwrap_or_default();
        let source = Source::Exchange(token, &address);
        self.told(profile, &source, secret).map(Some)
    }

    /// The token that `source` tells for the account, held while it is good.
    fn told(&self, profile: &Profile, source: &Source<'_>, secret: &str) -> Result<String, String> {
        let token = Tokens::shared().get(&self.held_as(profile), source, secret, js(now_ms()));
        token.map_err(|why| format!("{}: {why}", profile.name))
    }

    fn held_as(&self, profile: &Profile) -> String {
        format!("{}/{}", self.home.root().display(), profile.name)
    }

    /// The company refused `refused`: whether another token is to be had for the account now.
    #[must_use]
    pub fn again(&self, profile: &Profile, refused: &str) -> bool {
        let is_other = || {
            let access = self.access(profile);
            access.is_ok_and(|access| access.credential.token() != Some(refused))
        };
        Tokens::shared().forget(&self.held_as(profile));
        // A newer one may have come from another machine, or only the token had for it was old.
        if is_other() {
            return true;
        }
        let is_a_login = kind_of(profile) == Some(AuthKind::SubscriptionOAuth);
        is_a_login && self.renewed(&profile.name) && is_other()
    }

    /// Whether the refused sign-in of `name` was renewed. One that cannot be has ended.
    fn renewed(&self, name: &str) -> bool {
        let key = Kind::Login.of(name);
        let Ok(Some((held, login))) = logins::load(self.home, name) else {
            return false;
        };
        if login.refresh_token.is_some() {
            let is_new = now_ms() - held.from_ms < JUST_CAME_MS;
            return !is_new && crate::fleet::logins::newer(self.home, &key, &held).is_some();
        }
        let company = &login.company;
        let why = format!("{company} signed the account out; sign in again");
        let ended = entries::Login {
            ended: Some(why),
            ..held
        };
        if let Err(why) = crate::fleet::logins::keep(self.home, &key, &ended) {
            tracing::warn!(%key, %why, "the end of a sign-in was not kept");
        }
        false
    }

    /// Whether the account has nothing to sign a request with until the person signs in. A store
    /// that cannot be read says nothing about that.
    #[must_use]
    pub fn signed_out(&self, profile: &Profile) -> bool {
        match kind_of(profile) {
            Some(AuthKind::MintedKey | AuthKind::ApiKey) => {
                matches!(load_key(self.home, &profile.name), Ok(None))
            }
            Some(AuthKind::SubscriptionOAuth) => {
                let login = logins::load(self.home, &profile.name);
                login.is_ok_and(|login| login.is_none_or(|(held, _)| held.ended.is_some()))
            }
            _ => false,
        }
    }

    /// End the account's sign-in: at its company, where that takes it, and on every machine of the
    /// fleet. Whether there was one, or a key.
    ///
    /// # Errors
    ///
    /// The store was not written.
    pub fn sign_out(&self, profile: &Profile) -> Result<bool, String> {
        let held = logins::load(self.home, &profile.name);
        let held = held.into_iter().flatten();
        held.for_each(|(_, login)| revoke(&login));
        Tokens::shared().forget(&self.held_as(profile));
        let all = LETS_IN.map(|kind| (kind.of(&*profile.name), None));
        let gone = Store::of(self.home).and_then(|store| store.change(|_| all.to_vec()));
        gone.map_err(|why| why.to_string())
    }

    /// What lets the account `from` in goes with it to its new name.
    ///
    /// # Errors
    ///
    /// The store was not written; nothing has moved.
    pub fn moved(&self, from: &str, to: &str) -> Result<(), String> {
        let store = Store::of(self.home).map_err(|why| why.to_string())?;
        let moved = store.change(|entries| {
            let kinds = LETS_IN.iter();
            let moved = kinds.flat_map(|kind| entries.moved(&kind.of(from), &kind.of(to)));
            moved.collect()
        });
        moved.map(drop).map_err(|why| why.to_string())
    }

    /// The login of the account `name`, with a token good for a while yet.
    ///
    /// # Errors
    ///
    /// There is none; the message says what to do.
    pub fn login(&self, name: &str) -> Result<Login, String> {
        let in_words = |why| format!("{name}: {why} (`cdeck account login {name}`)");
        let held = logins::load(self.home, name).map_err(in_words)?;
        let Some((held, login)) = held else {
            return Err(format!(
                "{name} is signed out: run `cdeck account login {name}`"
            ));
        };
        let now = now_ms();
        if held.ended.is_some() || !login.needs_refresh(now) {
            return still(&held).map_err(in_words);
        }
        match crate::fleet::logins::newer(self.home, &Kind::Login.of(name), &held) {
            Some(newer) => still(&newer).map_err(in_words),
            // Nobody could renew it, and its token still has minutes to run.
            None if login.expires_in_ms(now).is_some_and(|ms| ms > 0) => Ok(login),
            None => Err(format!(
                "{name}: its sign-in has run out and could not be renewed; it is tried again"
            )),
        }
    }
}
