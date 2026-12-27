//! The Z.ai sign-in's shapes: what counts as a callback, which organization and
//! project hold the key, and what the macOS scheme handler does (never run for real).

use serde_json::json;

use crate::accounts::zai::api::pick_org_project;
#[cfg(unix)]
use crate::accounts::zai::native::is_managed_journal;
use crate::accounts::zai::native::{callback_apple_script, restore_target};
use crate::accounts::zai::oauth::parse_callback;
use crate::model::js::encode_uri_component as encode;

#[test]
fn a_callback_is_a_redirect_a_query_a_pair_or_a_bare_code() {
    let state = "abc";
    let url = "zcode://zai-auth/callback?code=c1&state=abc";
    assert_eq!(
        parse_callback(url, state).unwrap(),
        Some(("c1".into(), "abc".into()))
    );
    assert_eq!(
        parse_callback("https://x.test/cb?code=c%202&state=abc", state).unwrap(),
        Some(("c 2".into(), "abc".into()))
    );
    assert_eq!(
        parse_callback("code=c3&state=abc", state).unwrap(),
        Some(("c3".into(), "abc".into()))
    );
    assert_eq!(
        parse_callback("c4#abc", state).unwrap(),
        Some(("c4".into(), "abc".into()))
    );
    assert_eq!(
        parse_callback("  c5  ", state).unwrap(),
        Some(("c5".into(), "abc".into()))
    );
    assert_eq!(parse_callback("", state).unwrap(), None);
}

#[test]
fn a_callback_from_another_attempt_or_a_hostile_error_is_refused() {
    let wrong = parse_callback("zcode://zai-auth/callback?code=c&state=zzz", "abc").unwrap_err();
    assert_eq!(wrong.code, crate::model::cli::exit::AUTH);
    assert!(wrong.message.contains("state mismatch"));
    let elsewhere = parse_callback("zcode://other/x?code=c", "abc").unwrap_err();
    assert!(
        elsewhere
            .message
            .contains("is not the Z.ai zcode://zai-auth/callback redirect")
    );
    let failed = parse_callback(
        "zcode://zai-auth/callback?error_description=denied%01%1b[2J",
        "abc",
    )
    .unwrap_err();
    assert_eq!(
        failed.message, "Z.ai authorization failed: denied  [2J",
        "control characters become spaces"
    );
    assert!(
        parse_callback("http://[", "abc")
            .unwrap_err()
            .message
            .contains("not a valid URL")
    );
    assert!(
        parse_callback("zcode://zai-auth/callback?state=abc", "abc")
            .unwrap_err()
            .message
            .contains("does not contain an authorization code")
    );
}

#[test]
fn the_default_organization_and_project_are_picked_as_zcode_does() {
    let customer = json!({ "organizations": [
        { "organizationName": "Acme", "projects": [{ "projectName": "p" }] },
        { "isDefault": true, "organizationId": 7, "projects": [{ "projectName": "默认项目", "projectId": "pj" }, { "projectName": "z" }] },
    ]});
    assert_eq!(pick_org_project(&customer), Some(("7".into(), "pj".into())));
    assert_eq!(pick_org_project(&json!({ "organizations": [] })), None);
    assert_eq!(
        pick_org_project(
            &json!({ "organizations": [{ "id": "o", "projects": [{ "name": "no id" }] }] })
        ),
        None
    );
}

#[test]
fn an_id_is_encoded_as_a_path_segment() {
    assert_eq!(encode("a-b_c.d~e/f g"), "a-b_c.d~e%2Ff%20g");
    assert_eq!(encode("默认"), "%E9%BB%98%E8%AE%A4");
}

#[test]
fn a_stale_handler_is_restored_only_when_it_was_someone_real_s() {
    assert_eq!(restore_target(""), "none");
    assert_eq!(restore_target("dev.cdeck.oauth-callback.abc"), "none");
    assert_eq!(restore_target("dev.omp.oauth-callback.x"), "none");
    assert_eq!(restore_target("com.real.app"), "com.real.app");
}

/// Only macOS has the app that such an entry is about.
#[cfg(unix)]
#[test]
fn only_our_own_journal_entries_are_trusted() {
    let home = std::path::Path::new("/Users/u");
    let ours = json!({ "appPath": "/Users/u/Applications/cdeck OAuth Callback 0123456789.app", "bundleId": "dev.cdeck.oauth-callback.0123456789", "pid": 12, "previousHandler": "", "scheme": "zcode" });
    assert!(is_managed_journal(&ours, home));
    let outside = json!({ "appPath": "/Applications/System.app", "bundleId": "dev.cdeck.oauth-callback.x", "pid": 1, "previousHandler": "", "scheme": "zcode" });
    assert!(
        !is_managed_journal(&outside, home),
        "a path outside ~/Applications is never deleted"
    );
    let foreign = json!({ "appPath": "/Users/u/Applications/cdeck OAuth Callback 0123456789.app", "bundleId": "com.other", "pid": 1, "previousHandler": "", "scheme": "zcode" });
    assert!(!is_managed_journal(&foreign, home));
}

#[test]
fn the_callback_app_writes_the_url_and_puts_the_previous_handler_back() {
    let lines = callback_apple_script("/tmp/cdeck-oauth-x/callback.url", "zcode", "com.real.app");
    assert_eq!(lines.first().unwrap(), "on open location theURL");
    assert!(
        lines
            .iter()
            .any(|l| l
                .contains("set outputFile to POSIX file \"/tmp/cdeck-oauth-x/callback.url\""))
    );
    let restore = lines
        .iter()
        .find(|l| l.starts_with("do shell script"))
        .unwrap();
    assert!(
        restore.contains("LSSetDefaultHandlerForURLScheme") && restore.contains("com.real.app"),
        "{restore}"
    );
    assert_eq!(lines.last().unwrap(), "end open location");
    let cleared = callback_apple_script("/tmp/c", "zcode", "");
    assert!(cleared.iter().any(|l| l.ends_with("'none'\"")));
}
