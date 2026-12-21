//! Judging a sign-in: the three refusals, the accept, and the undo over the API.

use serde_json::json;

use crate::accounts::api_login::judge;
use crate::accounts::test_support::{Scratch, add, call, put};
use crate::model::registry::{Binding, Profile};

fn profile(account: Option<Binding>) -> Profile {
    let entry = json!({ "name": "work", "provider": "anthropic", "login": {
        "dir": "/p/home", "share": { "config": true, "history": true },
        "account": account.map(|a| json!({
            "accountUuid": a.account_uuid, "organizationUuid": a.organization_uuid,
            "email": a.email, "organization": a.organization })) } });
    Profile::from_value("work", &entry).unwrap()
}

fn binding(account: &str, org: &str) -> Binding {
    Binding::from_value(
        &json!({ "accountUuid": account, "organizationUuid": org, "email": "me@example.com" }),
    )
    .unwrap()
}

#[test]
fn a_sign_in_that_names_no_account_is_refused() {
    let (ok, why, fix) = judge(&profile(None), "/p/home", None, None);
    assert!(!ok);
    assert!(
        why.contains("/p/home/.claude.json names no account"),
        "{why}"
    );
    assert_eq!(
        fix.as_deref(),
        Some("Run `zclaude account login work` again.")
    );
}

#[test]
fn a_sign_in_onto_another_profiles_account_is_refused() {
    let (ok, why, fix) = judge(
        &profile(None),
        "/p/home",
        Some(&binding("a", "o")),
        Some("other"),
    );
    assert!(!ok);
    assert!(why == "me@example.com is already \"other\"", "{why}");
    assert!(fix.unwrap().contains("share one quota"));
}

#[test]
fn a_sign_in_onto_another_account_than_the_profile_is_for_is_refused() {
    let bound = profile(Some(binding("a", "o")));
    let (ok, why, fix) = judge(&bound, "/p/home", Some(&binding("a", "o2")), None);
    assert!(!ok);
    assert!(
        why.contains("\"work\" is for me@example.com, and that sign-in landed on me@example.com"),
        "{why}"
    );
    assert!(fix.unwrap().contains("One address can hold two accounts"));
}

#[test]
fn a_sign_in_onto_the_accounts_own_profile_is_accepted_whether_bound_or_not() {
    assert!(judge(&profile(None), "/p/home", Some(&binding("a", "o")), None).0);
    assert!(
        judge(
            &profile(Some(binding("a", "o"))),
            "/p/home",
            Some(&binding("a", "o")),
            None
        )
        .0
    );
}

fn identity(account: &str, org: &str) -> serde_json::Value {
    json!({ "emailAddress": "me@example.com", "accountUuid": account, "organizationUuid": org, "organizationName": "Example Inc" })
}

