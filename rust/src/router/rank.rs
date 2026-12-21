//! Which account takes the next conversation of a class: the order that keeps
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
//! - a running weekly (or the class's own) budget: its reset, less the hours its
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
//! A window whose reset time has passed counts as reset at once. The simulations in
//! the tests measure the order against Node's (most room first) on the same demand.

use crate::router::machine::{AccountState, AccountWindow};

/// How much of an account one request of each class costs, relative to opus.
const CLASS_WEIGHTS: [(&str, f64); 4] = [
    ("fable", 2.0),
    ("opus", 1.0),
    ("sonnet", 0.2),
    ("haiku", 0.04),
];
/// A window at or past this is too full to send to.
pub const CEILING: f64 = 95.0;
const MS_PER_HOUR: f64 = 3_600_000.0;
const WINDOW_MS: f64 = 5.0 * MS_PER_HOUR;
/// How many full five-hour windows one weekly budget holds. Anthropic does not
/// publish it; observed readings (a window's and the week's percentages moving
/// together) put it near this, and the machine layer can refine it per account.
pub const WINDOWS_PER_WEEK: f64 = 8.0;

/// A window's state at `now`: its percentage, and its reset when it is running (a
/// reading with a reset time; an unopened window has none). A window past its reset
/// is empty and not running; a critical one binds as 99%.
fn live(window: &AccountWindow, now_ms: f64) -> (f64, Option<f64>) {
    match window.resets_at_ms {
        Some(at) if at <= now_ms => (0.0, None),
        resets => {
            let pct = if window.critical {
                window.pct.max(99.0)
            } else {
                window.pct
            };
            (pct, resets)
        }
    }
}

/// The windows that bind a class: the five-hour, the weekly, and the class's own.
fn binds(window: &AccountWindow, klass: &str) -> bool {
    window.name == "fiveHour" || window.name == "weekly" || window.name.eq_ignore_ascii_case(klass)
}

fn class_weight(klass: &str) -> f64 {
    CLASS_WEIGHTS
        .iter()
        .find(|(c, _)| *c == klass)
        .map_or(1.0, |(_, w)| *w)
}

/// Whether the account may be spent at all: a login that works, and no hand lock holding.
#[must_use]
pub fn usable(account: &AccountState, now_ms: f64) -> bool {
    !account.signed_out
        && !account.refresh_expired
        && !account.quarantined
        && !account.drifted
        && !account.locked.as_ref().is_some_and(|l| l.holds(now_ms))
}

/// The fullest window that binds this class, at `now`.
fn binding(account: &AccountState, klass: &str, now_ms: f64) -> f64 {
    account
        .windows
        .iter()
        .filter(|w| binds(w, klass))
        .map(|w| live(w, now_ms).0)
        .fold(0.0, f64::max)
}

/// Whether the account may take work of this class now.
#[must_use]
pub fn eligible(account: &AccountState, klass: &str, now_ms: f64) -> bool {
    usable(account, now_ms) && binding(account, klass, now_ms) < CEILING
}

/// Room left below the ceiling in requests of this class (a plan's weight scales it).
fn room(account: &AccountState, pct: f64, klass: &str) -> f64 {
    account.weight * (CEILING - pct).max(0.0) / 100.0 / class_weight(klass)
}

/// The latest moment this account can start being spent and still spend all of
/// its perishable room for this class; `None` when nothing of it is running.
/// The latest moment the account's perishable room for `klass` can start being spent
/// (`None`: nothing running, a reserve).
#[must_use]
pub fn deadline(account: &AccountState, klass: &str, now_ms: f64) -> Option<f64> {
    let windows: Vec<(&str, f64, Option<f64>)> = account
        .windows
        .iter()
        .filter(|w| binds(w, klass))
        .map(|w| {
            let (pct, resets) = live(w, now_ms);
            (w.name.as_str(), (CEILING - pct).max(0.0) / 100.0, resets)
        })
        .collect();
    let short = windows.iter().find(|(name, ..)| *name == "fiveHour");
    // A running five-hour window's room lapses at its reset.
    let lapse = short.and_then(|(_, room, resets)| resets.filter(|_| *room > 0.0));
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

/// Room left in the class's tightest window: the tie-break among accounts with nothing running.
fn capacity(account: &AccountState, klass: &str, now_ms: f64) -> f64 {
    room(account, binding(account, klass, now_ms), klass)
}

/// FNV-1a over the account uuid (or name): a stable last tie-break.
#[must_use]
pub fn tiebreak(account: &AccountState) -> u32 {
    let text = account.account_uuid.as_deref().unwrap_or(&account.name);
    text.encode_utf16().fold(2_166_136_261_u32, |hash, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(16_777_619)
    })
}

/// The accounts that may take work of this class, earliest deadline first; those
/// with nothing running after, most room first; then fewer live sessions, then the tie-break.
#[must_use]
pub fn rank(accounts: &[AccountState], klass: &str, now_ms: f64) -> Vec<String> {
    let mut scored: Vec<(&AccountState, f64, f64)> = accounts
        .iter()
        .filter(|a| eligible(a, klass, now_ms))
        .map(|a| {
            let due = deadline(a, klass, now_ms).unwrap_or(f64::INFINITY);
            (a, due, capacity(a, klass, now_ms))
        })
        .collect();
    scored.sort_by(|(a, due_a, room_a), (b, due_b, room_b)| {
        due_a
            .total_cmp(due_b)
            .then_with(|| room_b.total_cmp(room_a))
            .then_with(|| a.sessions.cmp(&b.sessions))
            .then_with(|| tiebreak(a).cmp(&tiebreak(b)))
    });
    scored.into_iter().map(|(a, ..)| a.name.clone()).collect()
}

/// The next moment the ranking can change with nothing else happening: a window
/// resetting on any account (it frees room or ends a deadline), a refresh token
/// expiring or a hand lock ending. Everything else that reorders accounts is an event the daemon is told
/// about (owner, 20 Dec: reset timers, not polling).
#[must_use]
pub fn next_event_ms(accounts: &[AccountState], now_ms: f64) -> Option<f64> {
    accounts
        .iter()
        .flat_map(|a| a.windows.iter().filter_map(|w| w.resets_at_ms))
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
