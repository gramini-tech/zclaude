//! Which Anthropic account should take a tier of work next (`cdeck account best`): the router's own
//! ranking over the accounts that may run a main session (the one whose room runs out first, else
//! the one with the most room).

use serde_json::{Value, json};

use crate::accounts::clock::Now;
use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Profile;
use crate::model::tiers::Tier;
use crate::model::time::{js, local_clock, whole_ms};
use crate::providers::ProviderId;
use crate::router::machine::{AccountState, Machine};
use crate::router::pace::{self, Pace};
use crate::router::rank::{self, Demand};

/// `GET best`: which profile Auto would start a session on, and the ranking behind it.
pub(super) fn get(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let tier = Tier::parse(call.query("tier").unwrap_or("T2"))
        .ok_or_else(|| ApiError::invalid("A tier is one of T1, T2, T3, T4 or T5."))?;
    let accounts = inventory(ctx.home, ctx.env);
    let now = Now::real();
    let (target, reason) = pick(&accounts, tier, demand(ctx.home, now), now);
    Ok(payload(target.as_deref(), &reason, tier, &accounts))
}

/// The person's pace of work as the daemon last saved it (`router/pace.json`).
fn demand(home: &Home, now: Now) -> Demand {
    Demand {
        duty: Pace::load(&pace::file(home)).duty(now.ms.unsigned_abs()),
    }
}

/// Every Anthropic account that may start a main session: a master, or a profile without roles.
fn inventory(home: &Home, env: &Env) -> Vec<AccountState> {
    let machine = Machine::new(home.clone(), env.clone(), crate::accounts::support::cwd());
    let may = |profile: &Profile| {
        let is_claude = profile.provider == ProviderId::Anthropic;
        is_claude && profile.dir().is_some() && profile.may_run_session()
    };
    machine.accounts_that(&may)
}

/// Where new work of this tier should start. Never refuses: when nothing has
/// room it names the account that comes back first, because the refusal belongs
/// to the provider rather than to a launcher.
fn pick(
    accounts: &[AccountState],
    tier: Tier,
    demand: Demand,
    now: Now,
) -> (Option<String>, String) {
    let ranked = rank::rank(accounts, tier, demand, js(now.ms));
    let best = ranked.first();
    let best = best.and_then(|name| accounts.iter().find(|a| a.name == *name));
    if let Some(best) = best {
        return (Some(best.name.clone()), why(best, tier, demand, now));
    }
    match soonest_back(accounts, tier, now) {
        Some(back) => (
            Some(back),
            "every account is spent; this one comes back first".to_owned(),
        ),
        None => (None, "no account can take this work".to_owned()),
    }
}

fn why(best: &AccountState, tier: Tier, demand: Demand, now: Now) -> String {
    let at = js(now.ms);
    let used = rank::binding(best, tier, at).round();
    let used = format!("{used}% of its tightest window used");
    // Ranked first by when its room lapses: say when it must start being spent.
    match rank::deadline(best, tier, demand, at) {
        Some(by) => {
            let by = local_clock(whole_ms(by), now.ms.max(0).unsigned_abs());
            format!("its room runs out first if unused (spend by {by}; {used})")
        }
        None => format!("the most room left ({used})"),
    }
}

/// When every usable account is spent, the one whose binding window comes back
/// first. A window with no reset time is not something to wait for.
fn soonest_back(accounts: &[AccountState], tier: Tier, now: Now) -> Option<String> {
    let now = js(now.ms);
    let back = |account: &AccountState| {
        let windows = account.windows.iter().filter(|w| rank::binds(w, tier));
        let resets = windows.filter_map(|w| w.resets_at_ms);
        resets.filter(|at| *at > now).min_by(f64::total_cmp)
    };
    let usable = accounts.iter().filter(|a| rank::usable(a, now));
    let waiting = usable.filter_map(|a| Some((back(a)?, rank::tiebreak(a), &a.name)));
    let first = waiting.min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    first.map(|(.., name)| name.clone())
}

/// `api best`'s body.
fn payload(target: Option<&str>, reason: &str, tier: Tier, accounts: &[AccountState]) -> Value {
    let row = |account: &AccountState| {
        json!({
            "name": account.name,
            "signedOut": account.signed_out,
            "weight": account.weight(),
            "windows": account.window_views(),
        })
    };
    json!({
        "profile": target,
        "reason": reason,
        "tier": tier.as_str(),
        "accounts": accounts.iter().map(row).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
#[path = "best_tests.rs"]
mod tests;
