//! The machine as the router sees it: logins read from the Keychain (never
//! refreshed), Z.ai keys and models, and the snapshot of accounts ranked by
//! room that selection works from (Node's accounts/inventory.js, rank.js and
//! router/catalogue.js for Z.ai). Refreshed every 30 s by the router; a
//! request reads only what the last refresh found.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::accounts::access::Keeper;
use crate::accounts::list::usage_key_of;
use crate::model::credentials::{self, Login, SystemSecurity};
use crate::model::env::Env;
use crate::model::lock;
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::tiers::{Tier, Tiers};
use crate::model::usage::{Observed, ObservedWindow, UsageCache};
use crate::providers::counted::{Counted, Counter};
use crate::providers::keyed;
use crate::providers::limits::{Limits as Declared, Plan};
use crate::providers::{
    self, Access, Billing, Credential, Limits, ModelEntry, ProviderId, Window, WindowStatus, driver,
};
use crate::router::locks::Hold;
use serde_json::Value;

use crate::router::attempt::Logins;
use crate::router::select::{Account, LocalServer, ModelAccount, Snapshot};

const SIGNED_OUT: [&str; 2] = ["unauthorized", "dead"];

/// Whether a usage entry's refusal came from the usage endpoint itself (its detail says so), as
/// opposed to a login missing from the store or unreadable.
fn usage_endpoint_refusal(entry: Option<&Value>) -> bool {
    entry
        .and_then(|e| e.get("detail"))
        .and_then(Value::as_str)
        .is_some_and(|d| d.starts_with("usage endpoint"))
}

/// One account as ranking needs it, whatever its provider (Node's inventory row for an Anthropic
/// login, the fields rank.js reads; a Z.ai, local or key account fills the same row from its
/// own driver: its windows from the readings usage.json holds, its billing from
/// `Driver::billing`).
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent facts, each a field of Node's inventory row
pub struct AccountState {
    pub name: String,
    pub provider: ProviderId,
    pub account_uuid: Option<String>,
    /// How the account is paid for, which decides how ranking spends it.
    pub billing: Billing,
    /// The account is past its plan and spending extra-usage credits, and the owner has not
    /// allowed that (`roles.json` `overageOk`): it counts as full.
    pub overage: bool,
    /// The strongest tier a model server's model is held to (its stand-in, `Tiers::serving`);
    /// it takes that tier and weaker. `None`: no tier limit of its own (a login, or a provider
    /// the route table decides for).
    pub serves: Option<Tier>,
    pub signed_out: bool,
    pub refresh_expired: bool,
    /// When the login's refresh token stops working: a moment the ranking changes at.
    pub refresh_expires_at_ms: Option<f64>,
    /// The access token has run out (it is only a label: the renewal job replaces it).
    pub access_expired: bool,
    pub quarantined: bool,
    pub drifted: bool,
    /// The account the profile is for, as a person reads it: who to sign in as when it needs it.
    pub own: Option<String>,
    /// Taken out of contention by hand (`cdeck account lock`), while the lock holds.
    pub locked: Option<Hold>,
    /// Five-hour windows per weekly budget, learned from its readings (`None`: the prior).
    pub windows_per_week: Option<f64>,
    /// Weekly points a minute of work costs on it, learned (`None`: not yet known).
    pub burn: Option<f64>,
    /// fiveHour, weekly, then the scoped ones (a model's own window) by name.
    pub windows: Vec<Window>,
    pub sessions: u64,
}

impl AccountState {
    /// The plan's size relative to a Pro plan (1 for an account that is not a subscription).
    #[must_use]
    pub const fn weight(&self) -> f64 {
        match self.billing {
            Billing::Subscription { weight } => weight,
            _ => 1.0,
        }
    }
}

impl crate::router::control::App for Machine {
    /// The management page's overview: every account with its usage windows and
    /// flags, the permission mode, the kill switch, the daemon's version.
    /// The page's overview apart from the accounts, which the daemon takes from its live
    /// snapshot (re-reading every login here would run `security` per profile on each load).
    fn overview(&self) -> Value {
        let off = crate::model::kill_switch::off_record(&self.home);
        let now = crate::model::time::now_js();
        let locked = |p: &Profile| {
            crate::router::locks::view(
                crate::router::locks::Hold::of(p, now).as_ref(),
                crate::router::locks::Facts::default(),
                None,
                now,
            )
        };
        let others: Vec<Value> = self
            .registry()
            .profiles
            .iter()
            .filter_map(|p| match &p.server {
                Some(server) => Some(serde_json::json!({
                    "name": p.name, "label": crate::providers::driver(p.provider).label(), "url": server.url, "locked": locked(p) })),
                // The alternates: everything but the Anthropic accounts ranked above.
                None if p.provider == ProviderId::Anthropic => None,
                None => Some(serde_json::json!({
                    "name": p.name, "label": crate::providers::driver(p.provider).label(), "locked": locked(p) })),
            })
            .collect();
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "permissionMode": crate::model::settings::permission_mode(&self.home),
            "permissionModes": crate::model::settings::PERMISSION_MODES,
            "off": off.is_some(),
            "offSince": off.map(|o| o.at),
            "profiles": others,
        })
    }
}

/// An Anthropic account's billing, from what its login declares of its plan.
fn billing_of(tier: Option<&str>, subscription: Option<&str>) -> Billing {
    let declared = serde_json::json!({ "rateLimitTier": tier, "subscriptionType": subscription });
    driver(ProviderId::Anthropic).billing(&declared)
}

/// Whether an Anthropic account is billing extra usage and the owner has not allowed that: it
/// counts as full (`AccountState::overage`).
#[must_use]
pub fn overage_of(entry: Option<&Value>, settings: &crate::model::roles::Settings) -> bool {
    !settings.overage_ok && entry.and_then(|e| e.get("overage")) == Some(&Value::Bool(true))
}

/// An account's usage windows from its usage.json entry: fiveHour, weekly, then the scoped ones.
fn windows_of(entry: Option<&Value>) -> Vec<Window> {
    entry
        .and_then(Value::as_object)
        .map(providers::poll::windows_of)
        .unwrap_or_default()
}

/// A window as the pages show it.
fn window_view(window: &Window) -> Value {
    serde_json::json!({
        "name": window.name,
        "pct": window.pct,
        "critical": window.critical,
        "resetsAtMs": window.resets_at_ms,
        "status": window.status.map(WindowStatus::as_str),
        "binds": window.binds.iter().map(|t| t.as_str()).collect::<Vec<_>>(),
    })
}

/// Every eligible account's deadline per tier, as the snapshot reports them.
fn deadlines_of(
    states: &[AccountState],
    demand: crate::router::rank::Demand,
    now: f64,
) -> HashMap<Tier, HashMap<String, u64>> {
    Tier::ALL
        .into_iter()
        .map(|tier| {
            let of_tier = states
                .iter()
                .filter_map(|a| {
                    crate::router::rank::deadline(a, tier, demand, now)
                        .map(|at| (a.name.clone(), crate::model::time::whole_ms(at)))
                })
                .collect();
            (tier, of_tier)
        })
        .collect()
}

