//! Tests of `router_cmd`.

use super::*;

#[test]
fn ages_read_short() {
    assert_eq!(ago(1_000, 31_000), "30 s ago");
    assert_eq!(ago(0, 180_000), "3 min ago");
}

#[test]
fn serving_lines_say_where_a_session_was_moved() {
    let serving = json!({"windowMs": 300_000, "accounts": [{"session": "play", "account": "work", "klass": "opus", "at": 90_000}], "models": [], });
    assert_eq!(
        serving_lines(&serving, 100_000),
        ["play's sessions on work (moved off play), opus 10 s ago"]
    );
    assert!(
        serving_lines(&json!({"windowMs": 300_000}), 0)[0]
            .contains("nothing answered in the last 5 min")
    );
}

#[test]
fn an_unknown_subcommand_lists_the_known_ones() {
    let env = Env::from_pairs([("ZCLAUDE_HOME", "/nonexistent-zc")]);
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
fn the_live_order_groups_classes_and_names_each_deadline() {
    let now = 1_000_000_000_000;
    let soon = now + 3_600_000;
    let ranking = json!({
        "classes": {
            "fable": [{ "name": "pro", "deadline": soon }, { "name": "ultra", "deadline": null }],
            "opus": [{ "name": "pro", "deadline": soon }, { "name": "ultra", "deadline": null }],
            "sonnet": [{ "name": "ultra", "deadline": null }],
            "haiku": [],
        },
        "sittingOut": [{ "name": "pro", "klass": "fable", "until": soon, "why": "quota" }],
        "nextEvent": soon,
    });
    let lines = ranking_lines(&ranking, now);
    let at = crate::model::time::local_clock(soon, now);
    assert_eq!(
        lines,
        vec![
            format!("fable, opus → pro (spend by {at}) then ultra"),
            "sonnet → ultra".to_owned(),
            "haiku → no account has room".to_owned(),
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
