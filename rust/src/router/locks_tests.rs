//! The `locked` field: each source, and which one names the row when several apply.

use super::*;
use serde_json::json;

const NOW: f64 = 1_000_000.0;

fn manual(until: Option<f64>) -> Hold {
    Hold {
        until_ms: until,
        why: Some("claude desktop".into()),
    }
}

#[test]
fn nothing_keeping_an_account_out_is_null() {
    assert_eq!(view(None, Facts::default(), None, NOW), Value::Null);
}

#[test]
fn a_hand_lock_carries_its_end_and_its_reason() {
    let locked = view(
        Some(&manual(Some(NOW + 5_000.0))),
        Facts::default(),
        None,
        NOW,
    );
    assert_eq!(
        locked,
        json!({ "until": 1_005_000, "why": "claude desktop", "source": "manual" })
    );
    let open = view(Some(&manual(None)), Facts::default(), None, NOW);
    assert_eq!(open["until"], Value::Null);
}

#[test]
fn a_lock_that_has_ended_is_not_a_lock() {
    let ended = manual(Some(NOW - 1.0));
    assert_eq!(view(Some(&ended), Facts::default(), None, NOW), Value::Null);
}

#[test]
fn each_login_problem_is_the_auth_source() {
    for (facts, why) in [
        (
            Facts {
                signed_out: true,
                ..Facts::default()
            },
            "signed out",
        ),
        (
            Facts {
                refresh_expired: true,
                ..Facts::default()
            },
            "the login has expired",
        ),
        (
            Facts {
                access_expired: true,
                ..Facts::default()
            },
            "the access token has expired",
        ),
        (
            Facts {
                drifted: true,
                ..Facts::default()
            },
            "signed in to the wrong account",
        ),
    ] {
        assert_eq!(
            view(None, facts, None, NOW),
            json!({ "until": null, "why": why, "source": "auth" })
        );
    }
}

#[test]
fn a_quarantine_and_a_sit_out_are_their_own_sources() {
    let quarantined = Facts {
        quarantined: true,
        ..Facts::default()
    };
    assert_eq!(view(None, quarantined, None, NOW)["source"], "quarantine");
    let out = SitOut {
        until_ms: 1_900_000,
        why: "rate limited",
    };
    assert_eq!(
        view(None, Facts::default(), Some(out), NOW),
        json!({ "until": 1_900_000, "why": "rate limited", "source": "penalty" })
    );
}

#[test]
fn the_hand_lock_names_the_row_when_others_apply_and_auth_comes_before_a_sit_out() {
    let broken = Facts {
        signed_out: true,
        quarantined: true,
        ..Facts::default()
    };
    let out = SitOut {
        until_ms: 1_900_000,
        why: "refused",
    };
    assert_eq!(
        view(Some(&manual(None)), broken, Some(out), NOW)["source"],
        "manual"
    );
    assert_eq!(view(None, broken, Some(out), NOW)["source"], "auth");
    let only_quarantine = Facts {
        quarantined: true,
        ..Facts::default()
    };
    assert_eq!(
        view(None, only_quarantine, Some(out), NOW)["source"],
        "quarantine"
    );
}
