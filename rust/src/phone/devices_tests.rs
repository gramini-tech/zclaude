use super::super::push::tests::Browser;
use super::*;
use crate::phone::turns::Turn;

const IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) Safari/604.1";

fn home() -> (tempfile::TempDir, Home) {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("cdeck"));
    std::fs::create_dir_all(home.root()).unwrap();
    (dir, home)
}

#[test]
fn a_code_lets_one_device_in_however_it_is_typed_and_not_a_second() {
    let (_dir, home) = home();
    let devices = Devices::of(&home);
    let code = devices.code(1_000).unwrap();
    assert_eq!(code.len(), CODE_LEN);
    let typed = format!(" {}-{} ", code[..4].to_uppercase(), &code[4..]);
    let entered = devices.enter(&typed, IPHONE, 2_000).unwrap().unwrap();
    let (name, csrf) = devices.known(&entered.id, 3_000).unwrap();
    assert_eq!((name.as_str(), &csrf), ("iPhone", &entered.csrf));
    assert!(devices.enter(&code, IPHONE, 3_000).unwrap().is_none());
    assert!(devices.known("another", 3_000).is_none());
}

#[test]
fn a_code_ends_after_its_time_and_after_too_many_wrong_ones() {
    let devices = Devices::default();
    let code = devices.code(0).unwrap();
    assert!(devices.enter(&code, IPHONE, CODE_MS).unwrap().is_none());
    let code = devices.code(0).unwrap();
    for _ in 1..WRONG_MAX {
        assert!(devices.enter("22222222", IPHONE, 1).unwrap().is_none());
    }
    let late = devices.code(0).unwrap();
    for _ in 0..WRONG_MAX {
        assert!(devices.enter("22222222", IPHONE, 1).unwrap().is_none());
    }
    assert!(devices.enter(&code, IPHONE, 1).unwrap().is_none());
    assert!(devices.enter(&late, IPHONE, 1).unwrap().is_none());
}

#[test]
fn a_device_stays_over_a_restart_until_it_was_away_for_long() {
    let (_dir, home) = home();
    let (entered, _) = Devices::of(&home).add(IPHONE, 1_000).unwrap();
    let text = std::fs::read_to_string(home.root().join("devices.json")).unwrap();
    assert!(!text.contains(&entered.id), "the cookie itself is not kept");
    let again = Devices::of(&home);
    let seen = STAYS_MS - 1;
    assert!(again.known(&entered.id, seen).is_some());
    let later = Devices::of(&home);
    assert!(
        later.known(&entered.id, seen + STAYS_MS - 1).is_some(),
        "counted from when it was seen"
    );
    assert!(later.known(&entered.id, seen + 3 * STAYS_MS).is_none());
}

#[cfg(unix)]
#[test]
fn the_file_is_the_owner_s_alone() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_dir, home) = home();
    Devices::of(&home).signer().unwrap();
    let mode = std::fs::metadata(home.root().join("devices.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn devices_have_names_of_their_own_and_one_or_all_are_signed_out() {
    let devices = Devices::default();
    let first = devices.add(IPHONE, 1).unwrap();
    let second = devices.add(IPHONE, 1).unwrap();
    let mac = devices
        .add("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", 1)
        .unwrap();
    assert_eq!(
        [&*first.1, &*second.1, &*mac.1],
        ["iPhone", "iPhone 2", "Mac"]
    );
    assert_eq!(devices.remove(Some("iphone")).unwrap(), 1);
    assert!(devices.known(&first.0.id, 2).is_none());
    assert!(devices.known(&second.0.id, 2).is_some());
    assert_eq!(devices.remove(None).unwrap(), 2);
    assert!(devices.known(&mac.0.id, 2).is_none());
}

#[test]
fn a_device_is_told_until_it_no_longer_wants_to_be_and_the_list_keeps_its_secrets() {
    let (_dir, home) = home();
    let devices = Devices::of(&home);
    let (entered, name) = devices.add(IPHONE, 1).unwrap();
    assert!(devices.told_at().is_empty());
    let at = Browser::new().at("https://push.example.com/send/secret");
    let wish = Wish {
        finished: true,
        quiet: None,
    };
    devices.tell(&name, Some(at.clone()), wish).unwrap();
    assert!(devices.is_reached(&name, &at));
    devices.arrived(&name, Err("403".to_owned()));
    let kept = Devices::of(&home);
    let told = kept.told_at();
    assert_eq!(told[0].at, at);
    assert!(!kept.is_reached(&name, &at), "a first notice is to say so");
    let list = kept.list(Some("iPhone"));
    assert_eq!(list["devices"][0]["finished"], true);
    let text = list.to_string();
    assert!(
        !text.contains("secret") && !text.contains(&at.keys.auth) && !text.contains(&entered.id)
    );
    let one = &list["devices"][0];
    assert_eq!(
        (&one["me"], &one["notices"], &one["fault"]),
        (&json!(true), &json!(true), &json!("403"))
    );
    kept.arrived(&name, Ok(()));
    assert_eq!(kept.list(None)["devices"][0]["fault"], Value::Null);
    kept.tell_no_more(&name).unwrap();
    assert!(kept.told_at().is_empty());
}

#[test]
fn notices_are_signed_with_one_key_for_good() {
    let (_dir, home) = home();
    let key = Devices::of(&home).signer().unwrap().public;
    assert_eq!(Devices::of(&home).signer().unwrap().public, key);
}

#[test]
fn what_cannot_be_written_is_not_so() {
    let (_dir, home) = home();
    let devices = Devices::of(&home);
    std::fs::remove_dir_all(home.root()).unwrap();
    std::fs::write(home.root(), "in the way").unwrap();
    assert!(devices.add(IPHONE, 1).is_err());
    assert_eq!(devices.list(None)["devices"], json!([]));
}

#[test]
fn each_device_has_its_own_turn_and_one_turned_on_anew_starts_afresh() {
    let (_dir, home) = home();
    let devices = Devices::of(&home);
    let at = || Some(Browser::new().at("https://push.example.com/send/1"));
    let on = |name: &str| devices.tell(name, at(), Wish::default()).unwrap();
    for _ in 0..2 {
        let (_, name) = devices.add(IPHONE, 1).unwrap();
        on(&name);
    }
    let took = || {
        let mut held = Vec::new();
        let turn = |_: &Wish, told: Option<&BTreeSet<String>>| {
            let mut told = told.cloned().unwrap_or_default();
            told.insert(format!("ask/{}", told.len()));
            Turn {
                told,
                next_ms: Some(5),
                ..Turn::default()
            }
        };
        assert_eq!(devices.turns(turn).unwrap().1, Some(5));
        let file = store::read_json(&home.root().join("devices.json"));
        let store::Read::Json(file) = file else {
            panic!("{file:?}")
        };
        for one in file["devices"].as_array().unwrap() {
            held.push(one["told"].as_array().unwrap().len());
        }
        held
    };
    assert_eq!(took(), [1, 1]);
    on("iPhone");
    assert_eq!(took(), [2, 2], "it wants something else, and no more");
    devices.tell_no_more("iPhone").unwrap();
    on("iPhone");
    assert_eq!(took(), [1, 3]);
}
