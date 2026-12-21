//! Adding a Google profile, through the accounts API as the command line does.

use serde_json::{Value, json};

use crate::accounts::store;
use crate::accounts::test_support::{Scratch, call};
use crate::model::api::ErrorKind;
use crate::model::keychain::SystemKeychain;
use crate::model::registry::Registry;
use crate::providers::{Billing, ProviderId, driver};

const KEY: &str = "AIzaSyFAKE-test-key-not-real-0123456789";

fn add(scratch: &Scratch, name: &str, extra: &Value) -> Result<Value, (ErrorKind, String)> {
    let mut body = json!({
        "name": name, "provider": "google", "project": "research-aaa-111", "apiKey": KEY,
    });
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let (reply, _) = call(scratch, "POST", "profiles", body);
    reply.map_err(|e| (e.kind, e.message))
}

fn registry(scratch: &Scratch) -> Registry {
    crate::accounts::support::registry(&scratch.home)
}

#[test]
fn a_google_profile_is_added_with_its_key_project_and_declared_limits() {
    let scratch = Scratch::new();
    let limits =
        json!({"plan": "credits", "monthlyUsd": 10, "rolloverMonths": 12, "requestsPerDay": 1000});
    let made = add(
        &scratch,
        "research",
        &json!({"limits": limits, "email": "Owner@Example.com"}),
    )
    .unwrap();
    let profile = &made["profile"];
    assert_eq!(profile["provider"], "google");
    assert_eq!(profile["identity"], "google:research-aaa-111");
    assert_eq!(profile["limits"], limits);
    assert_eq!(
        profile["roles"],
        json!(["researcher"]),
        "research only to begin with"
    );
    assert!(
        profile.get("login").is_none(),
        "no config directory, no Claude Code login"
    );
    assert_eq!(
        made["location"], "file",
        "the scratch home has no secure store"
    );
    assert!(
        made["warnings"].as_array().unwrap().is_empty(),
        "a paid plan has nothing to warn about: {made}"
    );
    // The key is in the store the router reads, the project's email beside it.
    let reg = registry(&scratch);
    let kept = store::load_key(&scratch.home, "research", &scratch.env, &SystemKeychain)
        .unwrap()
        .unwrap();
    assert_eq!(kept.api_key, KEY);
    assert_eq!(kept.email, "owner@example.com");
    // The driver reads the billing off what the registry kept.
    let declared = Value::Object(reg.get("research").unwrap().limits.clone().unwrap());
    assert_eq!(
        driver(ProviderId::Google).billing(&declared),
        Billing::Credits {
            monthly_usd: 10.0,
            rollover_months: 12
        }
    );
    assert_eq!(
        crate::accounts::list::usage_key(reg.get("research").unwrap(), None),
        "google:research-aaa-111",
        "the project is the account"
    );
}

