use std::cell::RefCell;

use super::*;
use crate::sync::crypto::{Sealed, create_device_key};
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::testkit::{golden_drive, machine, meta, vault_key};

const NOW: i64 = 1_797_757_200_000;

fn me(name: &str) -> Me {
    let key = create_device_key().unwrap();
    Me {
        machine: name.to_owned(),
        label: format!("{name}-label"),
        public_key: key.public_key,
    }
}

fn pace<'a>(now: &'a dyn Fn() -> i64, sleep: &'a dyn Fn(u64) -> bool) -> Pace<'a> {
    Pace { now, sleep }
}

fn joiner_device() -> DeviceKey {
    let d = &meta()["joiner"]["device"];
    DeviceKey {
        public_key: d["publicKey"].as_str().unwrap().into(),
        private_key: d["privateKey"].as_str().unwrap().into(),
    }
}

#[test]
fn opens_the_grant_node_wrote_for_a_joining_machine_and_tidies_up() {
    let drive = golden_drive();
    let joiner = &meta()["joiner"];
    let machine = joiner["machine"].as_str().unwrap();
    let request = JoinRequest {
        code: String::new(),
        request_id: joiner["requestId"].as_str().unwrap().into(),
        at: NOW + 2000,
    };
    let now = || NOW + 3500;
    let never = |_: u64| true;
    let end = wait_for_grant(
        &drive,
        machine,
        &joiner_device(),
        &request,
        &pace(&now, &never),
    )
    .unwrap();
    assert_eq!(end, WaitEnd::Granted(vault_key()));
    assert!(
        !drive.names().contains(&grant_name(machine)),
        "one approval, one use"
    );
}

#[test]
fn a_grant_node_wrote_has_the_fields_rust_writes() {
    let machine = meta()["joiner"]["machine"].as_str().unwrap().to_owned();
    let node: Value =
        serde_json::from_str(&golden_drive().text(&grant_name(&machine)).unwrap()).unwrap();
    let drive = MemoryDrive::new();
    let joiner = me("joiner");
    let device = create_device_key().unwrap();
    let joiner = Me {
        public_key: device.public_key.clone(),
        ..joiner
    };
    request_join(&drive, &joiner, NOW).unwrap();
    let pending = pending_requests(&drive, None, NOW + 1, None).unwrap();
    assert_eq!(
        approve(&drive, &pending[0], &vault_key(), NOW + 2).unwrap(),
        Approval::Granted
    );
    let rust: Value = serde_json::from_str(&drive.text("grant-joiner.json").unwrap()).unwrap();
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys(&rust), keys(&node));
    assert_eq!(rust["expiresAt"], NOW + REQUEST_TTL_MS);
    assert!(
        drive.text("request-joiner.json").is_none(),
        "the request goes before the grant"
    );
}

#[test]
fn the_whole_join_works_between_two_rust_machines_and_the_code_agrees() {
    let drive = MemoryDrive::new();
    let device = create_device_key().unwrap();
    let joiner = Me {
        machine: "joiner".into(),
        label: "L".into(),
        public_key: device.public_key.clone(),
    };
    let request = request_join(&drive, &joiner, NOW).unwrap();
    let pending = pending_requests(&drive, Some("approver"), NOW + 1000, None).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].code, request.code);
    assert_eq!(pending[0].code, device_code(&device.public_key));
    assert_eq!(
        approve(&drive, &pending[0], &[8_u8; 32], NOW + 2000).unwrap(),
        Approval::Granted
    );
    let now = || NOW + 3000;
    let never = |_: u64| true;
    let end = wait_for_grant(&drive, "joiner", &device, &request, &pace(&now, &never)).unwrap();
    assert_eq!(end, WaitEnd::Granted([8_u8; 32]));
    assert!(
        drive
            .names()
            .iter()
            .all(|n| !n.starts_with("request-") && !n.starts_with("grant-"))
    );
}

#[test]
fn approving_says_why_it_did_not() {
    let drive = MemoryDrive::new();
    let a = me("a");
    request_join(&drive, &a, NOW).unwrap();
    let pending = pending_requests(&drive, None, NOW, None).unwrap().remove(0);
    // Asked again with another key since the code was compared.
    let b = Me {
        machine: "a".into(),
        ..me("x")
    };
    request_join(&drive, &b, NOW + 10).unwrap();
    assert_eq!(
        approve(&drive, &pending, &[1; 32], NOW + 20).unwrap(),
        Approval::Changed
    );
    // A request nobody withdrew, past its time.
    let fresh = pending_requests(&drive, None, NOW + 20, None)
        .unwrap()
        .remove(0);
    assert_eq!(
        approve(&drive, &fresh, &[1; 32], NOW + 10 + REQUEST_TTL_MS + 1).unwrap(),
        Approval::Expired
    );
    assert!(drive.text("request-a.json").is_none());
    assert_eq!(
        approve(&drive, &fresh, &[1; 32], NOW + 20).unwrap(),
        Approval::Gone
    );
    request_join(&drive, &a, NOW).unwrap();
    let again = pending_requests(&drive, None, NOW, None).unwrap().remove(0);
    drive.plant("grant-a.json", "{}");
    assert_eq!(
        approve(&drive, &again, &[1; 32], NOW).unwrap(),
        Approval::Already
    );
}

