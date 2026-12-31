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

const SIGNED_OUT: Facts<'_> = Facts {
    name: "work",
    is_signed_out: true,
    is_ended: false,
};

#[test]
fn an_account_that_nothing_lets_in_says_how_to_sign_in() {
    let how = crate::accounts::support::how_to_sign_in("work");
    let never = view(None, SIGNED_OUT, None, NOW);
    assert_eq!(
        never,
        json!({ "until": null, "why": how, "source": "auth" })
    );
    assert_eq!(
        SIGNED_OUT.sign_in(Some("me")),
        json!({ "why": "signedOut", "as": "me" })
    );
    let ended = Facts {
        is_ended: true,
        ..SIGNED_OUT
    };
    let why = format!("its login has ended; {how}");
    assert_eq!(view(None, ended, None, NOW)["why"], why);
    assert_eq!(ended.sign_in(None), json!({ "why": "expired", "as": null }));
}

#[test]
fn a_hand_lock_names_the_row_when_others_apply_and_a_sign_in_comes_before_a_sit_out() {
    let out = SitOut {
        until_ms: 1_900_000,
        why: "refused",
    };
    assert_eq!(
        view(None, Facts::default(), Some(out), NOW),
        json!({ "until": 1_900_000, "why": "refused", "source": "penalty" })
    );
    let both = view(Some(&manual(None)), SIGNED_OUT, Some(out), NOW);
    assert_eq!(both["source"], "manual");
    assert_eq!(view(None, SIGNED_OUT, Some(out), NOW)["source"], "auth");
}
