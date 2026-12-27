//! The renewal against a fake token endpoint and an in-memory Keychain: the
//! one-refresher rules, the quarantine, the fan-out and every refusal. No real
//! login is read and no real refresh is made.

use std::path::PathBuf;

use crate::model::env::Env;
use crate::model::sessions::SessionRecord;
use serde_json::{Value, json};

use crate::model::renew_state::RenewState;
use crate::service::keychain::fake::Memory;
use crate::service::lineage::Machine;
use crate::service::renew::{self, Options, Step};
use crate::service::testkit::{Fake, Scratch, answer, closed_port_url, login};

const NOW: f64 = 1_000_000_000_000.0;
const DEFAULT_SERVICE: &str = "Claude Code-credentials";

fn rotated() -> Value {
    json!({"access_token": "new-access", "refresh_token": "new-refresh", "expires_in": 3600, "scope": "user:inference user:profile"})
}

struct Setup {
    scratch: Scratch,
    keychain: Memory,
    env: Env,
}

impl Setup {
    fn new(profiles: &[&str]) -> Self {
        let scratch = Scratch::new(profiles);
        let home = scratch.dir.path().join("userhome");
        std::fs::create_dir_all(&home).unwrap();
        let env = Env::from_pairs([("HOME", home.to_str().unwrap()), ("USER", "tester")]);
        Self {
            scratch,
            keychain: Memory::default(),
            env,
        }
    }

    fn store(&self, profile: &str, text: &str) {
        self.keychain
            .items
            .borrow_mut()
            .insert(self.scratch.service(profile), text.to_owned());
    }

    fn held(&self, profile: &str) -> Value {
        serde_json::from_str(&self.keychain.items.borrow()[&self.scratch.service(profile)]).unwrap()
    }

    fn run(&self, url: &str, force: bool, ps: Option<&str>) -> Result<renew::Report, String> {
        let ps = |_: &[&str]| ps.map(str::to_owned);
        let machine = Machine {
            home: &self.scratch.home,
            env: &self.env,
            keychain: &self.keychain,
            ps: &ps,
            token_url: url,
            cwd: PathBuf::from("/"),
        };
        renew::run(
            &machine,
            &Options {
                force,
                horizon_ms: renew::HORIZON_MS,
                now_ms: NOW,
            },
        )
    }

    fn state(&self) -> RenewState {
        RenewState::read(&self.scratch.home)
    }
}

fn expiring() -> u64 {
    1_000_000_000_000 + 60_000
}

#[test]
fn a_login_about_to_expire_is_refreshed_and_written_back_whole() {
    let setup = Setup::new(&["work"]);
    setup.store("work", &login("old-access", "old-refresh", expiring()));
    let fake = Fake::start(vec![answer(200, &rotated())]);
    let report = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(
        report.entries[0].step,
        Step::Renewed {
            rotated: true,
            written: vec!["work".into()]
        }
    );
    assert_eq!(fake.body(0)["grant_type"], "refresh_token");
    assert_eq!(fake.body(0)["refresh_token"], "old-refresh");
    assert_eq!(
        fake.body(0)["client_id"],
        crate::service::lineage::OAUTH_CLIENT_ID
    );
    let held = setup.held("work");
    let oauth = &held["claudeAiOauth"];
    assert_eq!(oauth["accessToken"], "new-access");
    assert_eq!(oauth["refreshToken"], "new-refresh");
    assert_eq!(
        oauth["expiresAt"], 1_000_003_600_000_u64,
        "now + expires_in, as an integer"
    );
    assert_eq!(oauth["scopes"], json!(["user:inference", "user:profile"]));
    assert_eq!(
        oauth["subscriptionType"], "max",
        "what the refresh does not touch is kept"
    );
    assert_eq!(held["other"], json!({"kept": true}));
    let text = setup.keychain.items.borrow()[&setup.scratch.service("work")].clone();
    let keys: Vec<&str> = ["accessToken", "refreshToken", "expiresAt", "scopes"].to_vec();
    let positions: Vec<usize> = keys.iter().map(|k| text.find(k).unwrap()).collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "key order is the original's: {text}"
    );
    let state = setup.state();
    assert_eq!(state.rotates, Some(true));
    assert_eq!(state.last_run.as_deref(), Some("2001-09-09T01:46:40.000Z"));
    assert_eq!(state.results["work"]["state"], "renewed");
    assert_eq!(
        *setup.keychain.writes.borrow(),
        [setup.scratch.service("work")],
        "only the profile's own item"
    );
}

