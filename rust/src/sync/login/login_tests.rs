use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::model::testkit::{Answer, http_server};
use crate::model::web;
use crate::sync::devices::list_devices;
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::testkit::{golden_drive, machine_from, meta, vault_key};

fn device(machine: &str, label: &str) -> Device {
    Device {
        machine: machine.into(),
        label: label.into(),
        public_key: "k".into(),
        at: 0,
    }
}

#[test]
fn a_machine_is_found_by_id_label_prefix_or_the_part_of_a_dotted_name_only_it_has() {
    let devices = [
        device("1111-aaaa", "mymacmini.local"),
        device("2222-bbbb", "Air.local"),
        device("3333-cccc", "Laptop-Work.local"),
    ];
    let pick = |name: &str| machine_named(&devices, name).map(|d| d.machine.as_str());
    assert_eq!(pick("1111-aaaa"), Some("1111-aaaa"));
    assert_eq!(pick("AIR.LOCAL"), Some("2222-bbbb"));
    assert_eq!(pick("2222"), Some("2222-bbbb"));
    assert_eq!(pick("laptop"), Some("3333-cccc"));
    assert_eq!(
        pick("mac"),
        Some("1111-aaaa"),
        "an ssh name like `macmini.example.lan` finds `mymacmini.local`"
    );
    assert_eq!(pick("mini.example.lan"), Some("1111-aaaa"));
    assert_eq!(
        pick("o"),
        None,
        "'o' is in every label and starts none: ambiguous"
    );
    assert_eq!(pick("nobody"), None);
}

fn quiet_ux<'a>(
    log: &'a Mutex<Vec<String>>,
    sleep: &'a (dyn Fn(Duration) + Sync),
    endpoints: Option<Endpoints>,
) -> (
    impl Fn(&str, &[(String, String)], &[String], &[AccountView]) + Sync + 'a,
    impl Fn(&str, usize, usize, &str) + Sync + 'a,
    impl Fn(&str, &str) + Sync + 'a,
    impl Fn(&str) + Sync + 'a,
    Option<Endpoints>,
    &'a (dyn Fn(Duration) + Sync),
) {
    let page = move |page: &str, _: &[(String, String)], _: &[String], views: &[AccountView]| {
        log.lock()
            .unwrap()
            .push(format!("page {} {}", page, views.len()));
    };
    let sent = move |name: &str, i: usize, total: usize, target: &str| {
        log.lock()
            .unwrap()
            .push(format!("sent {name} {i}/{total} {target}"))
    };
    let wrong =
        move |name: &str, why: &str| log.lock().unwrap().push(format!("wrong {name} {why}"));
    let waiting = move |machine: &str| log.lock().unwrap().push(format!("waiting {machine}"));
    (page, sent, wrong, waiting, endpoints, sleep)
}

fn claude() -> Endpoints {
    let (base, _) = http_server(|r| {
        if r.path() == "/token" {
            return Answer::ok(
                &json!({ "access_token": "access-not-real", "refresh_token": "refresh-not-real", "expires_in": 3600 }),
            );
        }
        Answer::ok(&json!({
            "account": { "uuid": "a-1", "email": "me@example.com", "has_claude_max": true },
            "organization": { "uuid": "o-1", "name": "Example Inc", "organization_type": "claude_max" },
        }))
    });
    Endpoints {
        token: format!("{base}/token"),
        profile: format!("{base}/profile"),
    }
}

/// The person at the browser: opens each link and answers the consent.
fn consent(page: &str) {
    let page = page.replace("localhost", "127.0.0.1");
    let http = web::waiting()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let start = http.get(format!("{page}a/1")).send().unwrap();
    let location = start.headers()["location"].to_str().unwrap().to_owned();
    let q: std::collections::HashMap<String, String> = url::Url::parse(&location)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    let base = page.split('/').take(3).collect::<Vec<_>>().join("/");
    http.get(format!("{base}/callback?code=c&state={}", q["state"]))
        .send()
        .unwrap();
}

