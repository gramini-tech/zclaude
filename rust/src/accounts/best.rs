//! Which Anthropic account should take a class of work next (`zclaude account best`, the
//! extension's `api best`): every account with what ranking needs to know about it, then the
//! router's own ranking over that snapshot (the one whose room runs out first, else the one
//! with the most room).

use crate::model::credentials::Security;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Kind, Profile, Provider, Registry};
use crate::model::usage::UsageCache;
use crate::router::machine::{AccountState, AccountWindow};
use serde_json::{Value, json};

use crate::accounts::clock::Now;
use crate::accounts::identity::describe_identity;
use crate::accounts::list::usage_key;
use crate::accounts::probe::read_login;

/// Plan sizes relative to Claude Pro, keyed by the tier the credential reports.
const PLAN_WEIGHTS: [(&str, f64); 5] = [
    ("default_claude_pro", 1.0),
    ("default_claude_max_5x", 5.0),
    ("default_claude_max_20x", 20.0),
    ("default_team", 1.25),
    ("default_team_premium", 6.25),
];

const SIGNED_OUT: [&str; 2] = ["unauthorized", "dead"];

/// One Anthropic account as `api best` prints it.
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub name: String,
    pub state: String,
    pub tier: Option<String>,
    pub weight: f64,
    pub windows: Option<Value>,
    /// The router's view, for ranking.
    pub rank: AccountState,
}

/// A plan's weight from its rate-limit tier, else a floor from its subscription.
fn weight_of(
    blob: Option<&Value>,
    tier: Option<&str>,
    subscription: Option<&str>,
) -> (f64, Option<String>) {
    let named = blob
        .and_then(|b| b.get("claudeAiOauth"))
        .and_then(|o| o.get("rateLimitTier"))
        .and_then(Value::as_str)
        .or(tier);
    if let Some(weight) = named.and_then(|n| {
        PLAN_WEIGHTS
            .iter()
            .find(|(key, _)| *key == n)
            .map(|(_, w)| *w)
    }) {
        return (weight, named.map(str::to_owned));
    }
    let floor = match subscription {
        Some("max") => 5.0,
        Some("team" | "enterprise") => 1.25,
        _ => 1.0,
    };
    (floor, named.map(str::to_owned))
}

/// Every Anthropic profile, read once (registry, renewal state, each identity and credential).
/// The person's pace of work as the daemon last saved it (`router/pace.json`).
#[must_use]
pub fn demand(home: &Home, now: Now) -> crate::router::rank::Demand {
    crate::router::rank::Demand {
        duty: crate::router::pace::Pace::load(&crate::router::pace::file(home))
            .duty(now.ms.unsigned_abs()),
    }
}

pub fn inventory(
    registry: &Registry,
    home: &Home,
    env: &Env,
    security: &impl Security,
    now: Now,
) -> Vec<Account> {
    let usage = UsageCache::read(&home.usage());
    let renew = crate::model::renew_state::RenewState::read(home);
    let sessions = crate::model::sessions::read_sessions(home);
    let pace = crate::router::pace::Pace::load(&crate::router::pace::file(home));
    let alive = crate::model::sessions::running(&sessions);
    let live: Vec<&crate::model::sessions::SessionRecord> = sessions
        .iter()
        .zip(&alive)
        .filter(|(_, running)| **running)
        .map(|(record, _)| record)
        .collect();
    registry
        .sorted()
        .into_iter()
        // Only a master (or an unassigned profile, as before roles) starts a main session.
        .filter(|profile| profile.may_run_session())
        .filter_map(|profile| match &profile.kind {
            Kind::Login { dir, account, .. } if profile.provider() == Some(Provider::Anthropic) => {
                let read = read_login_of(dir, env, security);
                Some(account_of(
                    profile,
                    account.as_ref(),
                    &read,
                    &Reads {
                        usage: &usage,
                        renew: &renew,
                        live: &live,
                        pace: &pace,
                    },
                    now,
                ))
            }
            _ => None,
        })
        .collect()
}

