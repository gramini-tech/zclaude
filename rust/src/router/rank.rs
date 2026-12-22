//! Which account takes the next conversation of a tier, whatever its provider: the order that keeps
//! the pool working longest (owner, 20 Dec 2026: "take into account where the
//! usage reset times so as to prolong available usage ... the goal of optimized
//! switching is to minimize downtime, if not completely eliminate it").
//!
//! Every window's unused room is perishable: at the window's reset it is gone and
//! the window starts again from empty. Over any stretch the same amount of work is
//! done whichever account does it, so what an order decides is which room is still
//! there when demand outruns the pool: the room that lapses later. So accounts are
//! taken earliest deadline first, the deadline being the latest moment an account
//! can start being spent and still spend all its perishable room:
//! - a running five-hour window with room: its reset;
//! - a running weekly (or the tier's own) budget: its reset, less the hours its
//!   five-hour windows need to deliver what is left (a Pro budget must start early;
//!   a plan with no five-hour limit, Ultra-class, can wait for its reset);
//! - nothing running: no deadline, it waits as reserve.
//!
//! So a five-hour window is spent before it lapses, a weekly budget that its windows
//! can only just deliver is spent before a roomier one, windows open one after
//! another (staggered resets, so the pool never reaches its limits all at once), and
//! a plan without five-hour limits is base load while the Pro windows are spent as
//! they come round (owner, 20 Dec). Deadlines are moments, not rates: the passing of
//! time alone never reorders accounts, only events do (a reset, a usage reading, a
//! refusal, a login change), which is why the daemon re-ranks on events and keeps one
//! timer, at the next reset.
//!
//! Earliest deadline first spends the room most at risk, but on its own it parks the
//! five-hour clocks of plans whose weekly room is not yet at risk, and a five-hour window
//! that is not running is rate the account can never deliver later. So the order has two
//! states (owner, 21 Dec: "optimize for lesser waste as primarily, lower downtime as
//! secondary, but still optimize in away that both objectives are met"):
//! - urgent, when some account's latest start (`latest_start`: its weekly reset less the
//!   time its room takes to spend, at the slower of its five-hour cap and the person's own
//!   pace of work) falls within `URGENT_WITHIN_MS`: earliest deadline first, as above;
//! - otherwise every five-hour clock is kept turning: the account whose five-hour window is
//!   least used first, plans without a five-hour limit last (they can catch up at any pace).
//!
//! Until the daemon has learned the pace of work (`router::pace`: a day of traffic), the
//! order is always the urgent one. The benchmark in the tests (`bench_*`) measures this
//! against most room first (Node), round robin, least loaded and a clairvoyant planner.
//!
//! A window whose reset time has passed counts as reset at once.

use crate::model::tiers::Tier;
use crate::providers::{Billing, ProviderId, Window, WindowStatus};
use crate::router::machine::AccountState;

/// How much of an account one request of a tier costs, relative to T2 (opus).
const fn tier_weight(tier: Tier) -> f64 {
    match tier {
        Tier::T1 => 2.0,
        Tier::T2 => 1.0,
        Tier::T3 => 0.2,
        Tier::T4 => 0.04,
        Tier::T5 => 0.01,
    }
}
/// A window at or past this is too full to send to.
pub const CEILING: f64 = 95.0;
const MS_PER_HOUR: f64 = 3_600_000.0;
const WINDOW_MS: f64 = 5.0 * MS_PER_HOUR;
/// An account whose latest start is this close makes the order urgent.
pub const URGENT_WITHIN_MS: f64 = 24.0 * MS_PER_HOUR;

/// The person's pace of work, learned by the daemon (`router::pace`): the share of the last
/// week's minutes that had work in them. `None` until a day has been watched.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Demand {
    pub duty: Option<f64>,
}

/// How many full five-hour windows one weekly budget holds. Anthropic does not
/// publish it; observed readings (a window's and the week's percentages moving
/// together) put it near this, and the machine layer can refine it per account.
pub const WINDOWS_PER_WEEK: f64 = 8.0;

/// A window's state at `now`: its percentage, and its reset when it is running (a
/// reading with a reset time; an unopened window has none). A window past its reset
/// is empty and not running. Its status is read before its percentage (a window can be
/// refused at a low utilization): a refused one binds as full, a critical one as 99%.
fn live(window: &Window, now_ms: f64) -> (f64, Option<f64>) {
    match window.resets_at_ms {
        Some(at) if at <= now_ms => (0.0, None),
        resets => {
            let pct = if window.status == Some(WindowStatus::Rejected) {
                100.0
            } else if window.critical {
                window.pct.max(99.0)
            } else {
                window.pct
            };
            (pct, resets)
        }
    }
}

