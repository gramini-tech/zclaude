use super::*;
use crate::sync::testkit::{golden_text, machine, machine_from};

#[test]
fn reads_the_state_node_wrote_and_writes_it_back_byte_for_byte() {
    let m = machine_from("n1");
    let before = std::fs::read_to_string(state_path(&m.home)).unwrap();
    assert_eq!(before, golden_text("n1/sync/state.json"));
    let state = read(&m.home, "fallback").unwrap();
    assert_eq!(state.label, "MacBook-Pro.local");
    assert_eq!(state.applied.len(), 7);
    assert_eq!(state.fsm.state, FsmState::Off);
    assert!(!state.is_on());
    assert_eq!(state.clock.as_ref().map(|c| c.counter), Some(6));
    update(&m.home, "fallback", |_| {}).unwrap();
    assert_eq!(
        std::fs::read_to_string(state_path(&m.home)).unwrap(),
        before
    );
}

#[test]
fn a_machine_gets_an_id_once_and_keeps_it() {
    let m = machine();
    let first = read(&m.home, "host").unwrap();
    assert_eq!(first.machine.len(), 36);
    assert_eq!(first.label, "host");
    assert_eq!(read(&m.home, "host").unwrap().machine, first.machine);
    let stored = std::fs::read_to_string(state_path(&m.home)).unwrap();
    assert!(
        stored.contains(&first.machine),
        "written at once, not drawn afresh each read: {stored}"
    );
}

#[test]
fn fields_node_does_not_know_are_dropped_as_node_drops_them() {
    let m = machine();
    std::fs::create_dir_all(sync_dir(&m.home)).unwrap();
    std::fs::write(
        state_path(&m.home),
        r#"{"machine":"abc","extra":1,"fsm":{"state":"bogus","failures":"3"}}"#,
    )
    .unwrap();
    let state = update(&m.home, "host", |s| s.last_error = Some("boom".into())).unwrap();
    assert_eq!(
        state.fsm.state,
        FsmState::Off,
        "an unknown state reads as off"
    );
    assert_eq!(
        state.fsm.failures, 3,
        "a number as text reads as Number() does"
    );
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(state_path(&m.home)).unwrap()).unwrap();
    assert!(written.get("extra").is_none());
    assert_eq!(written["lastError"], "boom");
    assert_eq!(
        written.as_object().unwrap().keys().collect::<Vec<_>>(),
        [
            "machine",
            "label",
            "email",
            "session",
            "fsm",
            "pageToken",
            "clock",
            "applied",
            "lastSync",
            "lastError",
            "fingerprint",
            "pending",
            "devices"
        ]
    );
}

#[test]
fn off_forgets_everything_but_the_label_and_the_devices_list_and_changes_the_machine() {
    let mut state = read(&machine().home, "host").unwrap();
    state.email = Some("me@example.com".into());
    state.session = Some("s".into());
    state.fsm.state = FsmState::Idle;
    state.devices = vec![serde_json::json!({"machine": "m"})];
    state.set_agreed(
        "k",
        Agreed {
            h: serde_json::json!([1, 0, "m"]),
            hash: "h".into(),
        },
    );
    state.reset("new-id".into());
    assert_eq!(
        (
            state.machine.as_str(),
            state.email.as_deref(),
            state.session.as_deref()
        ),
        ("new-id", None, None)
    );
    assert!(state.applied.is_empty() && !state.is_on());
    assert_eq!(state.devices.len(), 1);
}

#[test]
fn the_states_that_run_rounds_are_idle_syncing_and_waiting() {
    for (state, runs) in [
        (FsmState::Off, false),
        (FsmState::Idle, true),
        (FsmState::Syncing, true),
        (FsmState::Waiting, true),
        (FsmState::SignedOut, false),
    ] {
        assert_eq!(state.runs(), runs);
        assert_eq!(FsmState::parse(state.as_str()), state);
    }
}