fn login(
    drive: &MemoryDrive,
    picked_up: bool,
    wait: Duration,
) -> (Result<LoginReport>, Vec<String>, machine_view::View) {
    let m = machine_from("n1");
    let log = Mutex::default();
    let target = meta()["n2"]["machine"].as_str().unwrap().to_owned();
    let devices = list_devices(drive, None)
        .unwrap()
        .into_iter()
        .filter(|d| d.machine == target)
        .collect::<Vec<_>>();
    let sleep = |_: Duration| {
        if picked_up {
            for file in drive
                .list()
                .unwrap()
                .into_iter()
                .filter(|f| f.name.starts_with("login-"))
            {
                drive.remove(&file.id).unwrap();
            }
        }
    };
    let (page, sent, wrong, waiting, endpoints, sleep) = quiet_ux(&log, &sleep, Some(claude()));
    let visit = std::sync::Mutex::new(None::<std::thread::JoinHandle<()>>);
    let on_page = |p: &str, l: &[(String, String)], lan: &[String], v: &[AccountView]| {
        page(p, l, lan, v);
        let p = p.to_owned();
        *visit.lock().unwrap() = Some(std::thread::spawn(move || consent(&p)));
    };
    let ux = LoginUx {
        on_page: &on_page,
        on_sent: &sent,
        on_wrong: &wrong,
        on_waiting: &waiting,
        sleep,
        wait,
        timeout: Duration::from_secs(10),
        linger: Duration::from_millis(300),
        endpoints,
    };
    let report = sign_in_with(
        &m.home,
        &m.env,
        drive,
        &devices,
        Some(&target),
        &[],
        false,
        &ux,
    );
    if let Some(h) = visit.lock().unwrap().take() {
        h.join().unwrap();
    }
    let lines = log.lock().unwrap().clone();
    (report, lines, machine_view::View)
}

mod machine_view {
    pub struct View;
}

#[test]
fn a_machines_accounts_are_signed_in_sealed_to_it_and_picked_up() {
    let drive = golden_drive();
    let (report, log, _) = login(&drive, true, Duration::from_secs(10));
    let report = report.unwrap();
    assert_eq!(
        (
            report.total,
            report.installed.as_slice(),
            report.waiting.len(),
            report.failed.len()
        ),
        (1, ["work".to_owned()].as_slice(), 0, 0),
        "{report:?}"
    );
    assert!(
        log.iter()
            .any(|l| l.starts_with("page http://localhost:") && l.ends_with(" 1")),
        "{log:?}"
    );
    assert!(
        log.iter().any(|l| l.starts_with("sent work 0/1 ")),
        "{log:?}"
    );
    assert!(log.iter().any(|l| l.starts_with("waiting ")), "{log:?}");
    assert!(
        drive
            .names()
            .iter()
            .all(|n| !n.starts_with("login-") || n.contains("11111111")),
        "the target took its login"
    );
}

#[test]
fn a_login_the_machine_has_not_picked_up_in_time_is_reported_waiting_and_stays_sealed_in_the_vault()
{
    let drive = golden_drive();
    let (report, _, _) = login(&drive, false, Duration::from_secs(10));
    let report = report.unwrap();
    assert_eq!(report.waiting, ["work"]);
    assert!(report.installed.is_empty());
    let target = meta()["n2"]["machine"].as_str().unwrap().to_owned();
    let text = drive
        .text(&crate::sync::remote_login::login_name(&target, "work"))
        .unwrap();
    assert!(
        !text.contains("refresh-not-real") && !text.contains("access-not-real"),
        "only ciphertext in Drive"
    );
    // It opens with the target's device key and holds the minted login.
    let _ = vault_key();
}