/// Whether a window binds a tier: an unscoped one binds every tier, a model-scoped one
/// only its own.
#[must_use]
pub fn binds(window: &Window, tier: Tier) -> bool {
    window.binds.is_empty() || window.binds.contains(&tier)
}

/// Where an account with no window reading sits (throttled after a usage 429, offline, never
/// polled): its state is unknown, neither empty nor full.
///
/// A Claude subscription goes first, because one request settles it: every Anthropic reply
/// carries the account's quota, a refusal included, and a refusal also sits the account out.
/// Ranked last it got no request, so it never earned a reading while the usage endpoint
/// throttled it (max, 22 Dec: renewed, 0% used, a day and a half to its reset, and idle).
/// Any other provider's replies carry no quota, so an unread one stays after every account
/// with a reading. A server of the owner's own has no windows by nature and is not unknown.
fn reading_rank(account: &AccountState) -> u8 {
    if !account.windows.is_empty() || matches!(account.billing, Billing::Unmetered) {
        return 1;
    }
    let settled_by_one_request = account.provider == ProviderId::Anthropic
        && matches!(account.billing, Billing::Subscription { .. });
    if settled_by_one_request { 0 } else { 2 }
}

/// Where an account sits in the order before any deadline is read: subscription room is
/// spent first (it lapses), then credits, then free tiers, then pay-per-token accounts,
/// and the owner's own machines last, as alternates.
const fn billing_rank(billing: Billing) -> u8 {
    match billing {
        Billing::Subscription { .. } => 0,
        Billing::Credits { .. } => 1,
        Billing::Free => 2,
        Billing::Metered { .. } => 3,
        Billing::Unmetered => 4,
    }
}

/// Whether the account may be spent at all: a login that works, no hand lock holding, and
/// not billing extra usage (`AccountState::overage`).
#[must_use]
pub fn usable(account: &AccountState, now_ms: f64) -> bool {
    // An expired access token is refused by the router itself until the renewal replaces it
    // (the credential change re-ranks); ranking it would cost every request a wasted attempt.
    !account.signed_out
        && !account.overage
        && !account.access_expired
        && !account.refresh_expired
        && !account.quarantined
        && !account.drifted
        && !account.locked.as_ref().is_some_and(|l| l.holds(now_ms))
}

/// The fullest window that binds this tier, at `now`.
pub fn binding(account: &AccountState, tier: Tier, now_ms: f64) -> f64 {
    account
        .windows
        .iter()
        .filter(|w| binds(w, tier))
        .map(|w| live(w, now_ms).0)
        .fold(0.0, f64::max)
}

/// Whether the account may take work of this tier now: it is usable, its model (a model
/// server's) serves the tier, and no window that binds the tier is full.
#[must_use]
pub fn eligible(account: &AccountState, tier: Tier, now_ms: f64) -> bool {
    usable(account, now_ms)
        && account.serves.is_none_or(|own| own.serves(tier))
        && binding(account, tier, now_ms) < CEILING
}

/// Room left below the ceiling in requests of this tier (a plan's weight scales it).
fn room(account: &AccountState, pct: f64, tier: Tier) -> f64 {
    account.weight() * (CEILING - pct).max(0.0) / 100.0 / tier_weight(tier)
}

