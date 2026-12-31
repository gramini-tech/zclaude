use serde_json::json;

use super::*;
use crate::fleet::entries::Kind::{Active, ApiKey, Login, Member, Pin, Profile, Router};
use crate::fleet::keys::Keys;
use crate::fleet::members;
use crate::model::paths::Home;

fn entries(all: &[(Key, Value)]) -> Entries {
    let mut entries = Entries::default();
    for (key, value) in all {
        let value = Some(value.clone()).filter(|value| !value.is_null());
        entries.put(key.clone(), value, "m", 1);
    }
    entries
}

fn person(who: &str) -> Value {
    json!({ "provider": "anthropic", "login": { "account": {
        "accountUuid": who, "organizationUuid": "o" } } })
}

#[test]
fn a_machine_brings_its_accounts_and_none_twice_or_in_the_place_of_another() {
    let key = |of: &str| json!({ "apiKey": of, "email": of });
    let name = |label: &str| Some(label.to_owned());
    let me = member("Desk-Two.local");
    let id = me.id().unwrap();
    let mine = entries(&[
        (Member.of(id), json!(me)),
        (Profile.of("job"), person("1")),
        (Profile.of("work"), person("2")),
        (
            Profile.of("grok"),
            json!({ "provider": "xai", "identity": "xai:me" }),
        ),
        (Login.of("grok"), json!("mine")),
        (Profile.of("glm"), json!({ "provider": "zai" })),
        (ApiKey.of("glm"), key("b")),
        (Profile.of("old"), person("3")),
        (Profile.of("new"), person("4")),
        (Active.alone(), json!("job")),
        (Pin.of("~/a"), json!("work")),
        (Pin.of("~/b"), json!("glm")),
        (Router.alone(), json!({ "mine": 1 })),
    ]);
    let theirs = entries(&[
        (Profile.of("work"), person("1")),
        (
            Profile.of("chat"),
            json!({ "provider": "xai", "identity": "xai:me" }),
        ),
        (Profile.of("glm"), json!({ "provider": "zai" })),
        (ApiKey.of("glm"), key("a")),
        (Profile.of("old"), Value::Null),
        (Pin.of("~/b"), json!("work")),
        (Router.alone(), json!({ "theirs": 1 })),
    ]);
    let along = mine.brought_to(&theirs);
    let has: Vec<String> = along.0.keys().map(ToString::to_string).collect();
    let wanted = [
        "profile/glm-desk-two",
        "profile/new",
        "profile/work-desk-two",
        // The fleet had this account without a sign-in.
        "login/chat",
        "api-key/glm-desk-two",
        "pin/~/a",
        "active",
    ];
    assert_eq!(has, wanted);
    let says = |key: Key| along.get::<String>(&key);
    assert_eq!(says(Active.alone()), name("work"));
    assert_eq!(says(Pin.of("~/a")), name("work-desk-two"));
    assert_eq!(along.account("glm-desk-two"), name("zai:b"));
}

fn member(label: &str) -> members::Member {
    let dir = tempfile::tempdir().unwrap();
    let keys = Keys::of(&Home::at(dir.path())).unwrap();
    members::Member::first(&keys, label.to_owned(), 1)
}

#[test]
fn a_machine_s_name_is_a_part_of_an_account_s() {
    assert_eq!(tag("MacBook-Pro.local"), "macbook-pro");
    assert_eq!(tag("Ana's desk"), "ana-s-desk");
    assert_eq!(tag("..."), "here");
}
