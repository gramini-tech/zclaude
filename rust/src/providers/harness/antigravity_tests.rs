use std::path::PathBuf;

use super::*;
use crate::providers::harness::acp::AcpModel;

fn login(root: &str) -> HarnessLogin {
    HarnessLogin {
        profile: "g1".to_owned(),
        machine: "mbp".to_owned(),
        root: PathBuf::from(root),
        account_label: None,
        plan: None,
        windows: vec![],
    }
}

fn agy() -> Antigravity {
    Antigravity::new(Tiers::built_in())
}

/// SYNTHETIC and UNVERIFIED: constructed from the shape public docs and issues describe
/// (a plan, and windows with a used percentage and a reset), not captured from a real `agy`.
/// The first real `agy usage --json` replaces it and the parser is checked against that.
const SYNTHETIC_USAGE: &str = r#"{
  "plan": "Google AI Pro",
  "windows": [
    { "name": "5-hour", "used_percent": 42.5, "resets_at": "2026-12-21T15:00:00Z" },
    { "name": "Weekly", "used_percent": 10, "resets_in_seconds": 3600, "status": "allowed" },
    { "name": "daily images", "used_percent": 100, "status": "exhausted" },
    { "name": "no percentage here" }
  ]
}"#;

#[test]
fn the_command_serves_acp_per_session_in_the_logins_own_environment() {
    let c = agy().command(&login("/p/g1"), Path::new("/work/repo"));
    assert_eq!(c.program, "agy");
    assert_eq!(
        c.args,
        ["acp", "--process-per-session", "--add-dir", "/work/repo"]
    );
    assert_eq!(
        c.env,
        vec![(CONFIG_ROOT_ENV.to_owned(), "/p/g1".to_owned())]
    );
    assert_eq!(c.over_ssh, None);
    assert_eq!(
        CONFIG_ROOT_ENV, "HOME",
        "until the isolation proof says otherwise"
    );
}

#[test]
fn the_sandbox_is_added_only_when_available_and_permissions_are_never_skipped() {
    let plain = agy().command(&login("/p"), Path::new("/w"));
    assert!(!plain.args.contains(&"--sandbox".to_owned()));
    let boxed = agy()
        .with_sandbox(true)
        .command(&login("/p"), Path::new("/w"));
    assert_eq!(boxed.args.last().map(String::as_str), Some("--sandbox"));
    for c in [plain, boxed, agy().sign_in(Path::new("/p"))] {
        assert!(
            !c.args.iter().any(|a| a.contains("dangerously")),
            "{:?}",
            c.args
        );
    }
}

#[test]
fn sign_in_is_agy_s_own_terminal_login_in_the_logins_environment() {
    let c = agy().sign_in(Path::new("/p/g1"));
    assert_eq!(c.args, ["acp", "--login"]);
    assert_eq!(c.env, vec![("HOME".to_owned(), "/p/g1".to_owned())]);
}

#[test]
fn isolation_names_the_one_constant() {
    assert_eq!(
        agy().isolation(),
        Isolation::PerDir {
            env: CONFIG_ROOT_ENV
        }
    );
    assert!(agy().enabled());
}

#[test]
fn usage_is_parsed_from_the_synthetic_fixture() {
    let now = 1_000_000.0;
    let windows = parse_usage(SYNTHETIC_USAGE, now).unwrap();
    let names: Vec<&str> = windows.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(
        names,
        ["fiveHour", "weekly", "daily"],
        "an entry with no percentage is skipped"
    );
    assert!((windows[0].pct - 42.5).abs() < f64::EPSILON);
    assert_eq!(windows[0].resets_at_ms, Some(1_797_865_200_000.0));
    assert_eq!(windows[1].resets_at_ms, Some(now + 3_600_000.0));
    assert_eq!(windows[1].status, Some(WindowStatus::Allowed));
    assert_eq!(windows[2].status, Some(WindowStatus::Rejected));
    assert!(windows[2].critical);
    assert!(
        windows
            .iter()
            .all(|w| w.source == WindowSource::Poll && w.binds.is_empty())
    );
}

#[test]
fn usage_output_that_holds_no_window_is_an_error_not_an_empty_account() {
    assert!(parse_usage("not json", 0.0).is_err());
    assert!(parse_usage(r#"{"plan":"x"}"#, 0.0).is_err());
    assert!(parse_usage(r#"{"windows":[{"name":"weekly"}]}"#, 0.0).is_err());
    let bare = parse_usage(r#"[{"name":"weekly","percentage":3}]"#, 0.0).unwrap();
    assert_eq!(bare[0].name, "weekly");
}

#[cfg(unix)]
#[test]
fn usage_runs_the_binary_with_the_login_s_environment() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fake-agy");
    std::fs::write(
        &script,
        "#!/bin/sh\n[ \"$1 $2\" = \"usage --json\" ] || exit 9\n\
         printf '{\"windows\":[{\"name\":\"%s\",\"used_percent\":7}]}' \"$HOME\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let harness = agy().with_program(&script.to_string_lossy());
    let windows = harness.usage(&login("/p/g1")).unwrap();
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].name, "/p/g1", "the child saw the login's root");
    let failing = agy().with_program("/nonexistent/agy");
    assert!(failing.usage(&login("/p")).is_err());
}

#[test]
fn models_are_tiered_by_the_table_and_picked_by_tier() {
    let models = vec![
        AcpModel {
            id: "gemini-4-neon".to_owned(),
            name: Some("Neon".to_owned()),
        },
        AcpModel {
            id: "gemini-4-hydrogen".to_owned(),
            name: None,
        },
        AcpModel {
            id: "mystery-1".to_owned(),
            name: None,
        },
    ];
    let entries = crate::providers::harness::catalogue(&Tiers::built_in(), &models);
    assert_eq!(entries[0].tier, Some(Tier::T2));
    assert_eq!(entries[1].tier, Some(Tier::T3));
    assert_eq!(
        entries[2].tier, None,
        "an unknown model is offered to nothing"
    );
    assert_eq!(entries[0].label.as_deref(), Some("Neon"));
    assert_eq!(
        agy().model_for(&models, Tier::T2).as_deref(),
        Some("gemini-4-neon")
    );
    assert_eq!(agy().model_for(&models, Tier::T1), None);
}

#[test]
fn the_reference_harnesses_are_off_and_isolate_by_their_own_variables() {
    use crate::providers::harness::{codex::Codex, grok_build::GrokBuild};
    let grok = GrokBuild::new(Tiers::built_in());
    let codex = Codex::new(Tiers::built_in());
    assert!(!grok.enabled() && !codex.enabled());
    let g = grok.command(&login("/p/x"), Path::new("/w"));
    assert_eq!(g.program, "grok");
    assert_eq!(g.args, ["agent", "stdio"]);
    assert_eq!(g.env, vec![("GROK_HOME".to_owned(), "/p/x".to_owned())]);
    let c = codex.command(&login("/p/x"), Path::new("/w"));
    assert_eq!(c.env, vec![("CODEX_HOME".to_owned(), "/p/x".to_owned())]);
    assert_eq!(grok.id().as_str(), "grok-build");
    assert!(grok.usage(&login("/p")).is_err() && codex.usage(&login("/p")).is_err());
}
