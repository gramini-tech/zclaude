//! Which account has the most room, and what is said when none does.

use crate::model::tiers::Tier;
use crate::providers::{Billing, Window, WindowSource};
use crate::router::machine::AccountState;

use super::*;
use crate::accounts::clock::Now;

fn window(name: &str, pct: f64, resets_at_ms: Option<f64>) -> Window {
    Window {
        name: name.to_owned(),
        pct,
        resets_at_ms,
        critical: false,
        status: None,
        binds: Vec::new(),
        source: WindowSource::Poll,
    }
}

fn state(name: &str, weight: f64, five: f64, weekly: f64) -> AccountState {
    AccountState {
        name: name.into(),
        provider: crate::providers::ProviderId::Anthropic,
        account_uuid: None,
        billing: Billing::Subscription { weight },
        overage: false,
        serves: None,
        signed_out: false,
        locked: None,
        is_ended: false,
        own: None,
        windows_per_week: None,
        burn: None,
        windows: vec![
            window("fiveHour", five, None),
            window("weekly", weekly, None),
        ],
        sessions: 0,
    }
}

#[test]
fn room_is_measured_in_work_not_percent() {
    let accounts = [
        state("small", 1.0, 3.0, 3.0),
        state("big", 5.0, 55.0, 55.0),
        state("spent", 20.0, 96.0, 10.0),
    ];
    let (target, reason) = pick(
        &accounts,
        Tier::T2,
        crate::router::rank::Demand::default(),
        Now { ms: 0 },
    );
    assert_eq!(target.as_deref(), Some("big"));
    assert_eq!(
        reason,
        "the most room left (55% of its tightest window used)"
    );
}

#[test]
fn when_every_account_is_spent_the_one_back_first_is_named() {
    let mut soon = state("soon", 1.0, 99.0, 10.0);
    soon.windows.first_mut().unwrap().resets_at_ms = Some(1_000.0);
    let mut later = state("later", 1.0, 99.0, 10.0);
    later.windows.first_mut().unwrap().resets_at_ms = Some(5_000.0);
    let (target, reason) = pick(
        &[soon, later],
        Tier::T3,
        crate::router::rank::Demand::default(),
        Now { ms: 500 },
    );
    assert_eq!(target.as_deref(), Some("soon"));
    assert_eq!(reason, "every account is spent; this one comes back first");
}

#[test]
fn a_signed_out_account_is_never_picked_and_nothing_is_refused() {
    let mut dead = state("dead", 5.0, 0.0, 0.0);
    dead.signed_out = true;
    let (target, reason) = pick(
        &[dead],
        Tier::T2,
        crate::router::rank::Demand::default(),
        Now { ms: 0 },
    );
    assert_eq!(target, None);
    assert_eq!(reason, "no account can take this work");
}

#[test]
fn a_lapsing_window_is_named_as_the_reason() {
    let mut lapsing = state("pro", 1.0, 50.0, 10.0);
    lapsing.windows[0] = window("fiveHour", 50.0, Some(3_600_000.0));
    let accounts = [state("ultra", 20.0, 0.0, 0.0), lapsing];
    let (target, reason) = pick(
        &accounts,
        Tier::T2,
        crate::router::rank::Demand::default(),
        Now { ms: 0 },
    );
    assert_eq!(
        target.as_deref(),
        Some("pro"),
        "its window's room lapses in an hour"
    );
    assert!(
        reason.starts_with("its room runs out first if unused (spend by ")
            && reason.ends_with("; 50% of its tightest window used)"),
        "{reason}"
    );
}

/// `auto` once read another field than this answers, and so never found an account.
#[test]
fn auto_is_the_account_that_the_ranking_names() {
    use crate::launch::auto::picked;
    let found = picked(&payload(Some("big"), "why", Tier::T2, &[]));
    assert_eq!(found, Ok(("big".to_owned(), "why".to_owned())));
    let nobody = "no account can take this work";
    let none = picked(&payload(None, nobody, Tier::T2, &[]));
    assert_eq!(none, Err(nobody.to_owned()));
}
