use std::sync::atomic::AtomicBool;

use super::*;
use crate::sync::crypto::{create_device_key, encode_key, unlock_keyring};
use crate::sync::devices::{Approval, approve, grant_name, pending_requests, request_name};
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::testkit::{golden_drive, vault_key};

const NOW: i64 = 1_797_757_200_000;

/// The person, scripted.
#[derive(Default)]
struct Script {
    passphrase: Option<String>,
    recovered: Option<Result<Option<Key>>>,
    told: Vec<(String, bool)>,
}

impl Ask for Script {
    fn new_passphrase(&mut self) -> Result<String> {
        Ok(self
            .passphrase
            .clone()
            .unwrap_or_else(|| "a long enough passphrase".to_owned()))
    }

    fn joining(&mut self, request: &JoinRequest, me: &Me, can_type: bool) {
        self.told
            .push((format!("{}:{}", me.machine, request.code), can_type));
    }

    fn recovery(&mut self, _keyring: &Value, abort: &AtomicBool) -> Result<Option<Key>> {
        match self.recovered.take() {
            Some(answer) => answer,
            None => {
                // Typing nothing: waits until the approval wins.
                while !abort.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Ok(None)
            }
        }
    }
}

struct Fixture {
    me: Me,
    device: DeviceKey,
    abort: AtomicBool,
}

fn fixture() -> Fixture {
    let device = create_device_key().unwrap();
    Fixture {
        me: Me {
            machine: "joiner".into(),
            label: "Laptop".into(),
            public_key: device.public_key.clone(),
        },
        device,
        abort: AtomicBool::new(false),
    }
}

fn nap(ms: u64, stop: &AtomicBool) -> bool {
    let mut left = ms.min(50);
    while left > 0 && !stop.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(5));
        left -= 5;
    }
    !stop.load(std::sync::atomic::Ordering::Relaxed)
}

fn obtain(
    drive: &MemoryDrive,
    ask: &mut Script,
    f: &Fixture,
    stored: Option<&str>,
    sleep: &(dyn Fn(u64, &AtomicBool) -> bool + Sync),
) -> Result<Obtained> {
    let now = || NOW;
    obtain_vault_key(
        drive,
        ask,
        &Joining {
            stored,
            me: &f.me,
            device: &f.device,
            abort: &f.abort,
            now: &now,
            sleep,
        },
    )
}

#[test]
fn the_first_machine_makes_the_vault_and_keeps_its_key() {
    let drive = MemoryDrive::new();
    let f = fixture();
    let got = obtain(&drive, &mut Script::default(), &f, None, &nap).unwrap();
    let (key, how) = got.key.unwrap();
    assert_eq!(how, How::Created);
    assert!(!got.existed);
    let keyring: Value = serde_json::from_str(&drive.text(KEYRING_NAME).unwrap()).unwrap();
    assert_eq!(
        unlock_keyring(&keyring, "a long enough passphrase").unwrap(),
        key
    );
}

#[test]
fn a_machine_that_holds_the_vaults_key_keeps_it_without_asking() {
    let drive = golden_drive();
    let f = fixture();
    let stored = encode_key(&vault_key());
    let got = obtain(&drive, &mut Script::default(), &f, Some(&stored), &nap).unwrap();
    assert_eq!(got.key.unwrap(), (vault_key(), How::Kept));
    assert!(got.existed);
    assert!(
        drive.names().iter().all(|n| !n.starts_with("request-")),
        "no request was made"
    );
}

