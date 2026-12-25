#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use serde_json::json;

use super::*;
use crate::sync::testkit::machine;

#[test]
fn the_default_login_is_never_served() {
    let reply = answer(
        r#"{"op":"read","service":"Claude Code-credentials","account":"u"}"#,
        "u",
    );
    assert_eq!(reply["ok"], false);
    assert!(
        reply["error"]
            .as_str()
            .unwrap()
            .contains("is not a cdeck item"),
        "{reply}"
    );
    for line in [
        r#"{"op":"write","service":"Claude Code-credentials","account":"u","value":"x"}"#,
        r#"{"op":"remove","service":"Claude Code-credentials"}"#,
        r#"{"op":"read","service":"other-app"}"#,
    ] {
        assert_eq!(answer(line, "u")["ok"], false, "{line}");
    }
}

#[test]
fn a_bad_request_is_answered_not_dropped() {
    assert_eq!(answer("not json", "u")["ok"], false);
    let reply = answer(r#"{"op":"burn","service":"cdeck-sync-vault"}"#, "u");
    assert_eq!(reply["error"], "no operation burn");
    let reply = answer(r#"{"op":"write","service":"cdeck-sync-vault"}"#, "u");
    assert_eq!(reply["error"], "a write needs a value");
}

#[test]
fn asking_is_for_ssh_sessions_only_and_never_inside_the_agent() {
    let plain = Env::from_pairs([("HOME", "/h")]);
    assert!(!usable(&plain));
    // Only macOS asks the agent: elsewhere an SSH session reaches the store itself.
    let on_mac = cfg!(target_os = "macos");
    assert_eq!(
        usable(&Env::from_pairs([(
            "SSH_CONNECTION",
            "1.2.3.4 1 5.6.7.8 22"
        )])),
        on_mac
    );
    assert_eq!(
        usable(&Env::from_pairs([("SSH_TTY", "/dev/ttys001")])),
        on_mac
    );
    assert!(!usable(&Env::from_pairs([
        ("SSH_TTY", "/dev/ttys001"),
        (AGENT_FLAG, "1")
    ])));
    let m = machine();
    let error = ask(&m.home, &plain, "read", "cdeck-sync-vault", "u", None).unwrap_err();
    assert!(error.contains("does not ask the keys agent"), "{error}");
}

#[cfg(unix)]
#[test]
fn serves_over_a_private_socket_refuses_the_default_login_and_exits_idle() {
    let m = machine();
    let (home, env) = (m.home.clone(), m.env.clone());
    let server =
        std::thread::spawn(move || socket::serve(&home, &env, Duration::from_millis(1200)));
    let path = socket::socket_path(&m.home);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
    let reply = socket::exchange(
        &path,
        &json!({ "op": "read", "service": "Claude Code-credentials" }),
    )
    .unwrap();
    assert_eq!(reply["ok"], false);
    server.join().unwrap().unwrap();
    assert!(!path.exists(), "the socket goes with the agent");
}