/// The latest moment this account can start being spent and still spend all of
/// its perishable room for this tier; `None` when nothing of it is running.
/// The latest moment the account's perishable room for `tier` can start being spent
/// (`None`: nothing running, a reserve).
#[must_use]
pub fn deadline(account: &AccountState, tier: Tier, demand: Demand, now_ms: f64) -> Option<f64> {
    let windows: Vec<(&str, f64, Option<f64>)> = account
        .windows
        .iter()
        .filter(|w| binds(w, tier))
        .map(|w| {
            let (pct, resets) = live(w, now_ms);
            (w.name.as_str(), (CEILING - pct).max(0.0) / 100.0, resets)
        })
        .collect();
    let short = windows.iter().find(|(name, ..)| *name == "fiveHour");
    // A running five-hour window's room lapses at its reset, which costs something only when
    // the account's weekly room is bound by its five-hour windows. A plan whose weekly room
    // takes longer to spend at the person's pace than its windows need (a Max 20x under one
    // person's work) loses nothing when a window resets unfilled.
    let paced = budgets(account, tier, demand, now_ms)
        .iter()
        .any(|(_, windows, working)| working.is_some_and(|w| w > *windows));
    let lapse = short
        .and_then(|(_, room, resets)| resets.filter(|_| *room > 0.0))
        .filter(|_| !paced);
    // A running long budget: room as five-hour windows' worth, which a five-hour-limited
    // plan needs that many windows of time to deliver.
    let long = windows
        .iter()
        .filter(|(name, _, resets)| *name != "fiveHour" && resets.is_some())
        .filter_map(|(_, room, resets)| {
            resets.map(|at| {
                (
                    room * account.windows_per_week.unwrap_or(WINDOWS_PER_WEEK),
                    at,
                )
            })
        })
        .filter(|(room, _)| *room > 0.0)
        .map(|(room, at)| match short {
            Some(_) => at - room * WINDOW_MS,
            None => at,
        })
        .min_by(f64::total_cmp);
    [lapse, long].into_iter().flatten().min_by(f64::total_cmp)
}

/// An account's running long budgets with room: when each resets, and how long spending its
/// room takes at the slower of its five-hour cap and the person's pace of work (`burn` weekly
/// points per minute of work, `duty` of the minutes having work), as (reset, windows' time,
/// working time). The working time is `None` until burn and duty are known.
fn budgets(
    account: &AccountState,
    tier: Tier,
    demand: Demand,
    now_ms: f64,
) -> Vec<(f64, f64, Option<f64>)> {
    let short = account.windows.iter().any(|w| w.name == "fiveHour");
    let per_week = account.windows_per_week.unwrap_or(WINDOWS_PER_WEEK);
    let pace = match (account.burn, demand.duty) {
        (Some(burn), Some(duty)) if burn > 0.0 && duty > 0.0 => Some(burn * duty),
        _ => None,
    };
    account
        .windows
        .iter()
        .filter(|w| w.name != "fiveHour" && binds(w, tier))
        .filter_map(|w| {
            let (pct, resets) = live(w, now_ms);
            let at = resets?;
            let points = (CEILING - pct).max(0.0);
            (points > 0.0).then(|| {
                let windows = if short {
                    points / 100.0 * per_week * WINDOW_MS
                } else {
                    0.0
                };
                (
                    at,
                    windows,
                    pace.map(|per_minute| points / per_minute * 60_000.0),
                )
            })
        })
        .collect()
}

/// The latest moment an account's running long budgets can start being spent and still be
/// spent in full, on its own: each budget's reset less the longer of its two times
/// (`budgets`). `None`: no long budget running with room.
#[must_use]
pub fn latest_start(
    account: &AccountState,
    tier: Tier,
    demand: Demand,
    now_ms: f64,
) -> Option<f64> {
    budgets(account, tier, demand, now_ms)
        .into_iter()
        .map(|(at, windows, working)| at - windows.max(working.unwrap_or(0.0)))
        .min_by(f64::total_cmp)
}

/// The latest moment the pool can start spending its long budgets earliest reset first and
/// still spend them all: the person works on one account at a time, so the working times of
/// every budget that resets by a moment add up before it (the demand test of earliest deadline
/// first scheduling), while each budget's five-hour windows bound it alone.
#[must_use]
pub fn pool_latest_start(
    accounts: &[AccountState],
    tier: Tier,
    demand: Demand,
    now_ms: f64,
) -> Option<f64> {
    let mut all: Vec<(f64, f64, Option<f64>)> = accounts
        .iter()
        .filter(|a| eligible(a, tier, now_ms) && matches!(a.billing, Billing::Subscription { .. }))
        .flat_map(|a| budgets(a, tier, demand, now_ms))
        .collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut working = 0.0;
    all.into_iter()
        .map(|(at, windows, own)| {
            working += own.unwrap_or(0.0);
            at - windows.max(working)
        })
        .min_by(f64::total_cmp)
}

/// Whether some room of the accounts that may take this tier is due within
/// `URGENT_WITHIN_MS` (always, until the pace of work is known).
#[must_use]
pub fn urgent(accounts: &[AccountState], tier: Tier, demand: Demand, now_ms: f64) -> bool {
    demand.duty.is_none()
        || pool_latest_start(accounts, tier, demand, now_ms)
            .is_some_and(|at| at - now_ms < URGENT_WITHIN_MS)
}