#[test]
fn listing_requests_removes_what_has_expired_and_skips_what_is_not_one() {
    let drive = MemoryDrive::new();
    request_join(&drive, &me("old"), NOW - REQUEST_TTL_MS - 1).unwrap();
    request_join(&drive, &me("recent"), NOW - 1000).unwrap();
    request_join(&drive, &me("newest"), NOW - 10).unwrap();
    request_join(&drive, &me("self"), NOW - 5).unwrap();
    drive.plant("request-bad.json", r#"{"v":1,"machine":"bad"}"#);
    drive.plant("request-text.json", "not json");
    drive.plant(
        "grant-stale.json",
        &json!({ "expiresAt": NOW - 1 }).to_string(),
    );
    drive.plant(
        "grant-live.json",
        &json!({ "expiresAt": NOW + 1 }).to_string(),
    );
    drive.plant("journal-x.json", "{}");
    let listed = pending_requests(&drive, Some("self"), NOW, None).unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|p| p.machine.as_str())
            .collect::<Vec<_>>(),
        ["newest", "recent"],
        "newest first"
    );
    let names = drive.names();
    for gone in [
        "request-old.json",
        "request-bad.json",
        "request-text.json",
        "grant-stale.json",
    ] {
        assert!(!names.contains(&gone.to_owned()), "{gone}");
    }
    for kept in ["request-self.json", "grant-live.json", "journal-x.json"] {
        assert!(names.contains(&kept.to_owned()), "{kept}");
    }
    assert_eq!(listed[0].label, "newest-label");
}

#[test]
fn waiting_ends_refused_only_after_two_looks_without_the_request() {
    let drive = MemoryDrive::new();
    let device = create_device_key().unwrap();
    let joiner = Me {
        machine: "j".into(),
        label: "L".into(),
        public_key: device.public_key.clone(),
    };
    let request = request_join(&drive, &joiner, NOW).unwrap();
    let slept = RefCell::new(Vec::new());
    let sleep = |ms: u64| {
        // The approver takes the request away on the first wait: one look without it is not yet a refusal.
        if slept.borrow().is_empty() {
            let file = drive
                .list()
                .unwrap()
                .into_iter()
                .find(|f| f.name == "request-j.json")
                .unwrap();
            drive.remove(&file.id).unwrap();
        }
        slept.borrow_mut().push(ms);
        true
    };
    let now = || NOW + 100;
    let end = wait_for_grant(&drive, "j", &device, &request, &pace(&now, &sleep)).unwrap();
    assert_eq!(end, WaitEnd::Refused);
    assert_eq!(
        *slept.borrow(),
        [3000, 6000],
        "the first miss waits again; the second ends it"
    );
}

#[test]
fn waiting_polls_three_seconds_doubling_to_thirty_and_can_be_aborted() {
    let drive = MemoryDrive::new();
    let device = create_device_key().unwrap();
    let joiner = Me {
        machine: "j".into(),
        label: "L".into(),
        public_key: device.public_key.clone(),
    };
    let request = request_join(&drive, &joiner, NOW).unwrap();
    let slept = RefCell::new(Vec::new());
    let sleep = |ms: u64| {
        slept.borrow_mut().push(ms);
        slept.borrow().len() < 7
    };
    let now = || NOW + 100;
    let end = wait_for_grant(&drive, "j", &device, &request, &pace(&now, &sleep)).unwrap();
    assert_eq!(end, WaitEnd::Aborted);
    assert_eq!(
        *slept.borrow(),
        [3000, 6000, 12_000, 24_000, 30_000, 30_000, 30_000]
    );
}

#[test]
fn a_request_that_runs_out_is_removed_by_the_waiter() {
    let drive = MemoryDrive::new();
    let device = create_device_key().unwrap();
    let joiner = Me {
        machine: "j".into(),
        label: "L".into(),
        public_key: device.public_key.clone(),
    };
    let request = request_join(&drive, &joiner, NOW).unwrap();
    let now = || NOW + REQUEST_TTL_MS;
    let never = |_: u64| true;
    assert_eq!(
        wait_for_grant(&drive, "j", &device, &request, &pace(&now, &never)).unwrap(),
        WaitEnd::Expired
    );
    assert!(drive.names().is_empty());
}