/// The ranking as the CLI and the pages show it: per tier, the accounts best first with
/// the moment their perishable room must start being spent; every account's windows.
fn standing(
    home: &Home,
    registry: &Registry,
    states: &[AccountState],
    ranked: &HashMap<Tier, Vec<String>>,
    deadlines: &HashMap<Tier, HashMap<String, u64>>,
    now: f64,
) -> Value {
    let by_name: HashMap<&str, &AccountState> =
        states.iter().map(|a| (a.name.as_str(), a)).collect();
    let order: serde_json::Map<String, Value> = Tier::ALL
        .into_iter()
        .map(|tier| {
            let rows: Vec<Value> = ranked
                .get(&tier)
                .into_iter()
                .flatten()
                .filter_map(|name| by_name.get(name.as_str()))
                .map(|a| {
                    serde_json::json!({
                        "name": a.name,
                        "provider": a.provider.as_str(),
                        "deadline": deadlines.get(&tier).and_then(|d| d.get(&a.name)),
                    })
                })
                .collect();
            (tier.as_str().to_owned(), Value::Array(rows))
        })
        .collect();
    let accounts: Vec<Value> = states
        .iter()
        .map(|a| {
            serde_json::json!({
                "name": a.name,
                "provider": a.provider.as_str(),
                "plan": driver(a.provider).plan(&a.billing),
                "signedOut": a.signed_out,
                "refreshExpired": a.refresh_expired,
                "quarantined": a.quarantined,
                "drifted": a.drifted,
                "overage": a.overage,
                "locked": crate::router::locks::view(a.locked.as_ref(), a.facts_on(home), None, now),
                "signIn": a.facts_on(home).sign_in(a.own.as_deref()),
                "weight": a.weight(),
                "sessions": a.sessions,
                "runs": registry.get(&a.name).map(crate::accounts::api_harness::runs),
                "windows": a.windows.iter().map(window_view).collect::<Vec<_>>(),
                "windowsPerWeek": a.windows_per_week,
            })
        })
        .collect();
    serde_json::json!({ "tiers": order, "accounts": accounts })
}

/// The account a config directory's `.claude.json` says it is signed in to.
fn signed_in_as(dir: &str) -> Option<(String, String)> {
    let text = std::fs::read_to_string(Path::new(dir).join(".claude.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let account = value.get("oauthAccount")?;
    Some((
        account.get("accountUuid")?.as_str()?.to_owned(),
        account.get("organizationUuid")?.as_str()?.to_owned(),
    ))
}

/// Node's `resolveModel` for Z.ai: latest, latest:fast (newest fast, else newest), an exact id, else newest.
#[must_use]
pub fn resolve_zai(models: &[ModelEntry], selector: &str) -> Option<String> {
    let newest = models.first().map(|m| m.id.clone());
    match selector {
        "" | "latest" => newest,
        "latest:fast" => models
            .iter()
            .find(|m| providers::catalog::is_fast(m))
            .map(|m| m.id.clone())
            .or(newest),
        exact => models
            .iter()
            .find(|m| m.id == exact)
            .map(|m| m.id.clone())
            .or(newest),
    }
}

/// What a call of one of the account's models costs in US dollars, by its provider's prices.
fn priced(home: &Home, provider: ProviderId, model: &str, tokens: (u64, u64, u64)) -> f64 {
    match keyed::row(provider.as_str()) {
        Some(row) => keyed::models::cost_usd(home, row.catalogue_id(), model, tokens),
        None => providers::google::prices::cost_usd(model, tokens.0, tokens.1, tokens.2),
    }
}

/// What a profile's owner declared of how it is paid and what it may take. A sign-in to a
/// subscription is one, whatever was declared.
fn declared(profile: &Profile) -> Declared {
    let limits = profile.limits.clone().map_or(Value::Null, Value::Object);
    let unstated = if profile.auth == Some(providers::Way::Subscription) {
        Plan::Subscription
    } else if profile.provider == ProviderId::Google {
        Plan::Free
    } else {
        keyed::UNSTATED
    };
    Declared::from_declared(&limits, unstated)
}

/// The machine's logins and Z.ai catalogue, read only.
pub struct Machine {
    pub home: Home,
    pub env: Env,
    pub cwd: PathBuf,
    /// The tier table (built in, with `~/.cdeck/tiers.json` over it), read once.
    pub tiers: Tiers,
    zai_models: Mutex<Vec<ModelEntry>>,
    /// The registry's file as the last snapshot found it, and whose account each profile is.
    registry_seen: Mutex<(Option<std::time::SystemTime>, HashMap<String, ProviderId>)>,
    /// Each model account's models, the one to take first in front (`refresh_account_models`).
    account_models: Mutex<HashMap<String, Vec<ModelEntry>>>,
    /// Whether each harness login has room in its usage windows (`refresh_harness_usage`); a
    /// login nothing is known of has room.
    harness_room: Mutex<HashMap<String, bool>>,
    /// The last reading written per account key: (when, five-hour %, weekly %).
    observed: Mutex<HashMap<String, (u64, f64, f64)>>,
    /// Each Anthropic profile's access token and its expiry, refilled whole by
    /// every `accounts()` pass (the 30 s snapshot), so a routed turn reads
    /// memory instead of the registry file and a `security` subprocess.
    tokens: Mutex<HashMap<String, (String, Option<f64>)>>,
    /// Tokens Anthropic refused: whatever a pass put in `tokens`, these are read afresh.
    refused: Mutex<HashSet<String>>,
    /// Each account's learned five-hour windows per week (`router/pace.json`).
    pace: Mutex<crate::router::pace::Pace>,
    /// What the accounts that are counted here have used.
    counter: Mutex<Counter>,
}

/// A token this close to its expiry is read afresh (the renewal may have replaced it).
const TOKEN_MARGIN_MS: f64 = 60_000.0;

/// Run blocking work (a file, a subprocess) from async code without stalling a
/// runtime worker: `block_in_place` on the daemon's multi-thread runtime.
fn blocking<T>(work: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(work)
        }
        _ => work(),
    }
}

/// A reading is written when a window moved by this many points (Node's `OBSERVE_STEP`)...
const OBSERVE_STEP: f64 = 1.0;
/// ...or this long after the last write (Node's `OBSERVE_MS`).
const OBSERVE_MS: u64 = 30_000;

impl Machine {
    #[must_use]
    pub fn new(home: Home, env: Env, cwd: PathBuf) -> Self {
        Self {
            env,
            cwd,
            tiers: Tiers::load(&home),
            zai_models: Mutex::new(Vec::new()),
            registry_seen: Mutex::default(),
            account_models: Mutex::new(HashMap::new()),
            harness_room: Mutex::new(HashMap::new()),
            observed: Mutex::new(HashMap::new()),
            tokens: Mutex::new(HashMap::new()),
            refused: Mutex::new(HashSet::new()),
            counter: Mutex::default(),
            pace: Mutex::new(crate::router::pace::Pace::load(&crate::router::pace::file(
                &home,
            ))),
            home,
        }
    }

