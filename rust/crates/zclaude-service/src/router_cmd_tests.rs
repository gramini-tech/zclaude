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