#[test]
fn a_fresh_login_is_left_alone_unless_forced() {
    let setup = Setup::new(&["work"]);
    setup.store("work", &login("a", "r", 1_000_000_000_000 + 3 * 3_600_000));
    let fake = Fake::start(vec![answer(200, &rotated())]);
    let report = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(report.entries[0].step.state(), "fresh");
    assert_eq!(report.entries[0].step.describe(), "still fresh for 3.0h");
    assert_eq!(fake.calls(), 0, "no call when nothing is about to expire");
    let forced = setup.run(&fake.url, true, Some("")).unwrap();
    assert_eq!(forced.entries[0].step.state(), "renewed");
    assert_eq!(fake.calls(), 1);
}

#[test]
fn a_profile_with_a_live_session_is_never_refreshed() {
    let setup = Setup::new(&["work", "play"]);
    setup.store("work", &login("a", "rw", expiring()));
    setup.store("play", &login("b", "rp", expiring()));
    for (id, profile, routed) in [("s1", "work", false), ("s2", "play", true)] {
        SessionRecord {
            id: id.into(),
            host: "h".into(),
            started_at_ms: 1,
            profile: profile.into(),
            account: None,
            account_key: None,
            config_dir: String::new(),
            cwd: String::new(),
            routed,
            pid: std::process::id(),
            start_token: None,
        }
        .write(&setup.scratch.home)
        .unwrap();
    }
    let fake = Fake::start(vec![answer(200, &rotated())]);
    let report = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(
        report.entries[0].step.state(),
        "in-use",
        "work has an unrouted session: Claude Code refreshes it"
    );
    assert!(
        report.entries[0]
            .step
            .describe()
            .contains("\"work\" has a session running")
    );
    assert_eq!(
        report.entries[1].step.state(),
        "renewed",
        "a routed session never reads the login, so play may be renewed"
    );
    assert_eq!(fake.calls(), 1);
    assert_eq!(setup.held("work")["claudeAiOauth"]["refreshToken"], "rw");
}

// Elsewhere the system itself lists the processes, without `ps`.
#[cfg(unix)]
#[test]
fn an_unknown_session_list_reads_as_busy() {
    let setup = Setup::new(&["work"]);
    setup.store("work", &login("a", "r", expiring()));
    let fake = Fake::start(vec![answer(200, &rotated())]);
    let report = setup.run(&fake.url, false, None).unwrap();
    assert_eq!(report.entries[0].step.state(), "in-use");
    assert!(
        report.entries[0]
            .step
            .describe()
            .contains("could not be established")
    );
    assert_eq!(fake.calls(), 0);
}

#[test]
fn a_login_shared_with_the_default_login_is_never_refreshed_or_written() {
    let setup = Setup::new(&["work"]);
    let shared = login("a", "shared-refresh", expiring());
    setup.store("work", &shared);
    setup
        .keychain
        .items
        .borrow_mut()
        .insert(DEFAULT_SERVICE.into(), shared);
    let fake = Fake::start(vec![answer(200, &rotated())]);
    let report = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(report.entries[0].step.state(), "in-use");
    assert!(
        report.entries[0]
            .step
            .describe()
            .contains("default Claude Code login")
    );
    assert_eq!(fake.calls(), 0);
    assert_eq!(setup.keychain.writes.borrow().len(), 0);
}

#[test]
fn a_dead_lineage_is_quarantined_once_and_not_retried_until_a_new_sign_in() {
    let setup = Setup::new(&["work", "play"]);
    setup.store("work", &login("a", "dead-refresh", expiring()));
    setup.store("play", &login("b", "other", expiring()));
    let fake = Fake::start(vec![
        answer(400, &json!({"error": "invalid_grant"})),
        answer(200, &rotated()),
    ]);
    let first = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(
        first.entries[0].step,
        Step::Dead(Some("invalid_grant".into()))
    );
    assert!(
        matches!(first.entries[1].step, Step::Renewed { .. }),
        "a dead login does not keep a live one waiting"
    );
    assert_eq!(first.stopped, None);
    let quarantined = setup.state().quarantined["work"].clone();
    assert_eq!(
        quarantined["fingerprint"],
        crate::model::renew_state::fingerprint("dead-refresh").unwrap()
    );
    assert_eq!(quarantined["detail"], "invalid_grant");
    assert_eq!(fake.calls(), 2);
    let again = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(again.entries[0].step.state(), "quarantined");
    // The third call is the live one's: the fake server's tokens are always near their end.
    assert_eq!(again.entries[1].step.state(), "renewed");
    assert_eq!(fake.calls(), 3, "the dead one was not asked again");
    // Signing in again changes the token, which clears the quarantine by itself.
    setup.store("work", &login("a2", "fresh-signin", expiring()));
    let third = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(third.entries[0].step.state(), "renewed");
    assert!(setup.state().quarantined.get("work").is_none());
}