    /// A profile's access token and expiry, read from its login now (registry, then Keychain or file).
    fn read_token(&self, profile: &str) -> Result<(String, Option<f64>), String> {
        let record = self
            .registry()
            .profiles
            .into_iter()
            .find(|p| p.name == profile)
            .ok_or_else(|| format!("{profile} is not registered"))?;
        if record.provider != ProviderId::Anthropic {
            return Err(format!("{profile} is not an Anthropic account"));
        }
        let dir = record
            .dir()
            .ok_or_else(|| format!("{profile} has no config directory"))?
            .to_owned();
        let text = credentials::read_login(
            &SystemSecurity,
            &Login::Profile { canonical_dir: dir },
            &self.env,
        )
        .map_err(|e| format!("{profile}: {e}"))?
        .ok_or_else(|| format!("{profile} is signed out"))?;
        let login = credentials::parse_login(&text)
            .ok_or_else(|| format!("{profile} has no usable login"))?;
        Ok((login.access_token, login.expires_at_ms))
    }

    /// Where a profile's readings are filed ([`crate::accounts::identity::filed_under`]), or,
    /// with `None` or `claude`, the account the default login is signed in to now.
    fn live_key(&self, owner: Option<&str>) -> Option<String> {
        match owner.filter(|o| *o != "claude") {
            None => crate::accounts::identity::account_key_in(
                &PathBuf::from(self.env.pick("HOME")?).join(".claude.json"),
            ),
            Some(name) => {
                let profile = self
                    .registry()
                    .profiles
                    .into_iter()
                    .find(|p| p.name == name)?;
                profile.server.is_none().then(|| usage_key_of(&profile))
            }
        }
    }

    fn registry(&self) -> Registry {
        Registry::read(&self.home.registry(), &self.cwd).0
    }