/// What the inventory reads for every account once.
struct Reads<'a> {
    usage: &'a UsageCache,
    renew: &'a crate::model::renew_state::RenewState,
    live: &'a [&'a crate::model::sessions::SessionRecord],
    pace: &'a crate::router::pace::Pace,
}

/// One read of a profile's identity block and login.
struct Read {
    identity: Option<crate::accounts::identity::Identity>,
    /// The credential as Claude Code wrote it, when it parses.
    blob: Option<Value>,
}

fn read_login_of(dir: &str, env: &Env, security: &impl Security) -> Read {
    let block = crate::accounts::identity::read_identity_block(dir)
        .ok()
        .flatten();
    let identity = describe_identity(block.as_ref());
    let login = read_login(
        security,
        &crate::model::credentials::Login::Profile {
            canonical_dir: dir.to_owned(),
        },
        env,
    );
    let blob: Option<Value> = login
        .secret
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .filter(|b: &Value| {
            b.pointer("/claudeAiOauth/accessToken")
                .is_some_and(Value::is_string)
        });
    Read { identity, blob }
}

fn account_of(
    profile: &Profile,
    account: Option<&crate::model::registry::Binding>,
    read: &Read,
    reads: &Reads<'_>,
    now: Now,
) -> Account {
    let tier = read.identity.as_ref().and_then(|i| i.tier.as_deref());
    let oauth = read.blob.as_ref().and_then(|b| b.get("claudeAiOauth"));
    let subscription = oauth
        .and_then(|o| o.get("subscriptionType"))
        .and_then(Value::as_str);
    let (weight, tier) = weight_of(read.blob.as_ref(), tier, subscription);
    #[allow(clippy::cast_precision_loss)]
    let refresh_expired = oauth
        .and_then(|o| o.get("refreshTokenExpiresAt"))
        .and_then(Value::as_f64)
        .is_some_and(|at| at <= now.ms as f64);
    let login_tag = oauth
        .and_then(|o| o.get("refreshToken"))
        .and_then(Value::as_str)
        .and_then(crate::model::renew_state::fingerprint);
    let quarantined = reads
        .renew
        .is_quarantined(&profile.name, login_tag.as_deref());
    let drifted = account
        .zip(crate::accounts::identity::binding_of(
            read.identity.as_ref(),
        ))
        .is_some_and(|(bound, found)| !bound.same_account(&found));
    let key = usage_key(profile, read.identity.as_ref());
    let entry = reads.usage.accounts.get(&key);
    let state = entry
        .and_then(|e| e.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let windows = entry.map(|e| {
        json!({
            "fiveHour": e.get("fiveHour"),
            "weekly": e.get("weekly"),
            "scoped": e.get("scoped").cloned().unwrap_or_else(|| json!([])),
        })
    });
    let count = reads
        .live
        .iter()
        .filter(|s| s.account_key.as_deref() == Some(key.as_str()))
        .count() as u64;
    Account {
        name: profile.name.clone(),
        state: state.clone(),
        tier,
        weight,
        windows,
        rank: AccountState {
            name: profile.name.clone(),
            account_uuid: read.identity.as_ref().and_then(|i| i.account_uuid.clone()),
            weight,
            signed_out: read.blob.is_none() || SIGNED_OUT.contains(&state.as_str()),
            refresh_expired,
            refresh_expires_at_ms: oauth
                .and_then(|o| o.get("refreshTokenExpiresAt"))
                .and_then(Value::as_f64),
            #[allow(clippy::cast_precision_loss)]
            access_expired: oauth
                .and_then(|o| o.get("expiresAt"))
                .and_then(Value::as_f64)
                .is_some_and(|at| at <= now.ms as f64),
            locked: crate::router::locks::Hold::of(profile, crate::model::time::js(now.ms)),
            quarantined,
            drifted,
            windows_per_week: reads.pace.windows_per_week(&key),
            burn: reads.pace.burn(&key),
            windows: ranked_windows(reads.usage, &key, entry),
            sessions: count,
        },
    }
}

/// The account's usage windows as the router ranks by them: fiveHour, weekly, then the scoped ones.
fn ranked_windows(usage: &UsageCache, key: &str, entry: Option<&Value>) -> Vec<AccountWindow> {
    let mut ranked = Vec::new();
    for which in ["fiveHour", "weekly"] {
        if let Some(window) = usage.window(key, which) {
            ranked.push(AccountWindow::new(
                which,
                window.pct,
                false,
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
            ranked.push(AccountWindow::new(
                name,
                pct,
                scoped.get("severity").and_then(Value::as_str) == Some("critical"),
                scoped
                    .get("resetsAt")
                    .and_then(Value::as_str)
                    .and_then(crate::model::usage::iso_ms),
            ));
        }
    }
    ranked
}

/// Where new work of this class should start. Never refuses: when nothing has
/// room it names the account that comes back first, because the refusal belongs
/// to the provider rather than to a launcher.
#[must_use]
pub fn pick(
    accounts: &[Account],
    klass: &str,
    demand: crate::router::rank::Demand,
    now: Now,
) -> (Option<String>, String) {
    let states: Vec<AccountState> = accounts.iter().map(|a| a.rank.clone()).collect();
    let ranked = crate::router::rank::rank(&states, klass, demand, crate::model::time::js(now.ms));
    if let Some(best) = ranked.first() {
        let account = states.iter().find(|a| &a.name == best);
        let used = match account {
            Some(account) => format!(
                "{}% of its tightest window used",
                binding_pct(account, klass).round()
            ),
            None => "usage unknown".to_owned(),
        };
        let now_js = crate::model::time::js(now.ms);
        let why =
            match account.and_then(|a| crate::router::rank::deadline(a, klass, demand, now_js)) {
                // Ranked first by when its room lapses: say when it must start being spent.
                Some(at) => format!(
                    "its room runs out first if unused (spend by {}; {used})",
                    crate::model::time::local_clock(
                        crate::model::time::whole_ms(at),
                        now.ms.max(0).unsigned_abs()
                    )
                ),
                None => format!("the most room left ({used})"),
            };
        return (Some(best.clone()), why);
    }
    if let Some(back) = soonest_back(&states, klass, now) {
        return (
            Some(back),
            "every account is spent; this one comes back first".to_owned(),
        );
    }
    (None, "no account can take this work".to_owned())
}

fn binding_pct(account: &AccountState, klass: &str) -> f64 {
    account
        .windows
        .iter()
        .filter(|w| w.name == "fiveHour" || w.name == "weekly" || w.name.to_lowercase() == klass)
        .map(|w| if w.critical { w.pct.max(99.0) } else { w.pct })
        .fold(0.0, f64::max)
}

#[allow(clippy::cast_precision_loss)]
/// When every usable account is spent, the one whose binding window comes back
/// first. A window with no reset time is not something to wait for.
fn soonest_back(accounts: &[AccountState], klass: &str, now: Now) -> Option<String> {
    let mut waiting: Vec<(f64, u32, String)> = accounts
        .iter()
        .filter(|a| crate::router::rank::usable(a, now.ms as f64))
        .filter_map(|account| {
            let times: Vec<f64> = account
                .windows
                .iter()
                .filter(|w| {
                    w.name == "fiveHour" || w.name == "weekly" || w.name.to_lowercase() == klass
                })
                .filter_map(|w| w.resets_at_ms)
                .filter(|at| *at > now.ms as f64)
                .collect();
            times
                .iter()
                .copied()
                .fold(None::<f64>, |min, at| {
                    Some(min.map_or(at, |m: f64| m.min(at)))
                })
                .map(|at| {
                    (
                        at,
                        crate::router::rank::tiebreak(account),
                        account.name.clone(),
                    )
                })
        })
        .collect();
    waiting.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    waiting.into_iter().next().map(|w| w.2)
}

/// `api best`'s body, exactly as Node prints it.
#[must_use]
pub fn payload(target: Option<&str>, reason: &str, klass: &str, accounts: &[Account]) -> Value {
    json!({
        "profile": target,
        "reason": reason,
        "klass": klass,
        "accounts": accounts
            .iter()
            .map(|a| json!({ "name": a.name, "state": a.state, "tier": a.tier, "weight": a.weight, "windows": a.windows }))
            .collect::<Vec<Value>>(),
    })
}