#[cfg(unix)]
#[test]
fn the_key_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    add(&scratch, "g", &json!({})).unwrap();
    let file = store::credentials_file(&scratch.home.profile_root("g").unwrap());
    assert_eq!(
        std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn a_free_profile_is_warned_about_training_and_an_absent_limits_object_is_free() {
    let scratch = Scratch::new();
    let made = add(&scratch, "free", &json!({})).unwrap();
    let warnings = made["warnings"].to_string();
    assert!(
        warnings.contains("training") && warnings.contains("repository"),
        "{warnings}"
    );
    assert!(made["profile"].get("limits").is_none());
    let reg = registry(&scratch);
    assert_eq!(
        driver(ProviderId::Google).billing(&Value::Null),
        Billing::Free
    );
    assert!(reg.get("free").is_some());
}

#[test]
fn what_would_quietly_become_free_is_refused_where_it_is_typed_and_leaves_nothing() {
    let scratch = Scratch::new();
    let cases = [
        (json!({"limits": {"plan": "metered"}}), "daily budget"),
        (json!({"limits": {"plan": "credits"}}), "monthly credit"),
        (
            json!({"limits": {"plan": "gold"}}),
            "not free, metered or credits",
        ),
        (
            json!({"limits": {"plan": "free", "dailyBudget": 3}}),
            "no field",
        ),
        (json!({"limits": "free"}), "object"),
        (json!({"project": "Bad Project"}), "GCP project"),
        (json!({"project": ""}), "GCP project"),
        (json!({"apiKey": "  "}), "API key"),
    ];
    for (extra, word) in cases {
        let (kind, message) = add(&scratch, "bad", &extra).unwrap_err();
        assert_eq!(kind, ErrorKind::Invalid, "{message}");
        assert!(message.contains(word), "{word}: {message}");
    }
    assert!(registry(&scratch).get("bad").is_none(), "no profile");
    assert!(
        !scratch.home.profile_root("bad").unwrap().exists(),
        "no key left behind"
    );
}

#[test]
fn one_project_is_one_profile_and_a_name_is_taken_once() {
    let scratch = Scratch::new();
    add(&scratch, "first", &json!({})).unwrap();
    let (kind, message) = add(&scratch, "second", &json!({})).unwrap_err();
    assert_eq!(kind, ErrorKind::Invalid);
    assert!(
        message.contains("\"first\" already holds project research-aaa-111"),
        "{message}"
    );
    assert!(add(&scratch, "second", &json!({"project": "research-bbb-222"})).is_ok());
    let (kind, _) = add(&scratch, "first", &json!({"project": "research-ccc-333"})).unwrap_err();
    assert_eq!(kind, ErrorKind::Invalid, "the name is taken");
}

#[test]
fn two_free_projects_of_one_google_account_are_warned_about_and_paid_ones_are_not() {
    let scratch = Scratch::new();
    add(&scratch, "one", &json!({"email": "me@example.com"})).unwrap();
    let second = add(
        &scratch,
        "two",
        &json!({"project": "research-bbb-222", "email": "ME@example.com"}),
    )
    .unwrap();
    let said = |made: &Value, what: &str| {
        made["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains(what))
    };
    assert!(
        said(&second, "\"one\" is also a free project of me@example.com"),
        "{second}"
    );
    let other = add(
        &scratch,
        "three",
        &json!({"project": "research-ccc-333", "email": "someone@example.com"}),
    )
    .unwrap();
    assert!(!said(&other, "also a free project"));
    let paid = add(
        &scratch,
        "paid",
        &json!({"project": "research-ddd-444", "email": "me@example.com", "limits": {"plan": "metered", "dailyBudgetUsd": 5}}),
    )
    .unwrap();
    assert!(paid["warnings"].as_array().unwrap().is_empty(), "{paid}");
}

#[test]
fn replacing_a_key_keeps_the_stated_email_and_removing_the_profile_takes_the_key_away() {
    let scratch = Scratch::new();
    add(&scratch, "g", &json!({"email": "me@example.com"})).unwrap();
    let (reply, _) = call(
        &scratch,
        "POST",
        "profiles/g/login",
        json!({"key": {"apiKey": "AIzaSyFAKE-second-key-not-real-0000", "source": "manual"}}),
    );
    reply.unwrap();
    let kept = store::load_key(&scratch.home, "g", &scratch.env, &SystemKeychain)
        .unwrap()
        .unwrap();
    assert_eq!(kept.api_key, "AIzaSyFAKE-second-key-not-real-0000");
    assert_eq!(kept.email, "me@example.com");
    let (reply, _) = call(&scratch, "DELETE", "profiles/g", json!({}));
    reply.unwrap();
    assert!(registry(&scratch).get("g").is_none());
    assert!(
        !scratch.home.profile_root("g").unwrap().exists(),
        "the key and its folder are gone"
    );
}

#[test]
fn account_add_offers_google() {
    assert!(crate::accounts::cmd_add::addable().contains(&"google"));
    assert_eq!(
        crate::accounts::cmd_add::parse_provider(Some("google")).unwrap(),
        Some(ProviderId::Google)
    );
}
