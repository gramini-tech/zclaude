use std::cell::RefCell;

use serde_json::json;

use super::*;

/// A vault that shows its requests from the `after`th look on, and notes what is done to it.
struct Fake {
    request: Value,
    after: u32,
    answer: &'static str,
    looks: RefCell<u32>,
    did: RefCell<Vec<String>>,
}

fn vault(code: &str, after: u32, answer: &'static str) -> Fake {
    Fake {
        request: json!({ "machine": "m2", "label": "mini", "code": code, "requestId": "r1" }),
        after,
        answer,
        looks: RefCell::new(0),
        did: RefCell::default(),
    }
}

impl Vault for Fake {
    fn requests(&self) -> Result<Vec<Value>, CliError> {
        *self.looks.borrow_mut() += 1;
        let mut seen = vec![json!({ "machine": "other", "code": "123456", "requestId": "r0" })];
        if *self.looks.borrow() > self.after {
            seen.push(self.request.clone());
        }
        Ok(seen)
    }

    fn grant(&self, machine: &str, request: &str) -> Result<String, CliError> {
        self.did
            .borrow_mut()
            .push(format!("grant {machine} {request}"));
        Ok(self.answer.to_owned())
    }

    fn refuse(&self, machine: &str) -> Result<bool, CliError> {
        self.did.borrow_mut().push(format!("refuse {machine}"));
        Ok(true)
    }
}

const JOINING: &str =
    r#"{"event":"join","code":"123456","machine":"m2","label":"mini","passphrase":true}"#;

fn joining() -> Value {
    serde_json::from_str(JOINING).unwrap()
}

#[test]
fn a_request_with_the_code_said_over_ssh_is_approved_as_soon_as_it_shows() {
    let slept = RefCell::new(0);
    let vault = vault("123456", 2, "granted");
    let_in(&joining(), &vault, &|_| *slept.borrow_mut() += 1).unwrap();
    assert_eq!(*slept.borrow(), 2);
    assert_eq!(*vault.did.borrow(), ["grant m2 r1"]);
}

#[test]
fn a_request_with_another_code_is_refused_and_never_approved() {
    let vault = vault("654321", 0, "granted");
    let error = let_in(&joining(), &vault, &|_| {}).unwrap_err();
    assert!(error.to_string().contains("mini's code"), "{error}");
    assert_eq!(*vault.did.borrow(), ["refuse m2"]);
}

#[test]
fn a_request_that_never_shows_or_cannot_be_approved_ends_the_join() {
    let never = vault("123456", u32::MAX, "granted");
    let error = let_in(&joining(), &never, &|_| {}).unwrap_err();
    assert!(error.to_string().contains("never reached"), "{error}");
    assert_eq!(*never.looks.borrow(), LOOKS);
    let late = vault("123456", 0, "expired");
    let error = let_in(&joining(), &late, &|_| {}).unwrap_err();
    assert!(error.to_string().contains("expired"), "{error}");
}

/// Follow what the other machine says, one line each; the pages opened and the outcome.
fn followed(vault: &Fake, lines: &[&str]) -> (Vec<String>, Result<Option<Value>, CliError>) {
    let opened = RefCell::new(Vec::new());
    let end = follow(
        lines.iter().map(|l| Ok((*l).to_owned())),
        "mini",
        "me@example.com",
        &|url| opened.borrow_mut().push(url.to_owned()),
        vault,
    );
    (opened.into_inner(), end)
}

const OPEN: &str = r#"{"event":"open","url":"https://accounts.example.com/auth?a=1&b=2"}"#;

#[test]
fn the_steps_of_a_join_lead_to_the_machine_that_joined() {
    let vault = vault("123456", 0, "granted");
    let (opened, end) = followed(
        &vault,
        &[
            "Welcome to mini",
            OPEN,
            r#"{"event":"signed-in","email":"Me@Example.com"}"#,
            JOINING,
            r#"{"event":"done","how":"approved","machine":"m2","label":"mini"}"#,
        ],
    );
    assert_eq!(opened, ["https://accounts.example.com/auth?a=1&b=2"]);
    assert_eq!(text(&end.unwrap().unwrap(), "machine"), Some("m2"));
    assert_eq!(*vault.did.borrow(), ["grant m2 r1"]);
}

#[test]
fn another_google_account_or_one_without_a_vault_ends_the_join_before_any_approval() {
    for (line, says) in [
        (
            r#"{"event":"signed-in","email":"them@example.com"}"#,
            "them@example.com",
        ),
        (
            r#"{"event":"passphrase","kind":"new","min":12}"#,
            "holds no vault",
        ),
    ] {
        let vault = vault("123456", 0, "granted");
        let (_, end) = followed(&vault, &[OPEN, line, JOINING]);
        let error = end.unwrap_err();
        assert!(error.to_string().contains(says), "{error}");
        assert!(vault.did.borrow().is_empty());
    }
}

