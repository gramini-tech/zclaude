//! The Keychain runner: what it writes, what it refuses to, and how it checks its own work.

use std::sync::Mutex;

use crate::model::credentials::Ran;

use crate::accounts::keychain;
use crate::accounts::test_support::Scripted;

fn ok() -> Ran {
    Ran {
        code: 0,
        stdout: String::new(),
        stderr: String::new(),
    }
}

fn secret(text: &str) -> Ran {
    Ran {
        code: 0,
        stdout: format!("{text}\n"),
        stderr: String::new(),
    }
}

fn missing() -> Ran {
    Ran {
        code: 44,
        stdout: String::new(),
        stderr: String::new(),
    }
}

fn scripted(runs: Vec<Ran>) -> Scripted {
    let mut answers = runs;
    answers.reverse();
    Scripted {
        answers: Mutex::new(answers),
        asked: Mutex::new(Vec::new()),
    }
}

const PROFILE_ITEM: &str = "Claude Code-credentials-0123abcd";

#[test]
fn a_write_is_believed_only_when_it_reads_back_as_written() {
    let good = scripted(vec![ok(), secret("s3cret")]);
    keychain::write_item(&good, PROFILE_ITEM, "vipinr", "s3cret").unwrap();
    assert_eq!(good.asked.lock().unwrap().len(), 2);
    assert_eq!(good.asked.lock().unwrap().first().unwrap().0, ["-i"]);
    assert!(good.asked.lock().unwrap().first().unwrap().1.as_deref().unwrap().starts_with("add-generic-password -U -a \"vipinr\" -s \"Claude Code-credentials-0123abcd\" -X 733363726574\n"));

    let bad = scripted(vec![ok(), secret("truncat")]);
    let error = keychain::write_item(&bad, PROFILE_ITEM, "vipinr", "s3cret").unwrap_err();
    assert!(error.contains("did not read back as written"), "{error}");
}

#[test]
fn only_zclaude_s_own_items_are_ever_written_or_removed() {
    let kc = scripted(vec![]);
    for service in ["Claude Code-credentials", "login.keychain", "zclaude evil"] {
        assert!(
            keychain::write_item(&kc, service, "a", "s").is_err(),
            "{service}"
        );
        assert!(
            keychain::remove_item(&kc, service, "a").is_err(),
            "{service}"
        );
    }
    assert!(
        kc.asked.lock().unwrap().is_empty(),
        "nothing reached `security`"
    );
    assert!(
        keychain::is_own_item(PROFILE_ITEM)
            && keychain::is_own_item("zclaude")
            && keychain::is_own_item("zclaude-shadow-0a1b2c3d")
    );
    assert!(
        !keychain::is_own_item("Claude Code-credentials-0123abcZ")
            && !keychain::is_own_item("Claude Code-credentials-0123abcde")
    );
}

#[test]
fn a_failed_command_inside_a_successful_security_script_is_a_failure() {
    let kc = scripted(vec![Ran {
        code: 0,
        stdout: String::new(),
        stderr: "security: SecKeychainAddGenericPassword <...>: error\n".into(),
    }]);
    let error = keychain::write_item(&kc, "zclaude", "zai:x", "k").unwrap_err();
    assert!(
        error.contains("Could not write the zclaude item"),
        "{error}"
    );
}

#[test]
fn a_long_secret_goes_in_argv_rather_than_a_truncated_stdin_line() {
    let long = "x".repeat(4_200);
    let kc = scripted(vec![ok(), secret(&long)]);
    keychain::write_item(&kc, PROFILE_ITEM, "vipinr", &long).unwrap();
    let asked = kc.asked.lock().unwrap();
    let (args, stdin) = asked.first().unwrap();
    assert!(stdin.is_none());
    assert_eq!(args.first().unwrap(), "add-generic-password");
    assert_eq!(args.last().unwrap().len(), 8_400, "the hex of 4,200 bytes");
}

#[test]
fn forgetting_a_credential_removes_every_copy_and_never_fails_on_a_missing_one() {
    let scratch = crate::accounts::test_support::Scratch::new();
    let env = crate::model::env::Env::from_pairs([("USER", "vipinr")]);
    let kc = scripted(vec![ok(), ok(), missing()]);
    assert!(crate::accounts::probe::forget_credential(
        "/x/home", &env, &kc
    ));
    assert_eq!(
        kc.asked.lock().unwrap().len(),
        3,
        "two copies removed, then no more"
    );
    let none = scripted(vec![missing()]);
    assert!(!crate::accounts::probe::forget_credential(
        "/x/home", &env, &none
    ));
    // Off the Keychain (a scratch home), nothing is asked at all.
    let off = scripted(vec![]);
    assert!(!crate::accounts::probe::forget_credential(
        "/x/home",
        &scratch.env,
        &off
    ));
    assert!(off.asked.lock().unwrap().is_empty());
}
