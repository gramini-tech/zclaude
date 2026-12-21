//! The machine as the router sees it: logins read from the Keychain (never
//! refreshed), Z.ai keys and models, and the snapshot of accounts ranked by
//! room that selection works from (Node's accounts/inventory.js, rank.js and
//! router/catalogue.js for Z.ai). Refreshed every 30 s by the router; a
//! request reads only what the last refresh found.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::model::credentials::{self, Login, SystemSecurity};
use crate::model::env::Env;
use crate::model::keychain::SystemKeychain;
use crate::model::lock;
use crate::model::paths::Home;
use crate::model::registry::{Kind, Profile, Provider, Registry};
use crate::model::usage::UsageCache;
use crate::router::locks::Hold;
use serde_json::Value;

use crate::router::attempt::Logins;
use crate::router::select::{Account, LocalServer, Snapshot};

const SIGNED_OUT: [&str; 2] = ["unauthorized", "dead"];

/// One Anthropic account as ranking needs it (Node's inventory row, the fields rank.js reads).
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent facts, each a field of Node's inventory row
pub struct AccountState {
    pub name: String,
    pub account_uuid: Option<String>,
    pub weight: f64,
    pub signed_out: bool,
    pub refresh_expired: bool,
    /// When the login's refresh token stops working: a moment the ranking changes at.
    pub refresh_expires_at_ms: Option<f64>,
    /// The access token has run out (it is only a label: the renewal job replaces it).
    pub access_expired: bool,
    pub quarantined: bool,
    pub drifted: bool,
    /// Taken out of contention by hand (`zclaude account lock`), while the lock holds.
    pub locked: Option<Hold>,
    /// Five-hour windows per weekly budget, learned from its readings (`None`: the prior).
    pub windows_per_week: Option<f64>,
    /// Weekly points a minute of work costs on it, learned (`None`: not yet known).
    pub burn: Option<f64>,
    /// fiveHour, weekly, then the scoped ones (a model's own window) by name.
    pub windows: Vec<AccountWindow>,
    pub sessions: u64,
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
            .filter_map(|p| match &p.kind {
                Kind::Login {
                    provider: Provider::Anthropic,
                    ..
                } => None,
                Kind::Login { .. } => Some(
                    serde_json::json!({ "name": p.name, "kind": "zai", "locked": locked(p) }),
                ),
                Kind::Local { url, .. } => Some(
                    serde_json::json!({ "name": p.name, "kind": "local", "url": url, "locked": locked(p) }),
                ),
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

/// One usage window of an account, as usage.json holds it.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountWindow {
    pub name: String,
    pub pct: f64,
    /// Anthropic marked the window critical (it binds as if at 99%).
    pub critical: bool,
    pub resets_at_ms: Option<f64>,
}

impl AccountWindow {
    #[must_use]
    pub fn new(name: &str, pct: f64, critical: bool, resets_at_ms: Option<f64>) -> Self {
        Self {
            name: name.to_owned(),
            pct,
            critical,
            resets_at_ms,
        }
    }
}

/// A plan's weight from its rate-limit tier, else a floor from its subscription (Node's `weightOf`).
fn weight_of(tier: Option<&str>, subscription: Option<&str>) -> f64 {
    match tier {
        Some("default_claude_pro") => 1.0,
        Some("default_claude_max_5x") => 5.0,
        Some("default_claude_max_20x") => 20.0,
        Some("default_team") => 1.25,
        Some("default_team_premium") => 6.25,
        _ => match subscription {
            Some("max") => 5.0,
            Some("team" | "enterprise") => 1.25,
            _ => 1.0,
        },
    }
}

/// An account's usage windows from usage.json: fiveHour, weekly, then the scoped ones.
fn windows_of(usage: &UsageCache, key: Option<&str>, entry: Option<&Value>) -> Vec<AccountWindow> {
    let mut windows = Vec::new();
    for which in ["fiveHour", "weekly"] {
        if let Some(window) = key.and_then(|k| usage.window(k, which)) {
            let critical = entry
                .and_then(|e| e.pointer(&format!("/{which}/severity")))
                .and_then(Value::as_str)
                == Some("critical");
            windows.push(AccountWindow::new(
                which,
                window.pct,
                critical,
                window.resets_at_ms,
            ));
        }
    }
    for scoped in entry
        .and_then(|e| e.get("scoped"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let (Some(name), Some(pct)) = (
            scoped.get("name").and_then(Value::as_str),
            scoped.get("pct").and_then(Value::as_f64),
        ) {
            let critical = scoped.get("severity").and_then(Value::as_str) == Some("critical");
            windows.push(AccountWindow::new(
                name,
                pct,
                critical,
                scoped
                    .get("resetsAt")
                    .and_then(Value::as_str)
                    .and_then(crate::model::usage::iso_ms),
            ));
        }
    }
    windows
}

/// Every eligible account's deadline per class, as the snapshot reports them.
fn deadlines_of(
    states: &[AccountState],
    classes: &[&str],
    demand: crate::router::rank::Demand,
    now: f64,
) -> HashMap<String, HashMap<String, u64>> {
    classes
        .iter()
        .map(|c| {
            let of_class = states
                .iter()
                .filter_map(|a| {
                    crate::router::rank::deadline(a, c, demand, now)
                        .map(|at| (a.name.clone(), crate::model::time::whole_ms(at)))
                })
                .collect();
            ((*c).to_owned(), of_class)
        })
        .collect()
}

/// The plan a weight stands for, for the page (`weight_of`'s inverse).
/// The ranking as the CLI and the pages show it: per class, the accounts best first with
/// the moment their perishable room must start being spent; every account's windows.
fn standing(
    home: &Home,
    states: &[AccountState],
    classes: &[&str],
    ranked: &HashMap<String, Vec<String>>,
    deadlines: &HashMap<String, HashMap<String, u64>>,
    now: f64,
) -> Value {
    let by_name: HashMap<&str, &AccountState> =
        states.iter().map(|a| (a.name.as_str(), a)).collect();
    let order: serde_json::Map<String, Value> = classes
        .iter()
        .map(|klass| {
            let rows: Vec<Value> = ranked
                .get(*klass)
                .into_iter()
                .flatten()
                .filter_map(|name| by_name.get(name.as_str()))
                .map(|a| {
                    serde_json::json!({
                        "name": a.name,
                        "deadline": deadlines.get(*klass).and_then(|d| d.get(&a.name)),
                    })
                })
                .collect();
            ((*klass).to_owned(), Value::Array(rows))
        })
        .collect();
    let accounts: Vec<Value> = states
        .iter()
        .map(|a| {
            serde_json::json!({
                "name": a.name,
                "plan": plan_of(a.weight),
                "signedOut": a.signed_out,
                "refreshExpired": a.refresh_expired,
                "quarantined": a.quarantined,
                "drifted": a.drifted,
                "locked": crate::router::locks::view(a.locked.as_ref(), a.facts_on(home), None, now),
                "weight": a.weight,
                "sessions": a.sessions,
                "windows": a.windows,
                "windowsPerWeek": a.windows_per_week,
            })
        })
        .collect();
    serde_json::json!({ "classes": order, "accounts": accounts })
}

fn plan_of(weight: f64) -> &'static str {
    match weight {
        w if (w - 20.0).abs() < f64::EPSILON => "Max 20x",
        w if (w - 5.0).abs() < f64::EPSILON => "Max 5x",
        w if (w - 6.25).abs() < f64::EPSILON => "Team Premium",
        w if (w - 1.25).abs() < f64::EPSILON => "Team",
        _ => "Pro",
    }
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

/// One Z.ai model in the catalogue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZaiModel {
    pub id: String,
    pub fast: bool,
}

/// Node's `isFastTier`.
fn is_fast(id: &str) -> bool {
    let id = id.to_lowercase();
    ["flash", "haiku", "mini", "lite", "turbo", "small"]
        .iter()
        .any(|word| {
            id.match_indices(word).any(|(at, _)| {
                let before = id[..at]
                    .chars()
                    .last()
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
                let after = id[at + word.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
                before && after
            })
        })
}

/// Node's ordering for Z.ai rows (no release dates there): version numbers in the id
/// descending, then the shorter id, then alphabetical.
fn order_models(models: &mut [ZaiModel]) {
    let numbers = |id: &str| -> Vec<i64> {
        id.split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse().ok())
            .collect()
    };
    models.sort_by(|a, b| {
        let (na, nb) = (numbers(&a.id), numbers(&b.id));
        let len = na.len().max(nb.len());
        for i in 0..len {
            let (x, y) = (
                na.get(i).copied().unwrap_or(-1),
                nb.get(i).copied().unwrap_or(-1),
            );
            if x != y {
                return y.cmp(&x);
            }
        }
        a.id.len().cmp(&b.id.len()).then_with(|| a.id.cmp(&b.id))
    });
}

/// Node's `resolveModel` for Z.ai: latest, latest:fast (newest fast, else newest), an exact id, else newest.
#[must_use]
pub fn resolve_zai(models: &[ZaiModel], selector: &str) -> Option<String> {
    let newest = models.first().map(|m| m.id.clone());
    match selector {
        "" | "latest" => newest,
        "latest:fast" => models
            .iter()
            .find(|m| m.fast)
            .map(|m| m.id.clone())
            .or(newest),
        exact => models
            .iter()
            .find(|m| m.id == exact)
            .map(|m| m.id.clone())
            .or(newest),
    }
}

/// The machine's logins and Z.ai catalogue, read only.
pub struct Machine {
    pub home: Home,
    pub env: Env,
    pub cwd: PathBuf,
    zai_models: Mutex<Vec<ZaiModel>>,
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
            zai_models: Mutex::new(Vec::new()),
            observed: Mutex::new(HashMap::new()),
            tokens: Mutex::new(HashMap::new()),
            refused: Mutex::new(HashSet::new()),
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
        let Kind::Login {
            provider: Provider::Anthropic,
            dir,
            ..
        } = record.kind
        else {
            return Err(format!("{profile} is not an Anthropic account"));
        };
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
                matches!(profile.kind, Kind::Login { .. })
                    .then(|| crate::accounts::list::usage_key_of(&profile))
            }
        }
    }

    fn registry(&self) -> Registry {
        Registry::read(&self.home.registry(), &self.cwd).0
    }

    /// Z.ai's API base (`ZCLAUDE_BASE_URL`, else Z.ai's), Node's `zaiConfig`.
    fn zai_api_base(&self) -> String {
        self.env.zai_api_base()
    }

    /// The Z.ai profile a target names, or the first one that is not locked.
    fn zai_profile(&self, name: Option<&str>) -> Option<Profile> {
        let now = crate::model::time::now_js();
        self.registry().profiles.into_iter().find(|p| {
            matches!(
                p.kind,
                Kind::Login {
                    provider: Provider::Zai,
                    ..
                }
            ) && match name {
                Some(n) => p.name == n,
                None => Hold::of(p, now).is_none(),
            }
        })
    }

    /// The machine's accounts, logins read, for ranking.
    #[must_use]
    pub fn accounts(&self) -> Vec<AccountState> {
        let usage = UsageCache::read(&self.home.usage());
        let renew = crate::model::renew_state::RenewState::read(&self.home);
        let now = crate::model::time::now_js();
        let sessions = crate::model::sessions::read_sessions(&self.home);
        let mut out = Vec::new();
        let mut tokens = HashMap::new();
        for profile in self.registry().profiles {
            let Kind::Login {
                provider: Provider::Anthropic,
                dir,
                account,
                ..
            } = &profile.kind
            else {
                continue;
            };
            let login = credentials::read_login(
                &SystemSecurity,
                &Login::Profile {
                    canonical_dir: dir.clone(),
                },
                &self.env,
            )
            .ok()
            .flatten()
            .and_then(|text| credentials::parse_login(&text));
            if let Some(login) = &login {
                tokens.insert(
                    profile.name.clone(),
                    (login.access_token.clone(), login.expires_at_ms),
                );
            }
            let key = Some(crate::accounts::list::usage_key_of(&profile));
            let entry = key.as_ref().and_then(|k| usage.accounts.get(k));
            let windows = windows_of(&usage, key.as_deref(), entry);
            let state = key.as_ref().and_then(|k| usage.state(k));
            let learned = key.as_deref().map(|k| {
                let pace = self
                    .pace
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (pace.windows_per_week(k), pace.burn(k))
            });
            let drifted = match (account, signed_in_as(dir)) {
                (Some(bound), Some((uuid, org))) => {
                    bound.account_uuid != uuid || bound.organization_uuid != org
                }
                _ => false,
            };
            out.push(AccountState {
                name: profile.name.clone(),
                account_uuid: account.as_ref().map(|a| a.account_uuid.clone()),
                weight: weight_of(
                    login.as_ref().and_then(|l| l.rate_limit_tier.as_deref()),
                    login.as_ref().and_then(|l| l.subscription_type.as_deref()),
                ),
                signed_out: login.is_none() || state.is_some_and(|s| SIGNED_OUT.contains(&s)),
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
                windows_per_week: learned.and_then(|(per_week, _)| per_week),
                burn: learned.and_then(|(_, burn)| burn),
                windows,
                sessions: sessions
                    .iter()
                    .filter(|s| {
                        key.as_ref()
                            .is_some_and(|k| s.account_key.as_deref() == Some(k))
                    })
                    .count() as u64,
            });
        }
        // Whole, so a removed or signed-out profile leaves the cache too.
        *self
            .tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = tokens;
        out
    }

    /// The selector's snapshot: accounts (with the classes each can take), ranked per class, Z.ai profiles, local servers.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        let states = self.accounts();
        let now = crate::model::time::now_js();
        let demand = self.demand();
        let classes = ["fable", "opus", "sonnet", "haiku"];
        let accounts = states
            .iter()
            .map(|a| Account {
                name: a.name.clone(),
                eligible: classes
                    .iter()
                    .filter(|c| crate::router::rank::eligible(a, c, now))
                    .map(|c| (*c).to_owned())
                    .collect(),
            })
            .collect();
        let ranked: HashMap<String, Vec<String>> = classes
            .iter()
            .map(|c| {
                (
                    (*c).to_owned(),
                    crate::router::rank::rank(&states, c, demand, now),
                )
            })
            .collect();
        let registry = self.registry();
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
            .filter(|p| {
                matches!(
                    p.kind,
                    Kind::Login {
                        provider: Provider::Zai,
                        ..
                    }
                ) && !is_held(p)
            })
            .map(|p| p.name.clone())
            .collect();
        let local = registry
            .profiles
            .iter()
            .filter(|p| !is_held(p))
            .filter_map(|p| match &p.kind {
                Kind::Local {
                    url,
                    model,
                    equivalent,
                    ..
                } => Some(LocalServer {
                    name: p.name.clone(),
                    url: url.clone(),
                    model: model.id.clone(),
                    context_window: model.context_window,
                    tools: model.tools,
                    equivalent: equivalent.clone(),
                }),
                Kind::Login { .. } => None,
            })
            .collect();
        let deadlines = deadlines_of(&states, &classes, demand, now);
        let standing = standing(&self.home, &states, &classes, &ranked, &deadlines, now);
        let roles = self.role_view(&registry);
        // A lock on a Z.ai or local profile ends at a moment the alternates change at too.
        let lock_ends = held
            .iter()
            .filter(|(p, _)| p.provider() != Some(Provider::Anthropic))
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
        }
    }

    /// Save the learned pace when it changed (the keeper calls it every 30 s).
    pub fn save_pace(&self) {
        self.pace
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .save(&crate::router::pace::file(&self.home));
    }

    /// Fetch Z.ai's model list (at most every refresh; the router calls it every 6 h).
    pub async fn refresh_zai_models(&self, client: &reqwest::Client) {
        let Ok(key) = self.zai_key(None) else { return };
        let url = format!("{}/api/coding/paas/v4/models", self.zai_api_base());
        let Ok(reply) = client
            .get(&url)
            .bearer_auth(key)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        else {
            return;
        };
        let Ok(listing) = reply.json::<Value>().await else {
            return;
        };
        let mut models: Vec<ZaiModel> = listing
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m.get("id").and_then(Value::as_str))
            .map(|id| ZaiModel {
                id: id.to_owned(),
                fast: is_fast(id),
            })
            .collect();
        if models.is_empty() {
            return;
        }
        order_models(&mut models);
        *self
            .zai_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = models;
    }
}