#[test]
fn a_sign_in_that_landed_on_the_wrong_account_is_undone_over_the_api() {
    let scratch = Scratch::new();
    let record = add(&scratch, "work", "anthropic", &json!({}));
    let dir = crate::accounts::test_support::Scratch::new;
    let _ = dir;
    let dir = record["login"]["dir"].as_str().unwrap().to_owned();
    // The profile was bound to a/o and holds that login.
    let (bound, _) = call(&scratch, "PATCH", "profiles/work", json!({}));
    let _ = bound;
    let mut registry = crate::accounts::support::registry(&scratch.home);
    let patch = json!({ "account": { "accountUuid": "a", "organizationUuid": "o", "boundAt": "2026-12-01T00:00:00.000Z" } });
    registry.patch("work", &patch).unwrap();
    crate::accounts::create::save_registry(&scratch.home, &registry).unwrap();
    crate::accounts::identity::write_identity_block(&dir, Some(&identity("a", "o"))).unwrap();
    put(
        &std::path::Path::new(&dir).join(".credentials.json"),
        "{\"claudeAiOauth\":{\"accessToken\":\"old\"}}",
    );

    let (begun, _) = call(
        &scratch,
        "POST",
        "profiles/work/login",
        json!({ "step": "begin" }),
    );
    let handle = begun
        .unwrap()
        .get("handle")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    // The browser flow landed on the other organisation under the same address.
    crate::accounts::identity::write_identity_block(&dir, Some(&identity("a", "o2"))).unwrap();
    put(
        &std::path::Path::new(&dir).join(".credentials.json"),
        "{\"claudeAiOauth\":{\"accessToken\":\"wrong\"}}",
    );
    let (finished, _) = call(
        &scratch,
        "POST",
        "profiles/work/login",
        json!({ "step": "finish", "handle": handle }),
    );
    let finished = finished.unwrap();
    assert_eq!(finished.get("ok"), Some(&json!(false)));
    assert_eq!(finished.get("restored"), Some(&json!(true)));
    assert_eq!(finished.get("hadLogin"), Some(&json!(true)));
    let config = std::fs::read_to_string(std::path::Path::new(&dir).join(".claude.json")).unwrap();
    assert!(
        config.contains("\"organizationUuid\": \"o\"") && !config.contains("o2"),
        "its own identity is back"
    );
    assert!(
        std::fs::read_to_string(std::path::Path::new(&dir).join(".credentials.json"))
            .unwrap()
            .contains("old")
    );
    // The handle is spent: a second finish is refused.
    let (again, _) = call(
        &scratch,
        "POST",
        "profiles/work/login",
        json!({ "step": "finish", "handle": handle }),
    );
    assert!(again.is_err());
}

#[test]
fn a_sign_in_onto_the_right_account_binds_the_profile_and_keeps_a_shadow() {
    let scratch = Scratch::new();
    let record = add(&scratch, "fresh", "anthropic", &json!({}));
    let dir = record["login"]["dir"].as_str().unwrap().to_owned();
    let (begun, _) = call(
        &scratch,
        "POST",
        "profiles/fresh/login",
        json!({ "step": "begin" }),
    );
    let handle = begun
        .unwrap()
        .get("handle")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    crate::accounts::identity::write_identity_block(&dir, Some(&identity("a", "o"))).unwrap();
    put(
        &std::path::Path::new(&dir).join(".credentials.json"),
        "{\"claudeAiOauth\":{\"accessToken\":\"new\"}}",
    );
    let (finished, events) = call(
        &scratch,
        "POST",
        "profiles/fresh/login",
        json!({ "step": "finish", "handle": handle }),
    );
    let finished = finished.unwrap();
    assert_eq!(finished.get("ok"), Some(&json!(true)));
    assert_eq!(finished.get("bound"), Some(&json!(true)));
    assert_eq!(finished.get("as").unwrap(), "me@example.com · Example Inc");
    assert_eq!(events.first().unwrap().get("kind").unwrap(), "profiles");
    let registry = crate::accounts::support::registry(&scratch.home);
    assert_eq!(
        registry
            .get("fresh")
            .unwrap()
            .account()
            .unwrap()
            .account_key(),
        "a/o"
    );
    assert!(
        crate::accounts::shadow::file(&scratch.home, &dir).exists(),
        "the shadow of its own login is kept"
    );
}

#[test]
fn a_login_that_never_finished_leaves_the_profile_as_it_was() {
    let scratch = Scratch::new();
    let record = add(&scratch, "p", "anthropic", &json!({}));
    let dir = record["login"]["dir"].as_str().unwrap().to_owned();
    crate::accounts::identity::write_identity_block(&dir, Some(&identity("a", "o"))).unwrap();
    let before = std::fs::read_to_string(std::path::Path::new(&dir).join(".claude.json")).unwrap();
    let (begun, _) = call(
        &scratch,
        "POST",
        "profiles/p/login",
        json!({ "step": "begin" }),
    );
    let handle = begun
        .unwrap()
        .get("handle")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let (abandoned, _) = call(
        &scratch,
        "POST",
        "profiles/p/login",
        json!({ "step": "abandon", "handle": handle }),
    );
    assert_eq!(abandoned.unwrap().get("abandoned"), Some(&json!(true)));
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&dir).join(".claude.json")).unwrap(),
        before
    );
}