    /// What this machine's accounts are let in with, other than Anthropic's logins.
    const fn keeper(&self) -> Keeper<'_> {
        Keeper {
            home: &self.home,
            env: &self.env,
        }
    }

    /// The profile a target names; a Z.ai target may name none.
    fn profile_of(
        registry: &Registry,
        provider: ProviderId,
        name: Option<&str>,
    ) -> Result<Profile, String> {
        if provider == ProviderId::Zai {
            return Self::zai_profile(registry, name)
                .ok_or_else(|| "no Z.ai profile is registered".to_owned());
        }
        let name = name.ok_or_else(|| format!("a {provider} target names its profile"))?;
        registry
            .get(name)
            .filter(|profile| profile.provider == provider)
            .cloned()
            .ok_or_else(|| format!("{name} is not a {provider} account here"))
    }

    /// The Z.ai key of a profile, or of the first that is not locked.
    pub fn zai_key(&self, profile: Option<&str>) -> Result<String, String> {
        let access = Logins::access(self, ProviderId::Zai, profile)?;
        access
            .credential
            .token()
            .map(str::to_owned)
            .ok_or_else(|| "no Z.ai key".to_owned())
    }

    /// An account's models with the tier the table gives each, the one to take first in front.
    fn models_of(&self, name: &str) -> Vec<(String, Option<Tier>)> {
        self.account_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .into_iter()
            .flatten()
            .map(|m| (m.id.clone(), m.tier))
            .collect()
    }

    /// The Z.ai profile a target names, or the first one that is not locked.
    fn zai_profile(registry: &Registry, name: Option<&str>) -> Option<Profile> {
        let now = crate::model::time::now_js();
        let found = registry.profiles.iter().find(|p| {
            p.provider == ProviderId::Zai
                && match name {
                    Some(n) => p.name == n,
                    None => Hold::of(p, now).is_none(),
                }
        });
        found.cloned()
    }

    /// A Z.ai, local or model account: its billing from its driver or its declaration, its windows
    /// from what usage.json holds for it and what the ledger counts against its declared limits, a
    /// model server held to the tier it stands in for.
    fn other_account(
        &self,
        registry: &Registry,
        profile: &Profile,
        state: Option<&str>,
        entry: Option<&Value>,
        sessions: u64,
        now: f64,
    ) -> AccountState {
        let mut windows = windows_of(entry);
        let (billing, serves) = if profile.is_model_account() {
            let limits = declared(profile);
            let account = usage_key_of(profile);
            let of = Counted {
                provider: profile.provider,
                account: &account,
            };
            let price = |model: &str, input, cached, output| {
                priced(&self.home, profile.provider, model, (input, cached, output))
            };
            let mut counter = self
                .counter
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            windows.extend(counter.windows(self.home.root(), of, limits, &price, now));
            // Its strongest model's tier: the account takes that tier and weaker. No model known
            // yet: it takes nothing until the catalogue is read.
            let models = self.models_of(&profile.name);
            let best = models.into_iter().filter_map(|(_, tier)| tier).min();
            (limits.billing(), best.unwrap_or(Tier::T5))
        } else {
            let serves = match &profile.server {
                Some(server) => self.tiers.serving(&server.model.id, server.stand_in),
                // Z.ai serves its strongest model's tier and weaker, never every tier: `None`
                // would read as "serves all", which put GLM-5.4 (T3) on mini's T2 ranking (21
                // Dec 23:05). No model known yet: it takes nothing above T5.
                None => self.zai_tier(),
            };
            (driver(profile.provider).billing(&Value::Null), serves)
        };
        let signed_out = state.is_some_and(|s| SIGNED_OUT.contains(&s))
            || blocking(|| self.keeper().signed_out(registry, profile));
        AccountState {
            name: profile.name.clone(),
            provider: profile.provider,
            billing,
            serves: Some(serves),
            signed_out,
            locked: Hold::of(profile, now),
            windows,
            sessions,
            ..AccountState::default()
        }
    }

    /// The login kept for a config directory.
    fn login_in(&self, dir: &str) -> Option<credentials::OAuth> {
        let login = Login::Profile {
            canonical_dir: dir.to_owned(),
        };
        let text = credentials::read_login(&SystemSecurity, &login, &self.env);
        credentials::parse_login(&text.ok().flatten()?)
    }

    /// The machine's accounts, whatever their provider, for ranking: an Anthropic login read
    /// from its store, any other account from the readings usage.json holds for it.
    #[must_use]
    pub fn accounts(&self) -> Vec<AccountState> {
        let usage = UsageCache::read(&self.home.usage());
        let renew = crate::model::renew_state::RenewState::read(&self.home);
        let now = crate::model::time::now_js();
        let sessions = crate::model::sessions::read_sessions(&self.home);
        let settings = crate::model::roles::Settings::read(&crate::model::roles::file(&self.home));
        let mut out = Vec::new();
        let mut tokens = HashMap::new();
        let registry = self.registry();
        for profile in registry.profiles.clone() {
            let key = usage_key_of(&profile);
            let entry = usage.accounts.get(&key);
            let state = usage.state(&key);
            let live_sessions = sessions
                .iter()
                .filter(|s| s.account_key.as_deref() == Some(key.as_str()))
                .count() as u64;
            if profile.provider != ProviderId::Anthropic {
                out.push(self.other_account(&registry, &profile, state, entry, live_sessions, now));
                continue;
            }
            let Some(dir) = profile.dir().map(str::to_owned) else {
                continue;
            };
            let account = profile.account().cloned();
            let login = self.login_in(&dir);
            if let Some(login) = &login {
                tokens.insert(
                    profile.name.clone(),
                    (login.access_token.clone(), login.expires_at_ms),
                );
            }
            let learned = {
                let pace = self
                    .pace
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (pace.windows_per_week(&key), pace.burn(&key))
            };
            let drifted = match (account.as_ref(), signed_in_as(&dir)) {
                (Some(bound), Some((uuid, org))) => {
                    bound.account_uuid != uuid || bound.organization_uuid != org
                }
                _ => false,
            };
            out.push(AccountState {
                name: profile.name.clone(),
                provider: ProviderId::Anthropic,
                account_uuid: account.as_ref().map(|a| a.account_uuid.clone()),
                billing: billing_of(
                    login.as_ref().and_then(|l| l.rate_limit_tier.as_deref()),
                    login.as_ref().and_then(|l| l.subscription_type.as_deref()),
                ),
                overage: overage_of(entry, &settings),
                serves: None,
                // A login that is there and unexpired is not signed out because the usage endpoint
                // refused it: that endpoint limits a user's calls (one user in two
                // organizations, 21 Dec: 429s and 401s by turns while the login served requests). Only
                // a missing login, or one refused on the request path, is signed out.
                signed_out: login.is_none()
                    || (state.is_some_and(|s| SIGNED_OUT.contains(&s))
                        && !usage_endpoint_refusal(entry)),
                refresh_expired: login
                    .as_ref()
                    .and_then(|l| l.refresh_expires_at_ms)
                    .is_some_and(|at| at <= now),
                refresh_expires_at_ms: login.as_ref().and_then(|l| l.refresh_expires_at_ms),
                access_expired: login
                    .as_ref()
                    .and_then(|l| l.expires_at_ms)
                    .is_some_and(|at| at <= now),
                locked: Hold::of(&profile, now),
                quarantined: renew.is_quarantined(
                    &profile.name,
                    login
                        .as_ref()
                        .and_then(credentials::OAuth::lineage)
                        .as_deref(),
                ),
                drifted,
                own: account
                    .as_ref()
                    .map(|bound| crate::accounts::binding::describe_binding(Some(bound))),
                windows_per_week: learned.0,
                burn: learned.1,
                windows: windows_of(entry),
                sessions: live_sessions,
            });
        }
        // Whole, so a removed or signed-out profile leaves the cache too.
        *self
            .tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = tokens;
        out
    }

    /// The selector's snapshot: every account (with the tiers each can take now), ranked per
    /// tier, Z.ai profiles, local servers.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        // Before the read: a change during it is looked at again.
        let seen = self.registry_changed();
        let registry = self.registry();
        let providers = registry.profiles.iter();
        let providers = providers.map(|p| (p.name.clone(), p.provider)).collect();
        *self
            .registry_seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = (seen, providers);
        let states = self.accounts();
        let now = crate::model::time::now_js();
        let demand = self.demand();
        let accounts = states
            .iter()
            .map(|a| Account {
                name: a.name.clone(),
                provider: a.provider,
                eligible: Tier::ALL
                    .into_iter()
                    .filter(|t| crate::router::rank::eligible(a, *t, now))
                    .collect(),
            })
            .collect();
        let ranked: HashMap<Tier, Vec<String>> = Tier::ALL
            .into_iter()
            .map(|t| (t, crate::router::rank::rank(&states, t, demand, now)))
            .collect();
        // A hand lock takes any profile out of every target, pinned or ranked.
        let held: Vec<(&Profile, Hold)> = registry
            .profiles
            .iter()
            .filter_map(|p| Hold::of(p, now).map(|hold| (p, hold)))
            .collect();
        let is_held = |p: &Profile| held.iter().any(|(held, _)| held.name == p.name);
        let zai = registry
            .profiles
            .iter()
            .filter(|p| p.provider == ProviderId::Zai && !is_held(p))
            .map(|p| p.name.clone())
            .collect();
        let models = registry
            .profiles
            .iter()
            .filter(|p| p.is_model_account() && !is_held(p))
            .map(|p| ModelAccount {
                name: p.name.clone(),
                provider: p.provider,
                identity: usage_key_of(p),
                billing: declared(p).billing(),
                models: self.models_of(&p.name),
            })
            .collect();
        let harness = self.harness_with_room();
        let local = registry
            .profiles
            .iter()
            .filter(|p| !is_held(p))
            .filter_map(|p| {
                let server = p.server.as_ref()?;
                Some(LocalServer {
                    name: p.name.clone(),
                    url: server.url.clone(),
                    model: server.model.id.clone(),
                    context_window: server.model.context_window,
                    tools: server.model.tools,
                    serves: self.tiers.serving(&server.model.id, server.stand_in),
                })
            })
            .collect();
        let deadlines = deadlines_of(&states, demand, now);
        let standing = standing(&self.home, &registry, &states, &ranked, &deadlines, now);
        let roles = self.role_view(&registry);
        // A lock on a Z.ai or local profile ends at a moment the alternates change at too.
        let lock_ends = held
            .iter()
            .filter(|(p, _)| p.provider != ProviderId::Anthropic)
            .filter_map(|(_, hold)| hold.until_ms);
        let next_event = crate::router::rank::next_event_ms(&states, demand, now)
            .into_iter()
            .chain(lock_ends)
            .min_by(f64::total_cmp);
        let locked = held.iter().map(|(p, _)| p.name.clone()).collect();
        Snapshot {
            roles,
            accounts,
            ranked,
            zai,
            models,
            harness,
            local,
            next_event_ms: next_event.map(|at| crate::model::time::whole_ms(at.max(0.0))),
            locked,
            standing,
            deadlines,
        }
    }

    /// The person's pace of work as the ranking reads it.
    fn demand(&self) -> crate::router::rank::Demand {
        crate::router::rank::Demand {
            duty: self
                .pace
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .duty(crate::model::time::now_ms().unsigned_abs()),
        }
    }

    /// Who holds which role, and the roles settings, as placement reads them.
    fn role_view(
        &self,
        registry: &crate::model::registry::Registry,
    ) -> crate::router::select::RoleView {
        crate::router::select::RoleView {
            of: registry
                .profiles
                .iter()
                .filter(|p| !p.roles.is_empty())
                .map(|p| (p.name.clone(), p.roles.clone()))
                .collect(),
            settings: crate::model::roles::Settings::read(&crate::model::roles::file(&self.home)),
            tiers: crate::model::roles::Role::ALL
                .into_iter()
                .filter_map(|r| self.tiers.of_role(r.as_str()).map(|t| (r, t)))
                .collect(),
        }
    }

    /// Save the learned pace when it changed (the keeper calls it every 30 s).
    pub fn save_pace(&self) {
        self.pace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .save(&crate::router::pace::file(&self.home));
    }

    /// The strongest tier Z.ai serves now: its `latest` model by the tier table, T5 while its
    /// catalogue is unread or the model is not in the table.
    fn zai_tier(&self) -> Tier {
        let models = self
            .zai_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        resolve_zai(&models, "latest")
            .and_then(|m| self.tiers.of(&m))
            .unwrap_or(Tier::T5)
    }

    /// When the registry's file last changed.
    fn registry_changed(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(self.home.registry())
            .and_then(|m| m.modified())
            .ok()
    }

    /// Read the catalogues again that are kept for the whole machine, Z.ai's models and every
    /// window among them (blocking; the router calls it as it does `refresh_account_models`).
    /// Whether there are Z.ai models that were not known before.
    pub fn refresh_catalogues(&self, unread: bool) -> bool {
        let key = self.zai_key(None).ok();
        let had_none = self
            .zai_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        if unread && (key.is_none() || !had_none) {
            return false;
        }
        let read = blocking(|| crate::service::models::read(&self.home, &self.env, key, false));
        let Some(zai) = read.into_iter().find(|c| c.provider == "zai") else {
            return false;
        };
        if zai.models.is_empty() {
            return false;
        }
        *self
            .zai_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            zai.models.into_iter().map(ModelEntry::from).collect();
        had_none
    }
}