impl Logins for Machine {
    /// A profile's access token: from the cache the snapshot fills, else read
    /// now (off the runtime's workers). An expired one is refused (the renewal
    /// job keeps them fresh).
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

    fn refuse(&self, token: &str) {
        self.refused
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(token.to_owned());
    }

    fn renewing(&self) -> bool {
        lock::held(&self.home.credentials_lock(), lock::Policy::CREDENTIALS)
    }

    /// Node's `loadCredential` for Z.ai: the secure store's `zclaude` item for the profile's
    /// directory, else its file (`accounts::store::zai_key_at`).
    fn zai_key(&self, profile: Option<&str>) -> Result<String, String> {
        let record = self
            .zai_profile(profile)
            .ok_or_else(|| "no Z.ai profile is registered".to_owned())?;
        let Kind::Login { dir, .. } = &record.kind else {
            return Err("not a Z.ai profile".into());
        };
        let root = Path::new(dir)
            .parent()
            .ok_or("a Z.ai profile without a directory")?;
        crate::accounts::store::zai_key_at(root, &self.env, &SystemKeychain)?
            .map(|(key, _)| key)
            .ok_or_else(|| format!("{} has no Z.ai key", record.name))
    }

    fn zai_model(&self, selector: &str) -> Option<String> {
        resolve_zai(
            &self
                .zai_models
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            selector,
        )
    }