/// How much of the account's five-hour window is used now; `None` for a plan without one.
fn five_hour_used(account: &AccountState, now_ms: f64) -> Option<f64> {
    account
        .windows
        .iter()
        .find(|w| w.name == "fiveHour")
        .map(|w| live(w, now_ms).0)
}

/// Room left in the tier's tightest window: the tie-break among accounts with nothing running.
fn capacity(account: &AccountState, tier: Tier, now_ms: f64) -> f64 {
    room(account, binding(account, tier, now_ms), tier)
}

/// FNV-1a over the account uuid (or name): a stable last tie-break.
#[must_use]
pub fn tiebreak(account: &AccountState) -> u32 {
    let text = account.account_uuid.as_deref().unwrap_or(&account.name);
    text.encode_utf16().fold(2_166_136_261_u32, |hash, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(16_777_619)
    })
}

/// The accounts that may take work of this tier, whatever their provider, subscription room
/// first (a pay-per-token, free or own-machine account never ahead of it). Urgent (`urgent`): earliest deadline
/// first, those with nothing running after, most room first. Otherwise: least-used five-hour
/// window first, plans without one last, then by deadline and room. Ties: fewer live
/// sessions, then the stable tie-break.
#[must_use]
pub fn rank(accounts: &[AccountState], tier: Tier, demand: Demand, now_ms: f64) -> Vec<String> {
    let turning = !urgent(accounts, tier, demand, now_ms);
    order(accounts, tier, demand, now_ms, turning)
}

/// The order itself: `turning` keeps the five-hour clocks turning, else earliest deadline first.
fn order(
    accounts: &[AccountState],
    tier: Tier,
    demand: Demand,
    now_ms: f64,
    turning: bool,
) -> Vec<String> {
    let mut scored: Vec<(&AccountState, f64, f64, f64)> = accounts
        .iter()
        .filter(|a| eligible(a, tier, now_ms))
        .map(|a| {
            let due = deadline(a, tier, demand, now_ms).unwrap_or(f64::INFINITY);
            // A plan without a five-hour limit sorts after every five-hour window.
            let used = five_hour_used(a, now_ms).unwrap_or(f64::INFINITY);
            (a, due, capacity(a, tier, now_ms), used)
        })
        .collect();
    scored.sort_by(|(a, due_a, room_a, used_a), (b, due_b, room_b, used_b)| {
        let first = if turning {
            used_a.total_cmp(used_b)
        } else {
            std::cmp::Ordering::Equal
        };
        billing_rank(a.billing)
            .cmp(&billing_rank(b.billing))
            .then(reading_rank(a).cmp(&reading_rank(b)))
            .then(first)
            .then_with(|| due_a.total_cmp(due_b))
            .then_with(|| room_b.total_cmp(room_a))
            .then_with(|| a.sessions.cmp(&b.sessions))
            .then_with(|| tiebreak(a).cmp(&tiebreak(b)))
    });
    scored.into_iter().map(|(a, ..)| a.name.clone()).collect()
}

/// The next moment the ranking can change with nothing else happening: a window
/// resetting on any account (it frees room or ends a deadline), a refresh token
/// expiring, a hand lock ending, or an account's room coming within `URGENT_WITHIN_MS` of
/// its latest start. Everything else that reorders accounts is an event the daemon is told
/// about (owner, 20 Dec: reset timers, not polling).
#[must_use]
pub fn next_event_ms(accounts: &[AccountState], demand: Demand, now_ms: f64) -> Option<f64> {
    let turning_ends = pool_latest_start(accounts, Tier::T2, demand, now_ms)
        .filter(|_| demand.duty.is_some())
        .map(|at| at - URGENT_WITHIN_MS);
    accounts
        .iter()
        .flat_map(|a| a.windows.iter().filter_map(|w| w.resets_at_ms))
        .chain(turning_ends)
        .chain(accounts.iter().filter_map(|a| a.refresh_expires_at_ms))
        .chain(
            accounts
                .iter()
                .filter_map(|a| a.locked.as_ref().and_then(|l| l.until_ms)),
        )
        .filter(|at| *at > now_ms)
        .min_by(f64::total_cmp)
}

#[cfg(test)]
#[path = "rank_tests.rs"]
mod rank_tests;
