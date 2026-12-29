//! Tests of `router_cmd`.

use super::*;

#[test]
fn ages_read_short() {
    assert_eq!(ago(1_000, 31_000), "30 s ago");
    assert_eq!(ago(0, 180_000), "3 min ago");
}

#[test]
fn serving_lines_say_where_a_session_was_moved() {
    let serving = json!({"windowMs": 300_000, "accounts": [{"session": "play", "account": "work", "tier": "T2", "at": 90_000}], "models": [], });
    assert_eq!(
        serving_lines(&serving, 100_000),
        ["play's sessions on work (moved off play), T2 10 s ago"]
    );
    assert!(
        serving_lines(&json!({"windowMs": 300_000}), 0)[0]
            .contains("nothing answered in the last 5 min")
    );
}

#[test]
fn an_unknown_subcommand_lists_the_known_ones() {
    let env = Env::from_pairs([("CDECK_HOME", "/nonexistent-zc")]);
    let parsed = Parsed {
        command: "router".into(),
        args: vec!["bogus".into()],
        ..Parsed::default()
    };
    let error = run(&parsed, &env).unwrap_err();
    assert_eq!(error.code, cli::exit::USAGE);
    assert!(error.hint.unwrap().contains("status, on, off"));
}

#[test]
fn the_live_order_groups_tiers_and_names_each_deadline() {
    let now = 1_000_000_000_000;
    let soon = now + 3_600_000;
    let ranking = json!({
        "tiers": {
            "T1": [{ "name": "pro", "deadline": soon }, { "name": "ultra", "deadline": null }],
            "T2": [{ "name": "pro", "deadline": soon }, { "name": "ultra", "deadline": null }],
            "T3": [{ "name": "ultra", "deadline": null, "paid": "plan" }, { "name": "key", "deadline": null, "paid": "tokens" }],
            "T4": [],
            "T5": [],
        },
        "sittingOut": [{ "name": "pro", "tier": "T1", "until": soon, "why": "quota" }],
        "nextEvent": soon,
    });
    let lines = ranking_lines(&ranking, now);
    let at = crate::model::time::local_clock(soon, now);
    assert_eq!(
        lines,
        vec![
            format!("rank T1, T2 → pro (spend by {at}) then ultra"),
            "rank T3 → ultra then key (paid per token)".to_owned(),
            "rank T4, T5 → no account has room".to_owned(),
            format!("pro sits out until {at} (quota)"),
            format!("re-ranks at {at} (a reset, an expiry or a penalty's end)"),
        ]
    );
    assert_eq!(at.len(), 5, "within a day: the time alone");
    assert_eq!(
        crate::model::time::local_clock(now + 3 * 86_400_000, now).len(),
        9,
        "further out: the day too"
    );
}