    /// Node's throttled `observeUsage`: filed under the account the slot is
    /// signed in to now (its `.claude.json`), written off the request path.
    fn observe(&self, owner: Option<&str>, headers: &http::HeaderMap) {
        let clock = crate::model::time::now_ms();
        let now = clock.unsigned_abs();
        let Some(reading) =
            crate::router::retry::read_quota_headers(headers, crate::model::time::js(clock))
        else {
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

    fn zai_base(&self) -> String {
        self.env.pick("ZCLAUDE_ANTHROPIC_BASE_URL").map_or_else(
            || format!("{}/api/anthropic", self.zai_api_base()),
            str::to_owned,
        )
    }
}

#[cfg(test)]
mod tests {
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
            out.insert(crate::router::retry::FIVE_HOUR, pct.parse().unwrap());
            out
        };
        let pct = || {
            std::thread::sleep(Duration::from_millis(300));
            UsageCache::read(&home.usage())
                .window("a-1/o-1", "fiveHour")
                .map(|w| w.pct)
        };
        machine.observe(Some("work"), &headers("0.40"));
        assert_eq!(
            pct(),
            Some(40.0),
            "filed under the account its .claude.json names"
        );
        machine.observe(Some("work"), &headers("0.405"));
        assert_eq!(
            pct(),
            Some(40.0),
            "half a point and seconds later: not written"
        );
        machine.observe(Some("work"), &headers("0.42"));
        assert_eq!(pct(), Some(42.0), "a point or more: written");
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
        let env = Env::from_pairs([("ZCLAUDE_NO_KEYCHAIN", "1")]);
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
        let mut models = vec![
            ZaiModel {
                id: "glm-5.3".into(),
                fast: false,
            },
            ZaiModel {
                id: "glm-5.4".into(),
                fast: false,
            },
            ZaiModel {
                id: "glm-5.3-flash".into(),
                fast: true,
            },
        ];
        order_models(&mut models);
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
            is_fast("glm-5.3-flash")
                && is_fast("model mini")
                && !is_fast("glm-5.4")
                && !is_fast("flashy")
        );
        assert_eq!(weight_of(Some("default_claude_max_20x"), None), 20.0);
        assert_eq!(
            weight_of(None, Some("max")),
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
        let registry = serde_json::json!({ "version": 1, "profiles": {
            "work": { "provider": "anthropic", "dir": dir.path().join("w").to_str(),
                      "lock": { "until": null, "why": "desktop" } },
            "side": { "provider": "anthropic", "dir": dir.path().join("s").to_str() },
            "glm": { "provider": "zai", "dir": dir.path().join("g").to_str(),
                     "lock": { "until": ends(3), "why": null } },
            "glm2": { "provider": "zai", "dir": dir.path().join("g2").to_str() },
            "big": { "provider": "vllm", "url": "http://big:1", "model": { "id": "m" },
                     "lock": { "until": ends(-1), "why": "ended" } },
            "small": { "provider": "vllm", "url": "http://small:1", "model": { "id": "m" },
                       "lock": { "until": ends(1), "why": null } },
        } });
        std::fs::write(home.registry(), registry.to_string()).unwrap();
        let env = Env::from_pairs([("ZCLAUDE_NO_KEYCHAIN", "1")]);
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
}