#[test]
fn only_a_web_page_is_opened_for_the_other_machine() {
    for url in [
        "file:///etc/passwd",
        "calculator:",
        "http://example.com",
        "-a",
        "",
    ] {
        let line = json!({ "event": "open", "url": url }).to_string();
        let (opened, end) = followed(&vault("1", 0, "granted"), &[&line]);
        assert!(opened.is_empty() && end.is_err(), "{url}");
    }
}

#[test]
fn a_machine_that_syncs_already_is_not_joined_again() {
    let status =
        |on: bool, email: &str| json!({ "enabled": on, "email": email, "machine": { "id": "m2" } });
    let ask = |status: &Value, me: &str| already_in(status, "mini", me, "me@example.com");
    assert_eq!(ask(&status(false, ""), "m1").unwrap(), None);
    assert_eq!(
        ask(&status(true, "me@example.com"), "m1")
            .unwrap()
            .as_deref(),
        Some("m2")
    );
    let other = ask(&status(true, "them@example.com"), "m1").unwrap_err();
    assert!(other.to_string().contains("them@example.com"), "{other}");
    let itself = ask(&status(false, ""), "m2").unwrap_err();
    assert!(itself.to_string().contains("this machine"), "{itself}");
}

#[test]
fn a_host_that_reads_as_an_option_never_reaches_ssh() {
    let m = crate::sync::testkit::machine();
    for names in [
        vec![],
        vec!["-oProxyCommand=x".to_owned()],
        vec![String::new()],
    ] {
        let error = command(&m.home, &m.env, &names, true).unwrap_err();
        assert_eq!(error.code, exit::USAGE);
    }
}

/// A stand-in for `ssh`: a script that notes its arguments and plays the other machine.
#[cfg(unix)]
mod over_ssh {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    use super::*;

    fn script(dir: &Path, body: &str) -> String {
        let at = dir.join("ssh");
        std::fs::write(
            &at,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"{}\"\nfor last; do :; done\n{body}\n",
                dir.join("args").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
        at.to_str().unwrap().to_owned()
    }

    #[test]
    fn cdeck_is_found_where_it_is_installed_or_else_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            r#"case "$last" in cdeck\ *) echo hello; echo '{"enabled":false}';; *) echo "no such file" >&2; exit 1;; esac"#,
        );
        let there = find(&Ssh {
            program: &program,
            host: "lab",
        })
        .unwrap();
        assert_eq!(there.cdeck, "cdeck");
        assert_eq!(there.status, json!({ "enabled": false }));
    }

    #[test]
    fn no_way_in_and_no_cdeck_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        for (body, code, says) in [
            (
                "echo 'Permission denied' >&2; exit 255",
                exit::NETWORK,
                "Permission denied",
            ),
            (
                "echo 'not found' >&2; exit 127",
                exit::USAGE,
                "did not answer on lab",
            ),
        ] {
            let program = script(dir.path(), body);
            let error = find(&Ssh {
                program: &program,
                host: "lab",
            })
            .unwrap_err();
            assert_eq!(error.code, code);
            assert!(error.to_string().contains(says), "{error}");
        }
    }

    #[test]
    fn the_join_runs_through_a_tunnel_of_its_own_and_a_lost_connection_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let steps = format!(
            "cat <<'END'\n{JOINING}\n{}\nEND",
            r#"{"event":"done","machine":"m2","label":"mini"}"#
        );
        let program = script(dir.path(), &steps);
        let ssh = Ssh {
            program: &program,
            host: "mini",
        };
        let vault = vault("123456", 0, "granted");
        let done = join(&ssh, "cdeck", "me@example.com", &|_| {}, &vault).unwrap();
        assert_eq!(text(&done, "label"), Some("mini"));
        let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
        let port = args
            .lines()
            .last()
            .and_then(|l| l.strip_prefix("cdeck sync on --editor --callback-port "))
            .unwrap();
        assert!(
            args.contains(&format!("127.0.0.1:{port}:127.0.0.1:{port}")),
            "{args}"
        );
        assert!(args.contains("\n--\nmini\n"), "{args}");

        script(dir.path(), "exit 255");
        let error = join(&ssh, "cdeck", "me@example.com", &|_| {}, &vault).unwrap_err();
        assert_eq!(error.code, exit::NETWORK);
    }

    #[test]
    fn a_join_that_must_not_go_on_is_stopped_there_too() {
        let dir = tempfile::tempdir().unwrap();
        let program = script(
            dir.path(),
            r#"echo '{"event":"signed-in","email":"them@example.com"}'; exec sleep 60"#,
        );
        let ssh = Ssh {
            program: &program,
            host: "mini",
        };
        let started = std::time::Instant::now();
        let vault = vault("1", 0, "granted");
        assert!(join(&ssh, "cdeck", "me@example.com", &|_| {}, &vault).is_err());
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