impl Machine {
    /// The model accounts, `unread` only those whose models are not known yet.
    fn model_accounts(&self, unread: bool) -> Vec<Profile> {
        let known = self
            .account_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let profiles = self.registry().profiles.into_iter();
        profiles
            .filter(|p| p.is_model_account() && !(unread && known.contains_key(&p.name)))
            .collect()
    }

    /// Read the prices and limits of models.dev again when an account of the provider table is
    /// here and the kept file is a day old (blocking).
    pub fn refresh_model_facts(&self) {
        let now = crate::model::time::now_js();
        let wanted = self
            .registry()
            .profiles
            .iter()
            .any(|p| keyed::row(p.provider.as_str()).is_some());
        if !wanted || !keyed::models::due(&self.home, now) {
            return;
        }
        let url = self.env.pick("CDECK_MODELS_URL");
        let url = url.unwrap_or(keyed::models::SOURCE);
        if let Err(why) = blocking(|| keyed::models::refresh(&self.home, url, now)) {
            tracing::warn!(%why, "the models' prices and limits were not read");
        }
    }

    /// Each model account's models, from its provider or, where that lists none, from the kept
    /// models.dev file (blocking; the router calls it at start, every 6 h, and every few minutes for
    /// accounts whose models are not known yet: `unread`). An account that does not answer keeps
    /// the list it had. Whether a list came in.
    pub fn refresh_account_models(&self, unread: bool) -> bool {
        let mut came = false;
        for profile in self.model_accounts(unread) {
            let row = keyed::row(profile.provider.as_str());
            let listed = if row.is_some_and(|row| !row.lists_models()) {
                Ok(Vec::new())
            } else {
                Logins::access(self, profile.provider, Some(&profile.name))
                    .and_then(|at| blocking(|| driver(profile.provider).catalog(&at)))
            };
            let mut models = match listed {
                Ok(models) => models,
                Err(error) => {
                    tracing::warn!(profile = %profile.name, %error, "the account's model list was not read");
                    continue;
                }
            };
            if let Some(row) = row {
                if models.is_empty() {
                    models = keyed::models::listing(&self.home, row.catalogue_id());
                }
                keyed::models::fill_in(&self.home, row.catalogue_id(), &mut models);
            }
            if models.is_empty() {
                continue;
            }
            for model in &mut models {
                model.tier = model.tier.or_else(|| self.tiers.of(&model.id));
            }
            self.keep_models(&profile, models);
            came = true;
        }
        came
    }

