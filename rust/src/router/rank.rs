//! Which account takes the next conversation of a class: the order that keeps
//! the pool working longest (owner, 20 Dec 2026: "take into account where the
//! usage reset times so as to prolong available usage ... the goal of optimized
//! switching is to minimize downtime, if not completely eliminate it").
//!
//! Every window's unused room is perishable: at the window's reset it is gone
//! and the window starts again from empty. So an account is ranked by how
//! urgently its room must be spent before it is lost: the room it can still
//! spend in a window (a five-hour window's room is capped by the weekly room
//! behind it) divided by the hours until that window resets, the larger of the
//! two for its five-hour and weekly windows. The most urgent account is used
//! first, so:
//! - an open five-hour window with room left and a reset coming is spent before
//!   it lapses, and a weekly budget that resets soon before one that resets late;
//! - an account whose windows are not running has nothing to lose and waits as
//!   reserve, so windows open one after another and their resets are staggered:
//!   when one account reaches a limit, the next is fresh and the first is close
//!   to coming back. Ranking by most room (Node's order) spreads work evenly, opens
//!   every window at once and brings every account to its limit at once.
//!
//! A window whose reset time has passed counts as reset at once, before the next
//! usage reading arrives. The simulation in the tests measures stalled minutes
//! against Node's order on the same demand.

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
/// Hours below which a reset counts as now (no division by a vanishing interval).
const SOON_HOURS: f64 = 0.05;
const MS_PER_HOUR: f64 = 3_600_000.0;

/// A window's state at `now`: its percentage, and its reset when it is running.
/// A window past its reset is empty and not running; a critical one binds as 99%.
fn live(window: &AccountWindow, now_ms: f64) -> (f64, Option<f64>) {
    match window.resets_at_ms {
        Some(at) if at <= now_ms => (0.0, None),
        resets => {
            let pct = if window.critical {
                window.pct.max(99.0)
            } else {
                window.pct
            };
            (pct, resets.filter(|_| pct > 0.0))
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

fn usable(account: &AccountState) -> bool {
    !account.signed_out && !account.refresh_expired && !account.quarantined && !account.drifted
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
    usable(account) && binding(account, klass, now_ms) < CEILING
}

/// Room left below the ceiling in requests of this class (a plan's weight scales it).
fn room(account: &AccountState, pct: f64, klass: &str) -> f64 {
    account.weight * (CEILING - pct).max(0.0) / 100.0 / class_weight(klass)
}

/// How much of this account's room is lost per hour if it is not used: for each
/// running window, the room it could still spend there over the hours to its
/// reset; the larger of the five-hour and the long (weekly, the class's own) figure.
fn urgency(account: &AccountState, klass: &str, now_ms: f64) -> f64 {
    let windows: Vec<(&str, f64, Option<f64>)> = account
        .windows
        .iter()
        .filter(|w| binds(w, klass))
        .map(|w| {
            let (pct, resets) = live(w, now_ms);
            (w.name.as_str(), room(account, pct, klass), resets)
        })
        .collect();
    let long = windows
        .iter()
        .filter(|(name, ..)| *name != "fiveHour")
        .min_by(|a, b| a.1.total_cmp(&b.1));
    let long_room = long.map_or(f64::INFINITY, |l| l.1);
    let per_hour = |spendable: f64, resets: Option<f64>| {
        resets.map_or(0.0, |at| {
            spendable / ((at - now_ms) / MS_PER_HOUR).max(SOON_HOURS)
        })
    };
    let short = windows
        .iter()
        .find(|(name, ..)| *name == "fiveHour")
        .map_or(0.0, |(_, short_room, resets)| {
            per_hour(short_room.min(long_room), *resets)
        });
    let weekly = long.map_or(0.0, |(_, long_room, resets)| per_hour(*long_room, *resets));
    short.max(weekly)
}

/// Room left in the class's tightest window: the tie-break among accounts with nothing running.
fn capacity(account: &AccountState, klass: &str, now_ms: f64) -> f64 {
    room(account, binding(account, klass, now_ms), klass)
}

/// FNV-1a over the account uuid (or name): a stable last tie-break.
fn tiebreak(account: &AccountState) -> u32 {
    let text = account.account_uuid.as_deref().unwrap_or(&account.name);
    text.encode_utf16().fold(2_166_136_261_u32, |hash, unit| {
        (hash ^ u32::from(unit)).wrapping_mul(16_777_619)
    })
}

/// The accounts that may take work of this class, most urgent first; among those
/// with nothing running, most room first; then fewer live sessions, then the tie-break.
#[must_use]
pub fn rank(accounts: &[AccountState], klass: &str, now_ms: f64) -> Vec<String> {
    let mut scored: Vec<(&AccountState, f64, f64)> = accounts
        .iter()
        .filter(|a| eligible(a, klass, now_ms))
        .map(|a| (a, urgency(a, klass, now_ms), capacity(a, klass, now_ms)))
        .collect();
    scored.sort_by(|(a, urgent_a, room_a), (b, urgent_b, room_b)| {
        urgent_b
            .total_cmp(urgent_a)
            .then_with(|| room_b.total_cmp(room_a))
            .then_with(|| a.sessions.cmp(&b.sessions))
            .then_with(|| tiebreak(a).cmp(&tiebreak(b)))
    });
    scored.into_iter().map(|(a, ..)| a.name.clone()).collect()
}

#[cfg(test)]
#[path = "rank_tests.rs"]
mod rank_tests;