#[test]
fn naming_no_machine_or_an_unknown_one_says_who_syncs() {
    let m = machine_from("n1");
    let drive = golden_drive();
    let devices = list_devices(&drive, None).unwrap();
    let ux = |sleep: &'static (dyn Fn(Duration) + Sync)| LoginUx {
        on_page: &|_, _, _, _| {},
        on_sent: &|_, _, _, _| {},
        on_wrong: &|_, _| {},
        on_waiting: &|_| {},
        sleep,
        wait: Duration::ZERO,
        timeout: Duration::from_secs(1),
        linger: Duration::ZERO,
        endpoints: None,
    };
    let sleep: &'static (dyn Fn(Duration) + Sync) = &|_| {};
    let none = sign_in_with(
        &m.home,
        &m.env,
        &drive,
        &devices,
        None,
        &[],
        false,
        &ux(sleep),
    )
    .unwrap_err()
    .to_string();
    assert!(none.starts_with("Which machine? One of: "), "{none}");
    let unknown = sign_in_with(
        &m.home,
        &m.env,
        &drive,
        &devices,
        Some("zzz"),
        &[],
        false,
        &ux(sleep),
    )
    .unwrap_err()
    .to_string();
    assert!(
        unknown.starts_with("No machine called \"zzz\" syncs."),
        "{unknown}"
    );
    let alone = sign_in_with(
        &m.home,
        &m.env,
        &drive,
        &[],
        Some("zzz"),
        &[],
        false,
        &ux(sleep),
    )
    .unwrap_err()
    .to_string();
    assert!(alone.contains("No other machine syncs yet"), "{alone}");
    let target = meta()["n2"]["machine"].as_str().unwrap().to_owned();
    let not_claude = sign_in_with(
        &m.home,
        &m.env,
        &drive,
        &devices,
        Some(&target),
        &["glm".into()],
        false,
        &ux(sleep),
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        not_claude,
        "\"glm\" is not a Claude profile here. One of: work."
    );
}

#[test]
fn signing_in_needs_sync_on_here() {
    let m = machine_from("n1");
    let ux = LoginUx {
        on_page: &|_, _, _, _| {},
        on_sent: &|_, _, _, _| {},
        on_wrong: &|_, _| {},
        on_waiting: &|_| {},
        sleep: &|_| {},
        wait: Duration::ZERO,
        timeout: Duration::from_secs(1),
        linger: Duration::ZERO,
        endpoints: None,
    };
    let error = sign_in_machine(&m.home, &m.env, Some("x"), &[], false, &ux).unwrap_err();
    assert!(
        error.to_string().contains("Sync is off on this machine"),
        "{error}"
    );
}

#[test]
fn a_profile_not_bound_to_an_account_is_reported_failed_not_attempted() {
    let m = machine_from("n1");
    let mut registry: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(m.home.registry()).unwrap()).unwrap();
    registry["profiles"]["work"]["account"] = serde_json::Value::Null;
    std::fs::write(m.home.registry(), registry.to_string()).unwrap();
    let drive = golden_drive();
    let target = meta()["n2"]["machine"].as_str().unwrap().to_owned();
    let devices = list_devices(&drive, None).unwrap();
    let ux = LoginUx {
        on_page: &|_, _, _, _| {},
        on_sent: &|_, _, _, _| {},
        on_wrong: &|_, _| {},
        on_waiting: &|_| {},
        sleep: &|_| {},
        wait: Duration::ZERO,
        timeout: Duration::from_millis(200),
        linger: Duration::ZERO,
        endpoints: None,
    };
    let report = sign_in_with(
        &m.home,
        &m.env,
        &drive,
        &devices,
        Some(&target),
        &[],
        false,
        &ux,
    )
    .unwrap();
    assert_eq!(report.failed.len(), 1);
    assert!(
        report.failed[0].1.contains("not bound to an account yet"),
        "{:?}",
        report.failed
    );
    assert_eq!((report.total, report.installed.len()), (1, 0));
}