    /// Keep an account's models, the one to take first in front: the cheapest, then the weakest,
    /// then the newest.
    fn keep_models(&self, profile: &Profile, mut models: Vec<ModelEntry>) {
        const MILLION: u64 = 1_000_000;
        let cost =
            |m: &ModelEntry| priced(&self.home, profile.provider, &m.id, (MILLION, 0, MILLION));
        models.sort_by(|a, b| {
            cost(a)
                .total_cmp(&cost(b))
                .then_with(|| b.tier.cmp(&a.tier))
                .then_with(|| b.released_at.cmp(&a.released_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        self.account_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(profile.name.clone(), models);
    }

    /// The harness logins on this machine, and whether each has room (blocking: a usage command per
    /// login; the router calls it every few minutes). A reading that fails leaves room.
    pub fn refresh_harness_usage(&self) {
        let machine = crate::model::router_state::hostname();
        let room: HashMap<String, bool> = crate::harness::agent::logins::read(&self.home, &machine)
            .into_iter()
            .map(|login| {
                let has = blocking(|| login.has_room());
                (login.profile, has)
            })
            .collect();
        *self
            .harness_room
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = room;
    }

    /// An account's models, as a test sets them in place of a catalogue read.
    #[cfg(test)]
    pub(crate) fn set_account_models(&self, name: &str, models: Vec<ModelEntry>) {
        if let Some(profile) = self.registry().get(name) {
            self.keep_models(profile, models);
        }
    }

    /// Whether a harness login has room, as a test sets it in place of a usage read.
    #[cfg(test)]
    pub(crate) fn set_harness_room(&self, login: &str, room: bool) {
        self.harness_room
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(login.to_owned(), room);
    }

    /// This machine's harness logins that have room, in file order.
    fn harness_with_room(&self) -> Vec<String> {
        let machine = crate::model::router_state::hostname();
        let room = self
            .harness_room
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::harness::agent::logins::read(&self.home, &machine)
            .into_iter()
            .map(|login| login.profile)
            .filter(|name| room.get(name).copied().unwrap_or(true))
            .collect()
    }
}

impl Logins for Machine {
    /// A profile's access token: from the cache the snapshot fills, else read
    /// now (off the runtime's workers). An expired one is refused (the renewal
    /// job keeps them fresh).
    fn look_again(&self) -> Option<Snapshot> {
        let seen = self
            .registry_seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
        let mut is_new = seen != self.registry_changed();
        is_new |= self.refresh_catalogues(true);
        is_new |= self.refresh_account_models(true);
        is_new.then(|| self.snapshot())
    }

    fn provider_of(&self, profile: &str) -> Option<ProviderId> {
        let seen = {
            let (at, providers) = &*self
                .registry_seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            providers
                .get(profile)
                .copied()
                .filter(|_| *at == self.registry_changed())
        };
        seen.or_else(|| blocking(|| self.registry().get(profile).map(|p| p.provider)))
    }

    fn token(&self, profile: &str) -> Result<String, String> {
        let now = crate::model::time::now_js();
        let cached = self
            .tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(profile)
            .filter(|(_, expires)| expires.is_none_or(|at| at - TOKEN_MARGIN_MS > now))
            .map(|(token, _)| token.clone())
            .filter(|token| {
                !self
                    .refused
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains(token)
            });
        if let Some(token) = cached {
            return Ok(token);
        }
        let (token, expires) = blocking(|| self.read_token(profile))?;
        if expires.is_some_and(|at| at <= now) {
            return Err(format!(
                "{profile}'s token has expired; its renewal will refresh it"
            ));
        }
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(profile.to_owned(), (token.clone(), expires));
        Ok(token)
    }

    /// By the token the last snapshot read: a profile it has none for, or a token newer than it,
    /// is not vouched for, which costs one reading and never files one under the wrong account.
    /// The default login has no entry there and is taken at its word.
    fn holds(&self, profile: &str, headers: &http::HeaderMap) -> bool {
        if profile == "claude" {
            return true;
        }
        let sent = headers
            .get(http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "));
        self.tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(profile)
            .is_some_and(|(token, _)| Some(token.as_str()) == sent)
    }

    fn refuse(&self, token: &str) {
        self.refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(token.to_owned());
    }

    fn renewing(&self) -> bool {
        lock::held(&self.home.credentials_lock(), lock::Policy::CREDENTIALS)
    }

    /// An Anthropic profile's token is Claude Code's own login; what every other account is let
    /// in with is the keeper's.
    fn access(&self, provider: ProviderId, profile: Option<&str>) -> Result<Access, String> {
        match provider {
            ProviderId::Anthropic => self.token(profile.unwrap_or_default()).map(Access::secret),
            ProviderId::Local => Ok(Access::new(None, Credential::None)),
            _ => {
                let registry = self.registry();
                let profile = Self::profile_of(&registry, provider, profile)?;
                blocking(|| self.keeper().access(&registry, &profile))
            }
        }
    }

    fn again(&self, provider: ProviderId, profile: Option<&str>, refused: &str) -> bool {
        let registry = self.registry();
        Self::profile_of(&registry, provider, profile)
            .is_ok_and(|profile| blocking(|| self.keeper().again(&registry, &profile, refused)))
    }

    /// Z.ai's selectors (`latest`, `latest:fast`) resolve through its catalogue.
    fn model(&self, provider: ProviderId, selector: &str) -> Result<String, String> {
        if provider != ProviderId::Zai {
            return Ok(selector.to_owned());
        }
        resolve_zai(
            &self
                .zai_models
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            selector,
        )
        .ok_or_else(|| format!("no Z.ai model answers {selector} now"))
    }

    fn limits(&self, provider: ProviderId, name: &str, model: &str) -> Limits {
        let of = |entry: &ModelEntry| Limits {
            window: entry.context_window,
            output: entry.max_output,
        };
        match provider {
            ProviderId::Local => {
                let registry = self.registry();
                let server = registry
                    .profiles
                    .iter()
                    .find(|p| p.name == name)
                    .and_then(|p| p.server.as_ref());
                Limits {
                    window: server.and_then(|s| s.model.context_window),
                    output: None,
                }
            }
            ProviderId::Google | ProviderId::Keyed(_) => self
                .account_models
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(name)
                .and_then(|models| models.iter().find(|m| m.id == model).map(of))
                .unwrap_or_default(),
            _ => crate::service::models::limits(&self.home, model),
        }
    }

    /// Node's throttled `observeUsage`: filed under the account the slot is
    /// signed in to now (its `.claude.json`), written off the request path.
    fn observe(&self, owner: Option<&str>, provider: ProviderId, headers: &http::HeaderMap) {
        let clock = crate::model::time::now_ms();
        let now = clock.unsigned_abs();
        let windows = driver(provider).observe(headers, crate::model::time::js(clock));
        let Some(reading) = observed_of(&windows, crate::model::time::js(clock)) else {
            return;
        };
        let Some(key) = self.live_key(owner) else {
            return;
        };
        self.pace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .learn_worked(&key, now, &reading);
        let five = reading.five_hour.as_ref().map_or(0.0, |w| w.pct);
        let weekly = reading.weekly.as_ref().map_or(0.0, |w| w.pct);
        {
            let mut seen = self
                .observed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((at, f, w)) = seen.get(&key)
                && (five - f).abs() < OBSERVE_STEP
                && (weekly - w).abs() < OBSERVE_STEP
                && now.saturating_sub(*at) < OBSERVE_MS
            {
                return;
            }
            seen.insert(key.clone(), (now, five, weekly));
        }
        let home = self.home.clone();
        std::thread::spawn(move || {
            let _ = crate::model::usage::observe(&home, &key, &reading);
        });
    }
}

/// The five-hour and weekly windows a reply reported (with their status words), and whether it
/// was billed as overage, as the usage cache folds them in; `None` when it reported no window.
fn observed_of(windows: &[Window], fetched_at_ms: f64) -> Option<Observed> {
    let of = |name: &str| {
        windows
            .iter()
            .find(|w| w.name == name)
            .map(|w| ObservedWindow {
                pct: w.pct,
                resets_at_ms: w.resets_at_ms,
                status: w.status,
            })
    };
    let (five_hour, weekly) = (of("fiveHour"), of("weekly"));
    (five_hour.is_some() || weekly.is_some()).then_some(Observed {
        five_hour,
        weekly,
        overage: windows.iter().any(|w| w.name == "overage"),
        fetched_at_ms,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn files_quota_readings_under_the_live_account_and_throttles_them() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let config = dir.path().join("profiles/work/home");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(
            config.join(".claude.json"),
            r#"{"oauthAccount":{"accountUuid":"a-1","organizationUuid":"o-1"}}"#,
        )
        .unwrap();
        let registry = format!(
            r#"{{"version":1,"profiles":{{"work":{{"provider":"anthropic","dir":"{}"}}}}}}"#,
            config.display().to_string().replace('\\', "/")
        );
        std::fs::write(home.registry(), registry).unwrap();
        let machine = Machine::new(home.clone(), Env::default(), PathBuf::from("/"));
        let headers = |pct: &str| {
            let mut out = http::HeaderMap::new();
            out.insert(crate::providers::anthropic::FIVE_HOUR, pct.parse().unwrap());
            out
        };
        let pct = || {
            std::thread::sleep(Duration::from_millis(300));
            UsageCache::read(&home.usage())
                .window("a-1/o-1", "fiveHour")
                .map(|w| w.pct)
        };
        machine.observe(Some("work"), ProviderId::Anthropic, &headers("0.40"));
        assert_eq!(
            pct(),
            Some(40.0),
            "filed under the account its .claude.json names"
        );
        machine.observe(Some("work"), ProviderId::Anthropic, &headers("0.405"));
        assert_eq!(
            pct(),
            Some(40.0),
            "half a point and seconds later: not written"
        );
        machine.observe(Some("work"), ProviderId::Anthropic, &headers("0.42"));
        assert_eq!(pct(), Some(42.0), "a point or more: written");
    }

    /// A login that is there is not signed out because the usage endpoint refused it (it limits
    /// a user's calls: max, 21 Dec); a login missing from the store is.
    #[test]
    fn a_usage_endpoint_refusal_never_signs_out_a_login_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let config = dir.path().join("profiles/max/home");
        std::fs::create_dir_all(&config).unwrap();
        let login =
            serde_json::json!({ "claudeAiOauth": { "accessToken": "a", "refreshToken": "r" } });
        std::fs::write(config.join(".credentials.json"), login.to_string()).unwrap();
        std::fs::write(
            config.join(".claude.json"),
            r#"{"oauthAccount":{"accountUuid":"u-1","organizationUuid":"o-1"}}"#,
        )
        .unwrap();
        let registry = serde_json::json!({ "version": 1, "profiles": {
            "max": { "provider": "anthropic", "dir": config.to_str() } } });
        std::fs::write(home.registry(), registry.to_string()).unwrap();
        // Filed under the key the machine itself files this profile under.
        let key = {
            let (registry, _) = Registry::read(&home.registry(), Path::new("/"));
            crate::accounts::list::usage_key_of(registry.get("max").unwrap())
        };
        let filed = |detail: &str| {
            let mut accounts = serde_json::Map::new();
            accounts.insert(
                key.clone(),
                serde_json::json!({ "state": "unauthorized", "fetchedAt": 0, "detail": detail }),
            );
            let usage = serde_json::json!({
                "version": crate::model::usage::CACHE_VERSION,
                "accounts": accounts,
            });
            std::fs::write(home.usage(), usage.to_string()).unwrap();
        };
        let env = Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]);
        let machine = Machine::new(home.clone(), env, PathBuf::from("/"));
        let signed_out = || {
            machine
                .accounts()
                .iter()
                .find(|a| a.name == "max")
                .unwrap()
                .signed_out
        };
        filed("usage endpoint HTTP 401 authentication_error: refused");
        assert!(
            !signed_out(),
            "the login is there: usage is unknown, not signed out"
        );
        filed("no login in the store");
        assert!(
            signed_out(),
            "a refusal that is not the usage endpoint's still counts"
        );
        std::fs::remove_file(config.join(".credentials.json")).unwrap();
        filed("usage endpoint HTTP 401 authentication_error: refused");
        assert!(
            signed_out(),
            "no login at all is signed out whatever the endpoint said"
        );
    }

    /// A session's name is only what it was started with: it is believed when it sends that
    /// profile's token (mini, 22 Dec: a session on the default login said gramini).
    #[test]
    fn a_session_is_believed_only_when_it_sends_its_profiles_token() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let config = dir.path().join("profiles/work/home");
        std::fs::create_dir_all(&config).unwrap();
        let login =
            serde_json::json!({ "claudeAiOauth": { "accessToken": "own", "refreshToken": "r" } });
        std::fs::write(config.join(".credentials.json"), login.to_string()).unwrap();
        let registry = serde_json::json!({ "version": 1, "profiles": {
            "work": { "provider": "anthropic", "dir": config.to_str() } } });
        std::fs::write(home.registry(), registry.to_string()).unwrap();
        let env = Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]);
        let machine = Machine::new(home, env, PathBuf::from("/"));
        let sent = |token: &str| {
            let mut headers = http::HeaderMap::new();
            let value = format!("Bearer {token}").parse().unwrap();
            headers.insert(http::header::AUTHORIZATION, value);
            headers
        };
        assert!(!machine.holds("work", &sent("own")), "nothing read yet");
        assert_eq!(machine.accounts().len(), 1);
        assert!(machine.holds("work", &sent("own")));
        assert!(!machine.holds("work", &sent("another accounts")));
        assert!(!machine.holds("work", &http::HeaderMap::new()));
        assert!(!machine.holds("gone", &sent("own")));
        assert!(machine.holds("claude", &sent("any")), "taken at its word");
    }