#[test]
fn an_ambiguous_refusal_or_a_dead_network_never_quarantines() {
    let setup = Setup::new(&["work"]);
    setup.store("work", &login("a", "r", expiring()));
    let busy = Fake::start(vec![answer(500, &json!({"error": "overloaded"}))]);
    let report = setup.run(&busy.url, false, Some("")).unwrap();
    assert_eq!(
        report.entries[0].step,
        Step::Unreachable(Some("overloaded".into()))
    );
    let denied = Fake::start(vec![answer(400, &json!({"error": "invalid_request"}))]);
    assert_eq!(
        setup.run(&denied.url, false, Some("")).unwrap().entries[0]
            .step
            .state(),
        "unreachable"
    );
    let down = setup.run(&closed_port_url(), false, Some("")).unwrap();
    assert_eq!(down.entries[0].step.state(), "unreachable");
    assert_eq!(setup.state().quarantined.len(), 0);
    assert_eq!(
        setup.held("work")["claudeAiOauth"]["refreshToken"],
        "r",
        "nothing was written"
    );
    let no_token = Fake::start(vec![answer(200, &json!({"expires_in": 5}))]);
    assert_eq!(
        setup.run(&no_token.url, false, Some("")).unwrap().entries[0]
            .step
            .state(),
        "unreachable"
    );
}

#[test]
fn a_store_that_cannot_take_the_new_token_is_named_and_stops_the_run() {
    let mut setup = Setup::new(&["work", "play"]);
    setup.keychain.refuse_writes_to = Some(setup.scratch.service("work"));
    setup.store("work", &login("a", "r", expiring()));
    setup.store("play", &login("b", "r2", expiring()));
    let fake = Fake::start(vec![answer(200, &rotated())]);
    let report = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].step.state(), "not-stored");
    assert!(
        report
            .stopped
            .as_deref()
            .unwrap()
            .contains("could not be stored for work")
    );
    setup.keychain.refuse_writes_to = None;
}

#[test]
fn a_keychain_that_will_not_answer_stops_the_run_and_is_not_read_as_signed_out() {
    let mut setup = Setup::new(&["work", "play"]);
    setup.keychain.shut_out = true;
    let fake = Fake::start(vec![answer(200, &rotated())]);
    let report = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].step.state(), "keychain-unreadable");
    assert!(report.stopped.is_some());
    assert_eq!(fake.calls(), 0);
    setup.keychain.shut_out = false;
}

#[test]
fn a_profile_with_no_login_is_skipped_and_the_plaintext_copy_follows_only_where_it_exists() {
    let setup = Setup::new(&["work", "bare"]);
    setup.store("work", &login("a", "r", expiring()));
    let file = PathBuf::from(format!("{}/.credentials.json", setup.scratch.dir("work")));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("{}\n", login("a", "r", expiring()))).unwrap();
    let fake = Fake::start(vec![answer(200, &rotated())]);
    let report = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(report.entries[0].step.state(), "renewed");
    assert_eq!(report.entries[1].step, Step::NoLogin);
    let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        on_disk["claudeAiOauth"]["refreshToken"], "new-refresh",
        "the file copy that existed is written too"
    );
    let bare = PathBuf::from(format!("{}/.credentials.json", setup.scratch.dir("bare")));
    assert!(!bare.exists(), "no file is created where there was none");
}

#[test]
fn two_profiles_on_one_account_are_refreshed_once() {
    let setup = Setup::new(&["work", "twin"]);
    let same = login("a", "same-refresh", expiring());
    setup.store("work", &same);
    setup.store("twin", &same);
    let fake = Fake::start(vec![answer(200, &rotated())]);
    let report = setup.run(&fake.url, false, Some("")).unwrap();
    assert_eq!(
        report.entries[0].step,
        Step::Renewed {
            rotated: true,
            written: vec!["work".into(), "twin".into()]
        }
    );
    assert_eq!(report.entries[1].step, Step::Shared);
    assert_eq!(
        fake.calls(),
        1,
        "the second would have spent a token that was already the current one"
    );
}

