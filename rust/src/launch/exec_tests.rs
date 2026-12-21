//! `exec` as the shims use it: which account a claude gets, and what happens
//! when the account named does not exist or the environment already chose.

use super::*;
use crate::launch::env_of;
use crate::launch::test_support::{World, login, registry, seen, world};

fn run_in(w: &World, vars: &Vars, cwd: &Path, args: &[&str]) -> (Outcome, bool) {
    let mut base = vars.clone();
    base.insert("ZCLAUDE_EXEC_DEPTH".into(), "1".into());
    let env = env_of(vars);
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let exec = Exec {
        home: &w.home,
        env: &env,
        vars,
        base: &base,
        cwd,
        bin: &w.claude,
        args: &args,
        forward_signals: false,
        wrapper: false,
        host: false,
    };
    let spawned = std::cell::Cell::new(false);
    let outcome = exec_on_account(&exec, || spawned.set(true));
    (outcome, spawned.get())
}

fn run(w: &World, vars: &Vars, args: &[&str]) -> (Outcome, bool) {
    run_in(w, vars, w.dir.path(), args)
}

fn accounts(w: &World, text: &str) {
    std::fs::create_dir_all(w.home.root()).unwrap();
    std::fs::write(w.home.root().join("accounts.json"), text).unwrap();
}

#[test]
fn a_config_dir_the_environment_already_names_is_left_exactly_as_it_is() {
    let w = world();
    accounts(&w, r#"{"active":"work"}"#);
    let mut vars = w.vars.clone();
    vars.insert("CLAUDE_CONFIG_DIR".into(), "/somewhere/else".into());
    let (outcome, spawned) = run(&w, &vars, &["-p", "x"]);
    assert_eq!(outcome.unwrap(), 0);
    assert!(spawned);
    let s = seen(&w);
    assert_eq!(
        s.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some("/somewhere/else")
    );
    assert_eq!(
        s.env.get("ANTHROPIC_PROFILE").map(String::as_str),
        Some("hijack"),
        "not even the hijack keys are touched"
    );
    assert_eq!(
        s.env.get("ZCLAUDE_EXEC_DEPTH").map(String::as_str),
        Some("1")
    );
    assert_eq!(crate::model::sessions::read_sessions(&w.home), vec![]);
}

#[test]
fn the_active_account_chooses_the_profile() {
    let w = world();
    registry(&w, &[login(&w, "work", "anthropic")]);
    accounts(&w, r#"{"active":"work"}"#);
    assert_eq!(run(&w, &w.vars, &["--resume"]).0.unwrap(), 0);
    let work = w.home.root().join("profiles/work/home");
    assert_eq!(
        seen(&w).env.get("CLAUDE_CONFIG_DIR"),
        Some(&work.display().to_string())
    );
    assert_eq!(seen(&w).argv, ["--resume"]);
}

#[test]
fn a_pin_beats_the_active_account() {
    let w = world();
    registry(
        &w,
        &[
            login(&w, "work", "anthropic"),
            login(&w, "home", "anthropic"),
        ],
    );
    let folder = w.dir.path().join("pinned");
    std::fs::create_dir_all(&folder).unwrap();
    accounts(
        &w,
        &format!(
            "{{\"active\":\"work\",\"pins\":{{\"{}\":\"home\"}}}}",
            folder.display()
        ),
    );
    run_in(&w, &w.vars, &folder, &[]).0.unwrap();
    let home = w.home.root().join("profiles/home/home");
    assert_eq!(
        seen(&w).env.get("CLAUDE_CONFIG_DIR"),
        Some(&home.display().to_string())
    );
}

#[test]
fn an_account_that_no_longer_exists_starts_the_default_login() {
    let w = world();
    accounts(&w, r#"{"active":"deleted"}"#);
    let (outcome, spawned) = run(&w, &w.vars, &[]);
    assert_eq!(outcome.unwrap(), 0);
    assert!(spawned);
    assert!(!seen(&w).env.contains_key("CLAUDE_CONFIG_DIR"));
}

#[test]
fn a_local_model_server_as_the_active_account_falls_back_too() {
    let w = world();
    let local = "\"ml\":{\"name\":\"ml\",\"provider\":\"vllm\",\"dir\":null,\"share\":{\"config\":false,\"history\":false},\"url\":\"http://ml:8003\",\"network\":\"vpn\",\"model\":{\"id\":\"q\",\"contextWindow\":1000,\"tools\":true},\"equivalent\":\"haiku\",\"account\":null}".to_owned();
    registry(&w, &[local]);
    accounts(&w, r#"{"active":"ml"}"#);
    assert_eq!(run(&w, &w.vars, &[]).0.unwrap(), 0);
    assert!(!seen(&w).env.contains_key("CLAUDE_CONFIG_DIR"));
}

#[test]
fn a_launch_that_fails_before_claude_starts_reports_that_nothing_was_spawned() {
    let w = world();
    registry(&w, &[login(&w, "glm", "zai")]);
    accounts(&w, r#"{"active":"glm"}"#);
    let mut vars = w.vars.clone();
    vars.insert("ZCLAUDE_NO_KEYCHAIN".into(), "1".into());
    let (outcome, spawned) = run(&w, &vars, &[]);
    assert!(outcome.is_err(), "a Z.ai profile with no key cannot start");
    assert!(
        !spawned,
        "so cmd_exec starts claude as the environment has it"
    );
}