    #[test]
    fn a_refused_token_is_never_answered_from_memory_and_a_renewal_shows() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let config = dir.path().join("profiles/work/home");
        std::fs::create_dir_all(&config).unwrap();
        let store = |token: &str| {
            let login = serde_json::json!({ "claudeAiOauth": { "accessToken": token, "refreshToken": "r" } });
            std::fs::write(config.join(".credentials.json"), login.to_string()).unwrap();
        };
        let registry = serde_json::json!({ "version": 1, "profiles": {
            "work": { "provider": "anthropic", "dir": config.to_str() } } });
        std::fs::write(home.registry(), registry.to_string()).unwrap();
        let env = Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]);
        let machine = Machine::new(home.clone(), env, PathBuf::from("/"));
        store("one");
        assert_eq!(machine.accounts().len(), 1);
        store("two");
        assert_eq!(machine.token("work").unwrap(), "one", "from memory");
        machine.refuse("one");
        assert_eq!(machine.token("work").unwrap(), "two", "read afresh");
        assert!(!machine.renewing());
        let held = lock::Lock::acquire(&home.credentials_lock(), lock::Policy::CREDENTIALS);
        assert!(machine.renewing());
        drop(held);
        assert!(!machine.renewing());
    }

    #[test]
    fn resolves_zai_selectors_without_naming_a_version() {
        let mut models: Vec<ModelEntry> = ["glm-5.3", "glm-5.4", "glm-5.3-flash"]
            .into_iter()
            .map(|id| providers::catalog::entry(id, None))
            .collect();
        providers::catalog::order(&mut models);
        assert_eq!(models[0].id, "glm-5.4", "newest by the numbers in the id");
        assert_eq!(resolve_zai(&models, "latest").as_deref(), Some("glm-5.4"));
        assert_eq!(
            resolve_zai(&models, "latest:fast").as_deref(),
            Some("glm-5.3-flash")
        );
        assert_eq!(resolve_zai(&models, "glm-5.3").as_deref(), Some("glm-5.3"));
        assert_eq!(
            resolve_zai(&models, "gone").as_deref(),
            Some("glm-5.4"),
            "an id no longer listed: the newest"
        );
        assert!(
            providers::catalog::is_fast_tier("glm-5.3-flash", "")
                && providers::catalog::is_fast_tier("model mini", "")
                && !providers::catalog::is_fast_tier("glm-5.4", "")
                && !providers::catalog::is_fast_tier("flashy", "")
        );
        let weight = |tier, plan| match billing_of(tier, plan) {
            Billing::Subscription { weight } => weight,
            other => panic!("not a subscription: {other:?}"),
        };
        assert_eq!(weight(Some("default_claude_max_20x"), None), 20.0);
        assert_eq!(
            weight(None, Some("max")),
            5.0,
            "subscription is only a floor"
        );
    }

    #[test]
    fn a_hand_lock_takes_any_profile_out_of_the_snapshot_and_its_end_is_an_event() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let ends =
            |hours: i64| crate::model::time::iso(crate::model::time::now_ms() + hours * 3_600_000);
        let registry = serde_json::json!({ "version": 2, "profiles": {
            "work": { "name": "work", "provider": "anthropic", "login": { "dir": dir.path().join("w").to_str() },
                      "lock": { "until": null, "why": "desktop" } },
            "side": { "name": "side", "provider": "anthropic", "login": { "dir": dir.path().join("s").to_str() } },
            "glm": { "name": "glm", "provider": "zai", "login": { "dir": dir.path().join("g").to_str() },
                     "lock": { "until": ends(3), "why": null } },
            "glm2": { "name": "glm2", "provider": "zai", "login": { "dir": dir.path().join("g2").to_str() } },
            "big": { "name": "big", "provider": "local", "server": { "url": "http://big:1", "model": { "id": "m" } },
                     "lock": { "until": ends(-1), "why": "ended" } },
            "small": { "name": "small", "provider": "local", "server": { "url": "http://small:1", "model": { "id": "m" } },
                       "lock": { "until": ends(1), "why": null } },
        } });
        std::fs::write(home.registry(), registry.to_string()).unwrap();
        let env = Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]);
        let machine = Machine::new(home, env, PathBuf::from("/"));
        let snapshot = machine.snapshot();
        assert_eq!(
            snapshot.zai,
            ["glm2"],
            "a locked Z.ai profile is not an alternate"
        );
        let local: Vec<&str> = snapshot.local.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(local, ["big"], "a lock that ended no longer holds");
        let mut locked = snapshot.locked.clone();
        locked.sort();
        assert_eq!(locked, ["glm", "small", "work"]);
        let rows = snapshot.standing["accounts"].as_array().unwrap();
        let by = |name: &str| rows.iter().find(|r| r["name"] == name).unwrap();
        assert_eq!(by("work")["locked"]["source"], "manual");
        assert_eq!(by("work")["locked"]["why"], "desktop");
        assert_eq!(
            by("side")["locked"]["source"],
            "auth",
            "signed out, no hand lock"
        );
        let end = snapshot.next_event_ms.unwrap();
        let soon = crate::model::time::now_ms().unsigned_abs() + 3_700_000;
        assert!(
            end > soon - 200_000 && end < soon,
            "the hour-long lock on `small` ends first: {end}"
        );
        let overview = crate::router::control::App::overview(&machine);
        let profiles = overview["profiles"].as_array().unwrap();
        let of = |name: &str| profiles.iter().find(|p| p["name"] == name).unwrap();
        assert_eq!(of("glm")["locked"]["source"], "manual");
        assert!(of("glm2")["locked"].is_null());
        assert!(of("big")["locked"].is_null());
    }

    #[test]
    fn every_provider_is_an_account_state_with_its_drivers_billing_and_its_filed_windows() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let registry = serde_json::json!({ "version": 2, "profiles": {
            "work": { "name": "work", "provider": "anthropic", "login": { "dir": dir.path().join("w").to_str() } },
            "glm": { "name": "glm", "provider": "zai", "login": { "dir": dir.path().join("g/home").to_str() } },
            "ml": { "name": "ml", "provider": "local",
                    "server": { "url": "http://ml:1", "model": { "id": "qwen4-35b-a3b" }, "standIn": "T4" } },
        } });
        std::fs::write(home.registry(), registry.to_string()).unwrap();
        // One that has no key is signed out, and ranks nowhere.
        std::fs::create_dir(dir.path().join("g")).unwrap();
        let key = serde_json::json!({ "apiKey": "zai-key" }).to_string();
        std::fs::write(dir.path().join("g/zai-credentials.json"), key).unwrap();
        let ahead = crate::model::time::iso_js(crate::model::time::now_js() + 3_600_000.0);
        let usage = serde_json::json!({ "version": 2, "backoffUntil": 0, "buckets": {}, "claims": {},
            "accounts": {
                "slot:work": { "state": "ok", "overage": true, "fiveHour": { "pct": 10, "resetsAt": ahead, "status": "rejected" },
                    "scoped": [{ "name": "Opus", "pct": 50, "resetsAt": ahead }, { "name": "Claude Design", "pct": 90, "resetsAt": ahead }] },
                "zai:glm": { "state": "ok", "fiveHour": { "pct": 20, "resetsAt": ahead } },
            } });
        std::fs::write(home.usage(), usage.to_string()).unwrap();
        let env = Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]);
        let machine = Machine::new(home.clone(), env, PathBuf::from("/"));
        let accounts = machine.accounts();
        let by = |name: &str| accounts.iter().find(|a| a.name == name).unwrap();
        assert_eq!(by("glm").provider, ProviderId::Zai);
        assert_eq!(by("glm").billing, Billing::Subscription { weight: 1.0 });
        assert_eq!(
            by("glm").windows.len(),
            1,
            "its filed window, ranked like any other"
        );
        assert_eq!(by("ml").billing, Billing::Unmetered);
        let work = by("work");
        assert!(
            work.overage,
            "the account is billing extra usage and the owner has not allowed it"
        );
        assert_eq!(work.windows[0].status, Some(WindowStatus::Rejected));
        let scoped: Vec<(&str, &[Tier])> = work.windows[1..]
            .iter()
            .map(|w| (w.name.as_str(), w.binds.as_slice()))
            .collect();
        assert_eq!(
            scoped,
            [("Opus", &[Tier::T2][..])],
            "a scope the table has no model for binds nothing cdeck can place, and is left out"
        );
        // Allowed by the owner, it counts again.
        std::fs::write(crate::model::roles::file(&home), r#"{"overageOk":true}"#).unwrap();
        assert!(
            !machine
                .accounts()
                .iter()
                .find(|a| a.name == "work")
                .unwrap()
                .overage
        );
        // The snapshot ranks all three, the local server at the tier it was declared and held to.
        let snapshot = machine.snapshot();
        assert_eq!(
            snapshot.local[0].serves,
            Tier::T4,
            "a T5 model standing in for T4"
        );
        // A key account serves its model's tier and weaker, never every tier (mini, 21 Dec 23:05:
        // Z.ai sat on the T2 ranking). Its catalogue unread, it serves T5 only.
        assert!(!snapshot.ranked[&Tier::T2].contains(&"glm".to_owned()));
        assert!(!snapshot.ranked[&Tier::T3].contains(&"glm".to_owned()));
        assert!(snapshot.ranked[&Tier::T5].contains(&"glm".to_owned()));
        // With GLM-5.4 (T3 in the table) as its latest model: T3 and weaker, still never T2.
        *machine.zai_models.lock().unwrap() = vec![crate::providers::ModelEntry {
            id: "glm-5.4".into(),
            label: None,
            tier: None,
            context_window: None,
            max_output: None,
            released_at: None,
        }];
        let snapshot = machine.snapshot();
        assert!(!snapshot.ranked[&Tier::T2].contains(&"glm".to_owned()));
        assert!(snapshot.ranked[&Tier::T3].contains(&"glm".to_owned()));
        assert!(
            !snapshot.ranked[&Tier::T3].contains(&"ml".to_owned()),
            "T4 does not answer T3"
        );
        assert_eq!(
            snapshot.ranked[&Tier::T4].last().map(String::as_str),
            Some("ml"),
            "own machines last"
        );
        assert_eq!(
            snapshot.standing["tiers"]["T4"].as_array().map(Vec::len),
            Some(2)
        );
    }
}