#[test]
fn a_stale_key_joins_like_a_new_machine_and_is_approved_by_one_already_in() {
    let drive = golden_drive();
    let f = fixture();
    let mut ask = Script::default();
    // The other machine approves on the joiner's first wait.
    let approved = AtomicBool::new(false);
    let on_wait = |ms: u64, stop: &AtomicBool| {
        if !approved.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let pending = pending_requests(&drive, Some("approver"), NOW, None).unwrap();
            assert_eq!(
                approve(&drive, &pending[0], &vault_key(), NOW + 1).unwrap(),
                Approval::Granted
            );
        }
        nap(ms, stop)
    };
    let stale = encode_key(&[7_u8; 32]);
    let got = obtain(&drive, &mut ask, &f, Some(&stale), &on_wait).unwrap();
    assert_eq!(got.key.unwrap(), (vault_key(), How::Approved));
    assert_eq!(ask.told.len(), 1);
    assert!(ask.told[0].1, "the recovery passphrase is offered");
    assert!(
        drive
            .names()
            .iter()
            .all(|n| n != &request_name("joiner") && n != &grant_name("joiner"))
    );
}

#[test]
fn the_recovery_passphrase_can_win_the_race_and_the_request_is_withdrawn() {
    let drive = golden_drive();
    let f = fixture();
    let mut ask = Script {
        recovered: Some(Ok(Some(vault_key()))),
        ..Script::default()
    };
    let got = obtain(&drive, &mut ask, &f, None, &nap).unwrap();
    assert_eq!(got.key.unwrap(), (vault_key(), How::Recovered));
    assert!(!drive.names().contains(&request_name("joiner")));
}

#[test]
fn a_passphrase_that_fails_ends_the_join_with_that_failure() {
    let drive = golden_drive();
    let f = fixture();
    let mut ask = Script {
        recovered: Some(Err(crate::sync::crypto::CryptoError::BadPassphrase.into())),
        ..Script::default()
    };
    let error = obtain(&drive, &mut ask, &f, None, &nap).unwrap_err();
    assert!(
        error.to_string().contains("does not open this vault"),
        "{error}"
    );
    assert!(
        !drive.names().contains(&request_name("joiner")),
        "nothing of the request is left"
    );
}

#[test]
fn a_refusal_ends_it_and_so_does_the_person_stopping() {
    let drive = golden_drive();
    let f = fixture();
    let refuse = |ms: u64, stop: &AtomicBool| {
        if let Some(file) = drive
            .list()
            .unwrap()
            .into_iter()
            .find(|x| x.name == request_name("joiner"))
        {
            drive.remove(&file.id).unwrap();
        }
        nap(ms, stop)
    };
    let got = obtain(&drive, &mut Script::default(), &f, None, &refuse).unwrap();
    assert_eq!(got.key.unwrap_err(), Why::Refused);

    let drive = golden_drive();
    f.abort.store(true, std::sync::atomic::Ordering::Relaxed);
    let got = obtain(&drive, &mut Script::default(), &f, None, &nap).unwrap();
    assert_eq!(got.key.unwrap_err(), Why::Aborted);
    assert!(
        !drive.names().contains(&request_name("joiner")),
        "Ctrl-C withdraws the request"
    );
}

#[test]
fn losing_the_race_to_make_the_vault_means_joining_theirs_by_approval_only() {
    let drive = MemoryDrive::new();
    // Another first machine's keyring is already there and older.
    let (keyring, _) =
        crate::sync::crypto::create_keyring("another passphrase!!", &iso(NOW)).unwrap();
    // `create_vault` uploads, lists, and finds the older one first.
    drive.plant(KEYRING_NAME, &keyring.to_string());
    let (_, won) = create_vault(&drive, "a long enough passphrase", NOW).unwrap();
    assert!(!won);
    assert_eq!(drive.names(), [KEYRING_NAME], "the loser removed its own");
}

#[test]
fn of_two_keyrings_the_earlier_created_wins_and_ties_go_to_the_lower_id() {
    let file = |id: &str, t: &str| DriveFile {
        id: id.into(),
        name: KEYRING_NAME.into(),
        created_time: t.into(),
    };
    let mut rings = [
        file("b", "2026-12-20T09:00:02.000Z"),
        file("z", "2026-12-20T09:00:01.000Z"),
        file("a", "2026-12-20T09:00:01.000Z"),
    ];
    rings.sort_by(oldest_first);
    assert_eq!(
        rings.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["a", "z", "b"]
    );
}