#[test]
fn a_busy_credentials_lock_fails_the_run_without_touching_anything() {
    let setup = Setup::new(&["work"]);
    setup.store("work", &login("a", "r", expiring()));
    let _held = crate::model::lock::Lock::acquire(
        &setup.scratch.home.credentials_lock(),
        crate::model::lock::Policy::CREDENTIALS,
    )
    .unwrap();
    let fake = Fake::start(vec![answer(200, &rotated())]);
    // The run's own wait is the policy's nine seconds; a stale-free live lock is waited for, never stolen.
    let started = std::time::Instant::now();
    let error = setup.run(&fake.url, false, Some("")).unwrap_err();
    assert!(error.contains("held by another process"), "{error}");
    assert!(started.elapsed() >= std::time::Duration::from_secs(8));
    assert_eq!(fake.calls(), 0);
    assert!(
        setup.state().last_run.is_none(),
        "a run that did not happen leaves no record"
    );
}

#[test]
fn the_report_says_what_json_callers_read() {
    let report = renew::Report {
        entries: vec![
            renew::Entry {
                profile: "work".into(),
                step: Step::Renewed {
                    rotated: false,
                    written: vec!["work".into()],
                },
            },
            renew::Entry {
                profile: "play".into(),
                step: Step::Dead(None),
            },
        ],
        stopped: Some("x".into()),
        rotates: Some(false),
    };
    let value = report.to_value();
    assert_eq!(value["results"][0]["state"], "renewed");
    assert_eq!(value["results"][1]["detail"], Value::Null);
    assert_eq!(value["stopped"], "x");
    assert_eq!(
        report.entries[1].step.describe(),
        "needs signing in again: the refresh token was rejected (invalid_grant)"
    );
}

/// A grant that reached the endpoint and got no answer may or may not be spent: it is asked once
/// more at once, not an hour later when the access token has run out.
#[test]
fn a_grant_with_no_answer_is_asked_once_more() {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        // The first connection is read and dropped.
        let (mut lost, _) = listener.accept().unwrap();
        let _ = lost.read(&mut [0; 4096]).unwrap();
        drop(lost);
        // Waited for a while only: with no second call the test fails and does not hang.
        listener.set_nonblocking(true).unwrap();
        let heard = (0..200).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            listener.accept().ok()
        });
        let Some((mut heard, _)) = heard else { return };
        heard.set_nonblocking(false).unwrap();
        let mut asked = String::new();
        while !asked.contains("old-refresh") {
            let mut part = [0; 4096];
            let n = heard.read(&mut part).unwrap();
            asked.push_str(&String::from_utf8_lossy(&part[..n]));
        }
        let body = rotated().to_string();
        write!(
            heard,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });
    let setup = Setup::new(&["work"]);
    setup.store("work", &login("old-access", "old-refresh", expiring()));
    let report = setup.run(&url, false, Some("")).unwrap();
    server.join().unwrap();
    assert!(
        matches!(report.entries[0].step, Step::Renewed { rotated: true, .. }),
        "{:?}",
        report.entries[0].step
    );
    assert_eq!(
        setup.held("work")["claudeAiOauth"]["refreshToken"],
        "new-refresh"
    );
}

/// The daemon's clock: a run an hour, sooner after one that reached nobody, and at once where
/// none is known or the clock was set back.
#[test]
fn a_run_is_due_by_the_hour_and_sooner_when_the_server_was_out_of_reach() {
    const MINUTE: f64 = 60_000.0;
    let ran = |state: &str| RenewState {
        last_run: Some(crate::model::time::iso_js(NOW)),
        results: json!({ "work": { "state": state } })
            .as_object()
            .unwrap()
            .clone(),
        ..RenewState::default()
    };
    assert!(renew::is_due(&RenewState::default(), NOW));
    for quiet in ["fresh", "renewed", "in-use", "dead"] {
        assert!(!renew::is_due(&ran(quiet), NOW + 59.0 * MINUTE), "{quiet}");
        assert!(renew::is_due(&ran(quiet), NOW + 60.0 * MINUTE), "{quiet}");
    }
    assert!(renew::is_due(&ran("unreachable"), NOW + MINUTE));
    assert!(renew::is_due(&ran("fresh"), NOW - MINUTE));
}