#[test]
fn a_grant_for_another_request_or_another_device_is_removed_but_not_taken() {
    let drive = MemoryDrive::new();
    let device = create_device_key().unwrap();
    let joiner = Me {
        machine: "j".into(),
        label: "L".into(),
        public_key: device.public_key.clone(),
    };
    let request = request_join(&drive, &joiner, NOW).unwrap();
    // Sealed to someone else's key.
    let other = create_device_key().unwrap();
    let grant = seal_to_device(&[2; 32], &other.public_key, "grant-j.json").unwrap();
    drive.plant(
        "grant-j.json",
        &json!({ "v": 1, "machine": "j", "requestId": request.request_id, "ephemeral": grant.ephemeral, "sealed": grant.sealed.to_value() })
            .to_string(),
    );
    let calls = RefCell::new(0);
    let sleep = |_: u64| {
        *calls.borrow_mut() += 1;
        false
    };
    let now = || NOW;
    assert_eq!(
        wait_for_grant(&drive, "j", &device, &request, &pace(&now, &sleep)).unwrap(),
        WaitEnd::Aborted
    );
    assert!(!drive.names().contains(&"grant-j.json".to_owned()));
    // Another request's grant.
    drive.plant("grant-j.json", &json!({ "v": 1, "requestId": "someone-elses", "sealed": Sealed::from_value(None).to_value() }).to_string());
    assert_eq!(
        wait_for_grant(&drive, "j", &device, &request, &pace(&now, &sleep)).unwrap(),
        WaitEnd::Aborted
    );
    assert!(!drive.names().contains(&"grant-j.json".to_owned()));
}

#[test]
fn denying_removes_the_request_and_any_grant() {
    let drive = MemoryDrive::new();
    request_join(&drive, &me("j"), NOW).unwrap();
    drive.plant("grant-j.json", "{}");
    assert!(deny(&drive, "j").unwrap());
    assert!(drive.names().is_empty());
    assert!(!deny(&drive, "j").unwrap());
}

#[test]
fn leaving_the_vault_takes_this_machines_files_and_its_journal_only_when_asked() {
    let drive = MemoryDrive::new();
    for name in [
        "device-m.json",
        "request-m.json",
        "grant-m.json",
        "journal-m.json",
        "device-n.json",
        "journal-n.json",
        "keyring.json",
    ] {
        drive.plant(name, "{}");
    }
    assert_eq!(leave_vault(&drive, "m", false, None).unwrap(), 3);
    assert!(drive.names().contains(&"journal-m.json".to_owned()));
    assert_eq!(leave_vault(&drive, "m", true, None).unwrap(), 1);
    assert_eq!(
        drive.names(),
        ["device-n.json", "journal-n.json", "keyring.json"]
    );
}

#[test]
fn devices_are_listed_newest_first_and_a_changed_id_is_reconciled() {
    let drive = MemoryDrive::new();
    let mine = me("new-id");
    for (machine, key, at) in [
        ("old-id", mine.public_key.as_str(), 5),
        ("other", "OTHERKEY", 9),
        ("new-id", "STALEKEY", 1),
    ] {
        drive.plant(
            &device_name(machine),
            &json!({ "v": 1, "machine": machine, "label": machine, "publicKey": key, "at": at })
                .to_string(),
        );
    }
    drive.plant("device-broken.json", "{}");
    let listed = list_devices(&drive, None).unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|d| d.machine.as_str())
            .collect::<Vec<_>>(),
        ["other", "old-id", "new-id"]
    );
    let files = drive.list().unwrap();
    let former = reconcile_device(&drive, &files, &mine, NOW).unwrap();
    assert_eq!(former, ["old-id"], "the id this key once had");
    let republished: Value =
        serde_json::from_str(&drive.text("device-new-id.json").unwrap()).unwrap();
    assert_eq!(republished["publicKey"], mine.public_key.as_str());
    forget_devices(&drive, &drive.list().unwrap(), &former);
    assert!(!drive.names().contains(&"device-old-id.json".to_owned()));
}

#[test]
fn the_device_key_is_made_once_and_kept_as_node_keeps_it() {
    let m = machine();
    let secrets = Secrets {
        home: &m.home,
        env: &m.env,
    };
    let first = device_key(&secrets).unwrap();
    assert_eq!(device_key(&secrets).unwrap(), first);
    let stored: Value =
        serde_json::from_str(&secrets.read(Secret::Device).unwrap().unwrap()).unwrap();
    assert_eq!(stored["publicKey"], first.public_key.as_str());
    assert_eq!(
        stored.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["publicKey", "privateKey"]
    );
}

#[test]
fn publishing_a_device_writes_its_record_and_clears_its_request() {
    let drive = MemoryDrive::new();
    let mine = me("m");
    request_join(&drive, &mine, NOW).unwrap();
    publish_device(&drive, &mine, NOW + 5).unwrap();
    let record: Value = serde_json::from_str(&drive.text("device-m.json").unwrap()).unwrap();
    assert_eq!(
        record.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["v", "machine", "label", "publicKey", "at"]
    );
    assert!(drive.text("request-m.json").is_none());
}
