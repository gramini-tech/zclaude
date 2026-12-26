//! The usage lookup against a local server standing in for Anthropic's endpoint,
//! checked against the cache file Node's own `usageForAll` wrote for the same answer.

use std::path::Path;

use crate::model::testkit::{Answer, http_server};

use crate::model::credentials::Login;
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

use super::fetch::Endpoints;
use super::lookup::{Record, Source, Sources, for_all};

const NOW: f64 = 1_797_757_200_000.0;
const RESPONSE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/ops/usage-response.json"
));
const NODE_OK: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/ops/usage.ok.json"
));
const NODE_THROTTLED: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/ops/usage.throttled.json"
));

/// A server answering every request with the same reply (status line, `Name: value\r\n`
/// headers, body); returns its usage endpoint's URL.
fn serve(status: &str, headers: &str, body: &'static str, _count: usize) -> String {
    let code: u16 = status.split_whitespace().next().unwrap().parse().unwrap();
    let headers: Vec<(String, String)> = headers
        .split("\r\n")
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let (base, _) = http_server(move |_| {
        headers
            .iter()
            .fold(Answer::status(code, body), |answer, (k, v)| {
                answer.with_header(k, v)
            })
    });
    format!("{base}/api/oauth/usage")
}

struct World {
    _dir: tempfile::TempDir,
    home: Home,
    env: Env,
    record: Record,
}

/// A home with one signed-in profile ("work", account a-1/o-1), its login a plaintext file.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("home"));
    let profile = dir.path().join("work-home");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(
        profile.join(".claude.json"),
        r#"{"oauthAccount":{"accountUuid":"a-1","organizationUuid":"o-1","emailAddress":"me@example.com"}}"#,
    )
    .unwrap();
    let expires = 1_797_757_200_000_u64 + 3_600_000;
    std::fs::write(
        profile.join(".credentials.json"),
        format!(r#"{{"claudeAiOauth":{{"accessToken":"tok-test","refreshToken":"ref-test","expiresAt":{expires}}}}}"#),
    )
    .unwrap();
    let record = Record {
        name: "work".into(),
        source: Source::Anthropic {
            login: Login::Profile {
                canonical_dir: profile.to_string_lossy().into_owned(),
            },
            identity_file: profile.join(".claude.json"),
            bound: None,
        },
    };
    World {
        _dir: dir,
        home,
        env: Env::from_pairs([("CDECK_NO_KEYCHAIN", "1")]),
        record,
    }
}

fn run(w: &World, url: &str, force: bool, now: f64) -> Vec<(String, Value)> {
    let no_zai = |_: &str| Err("no key".to_owned());
    let sources = Sources {
        env: &w.env,
        endpoints: Endpoints {
            anthropic_usage: url.to_owned(),
            zai_quota: String::new(),
        },
        zai_key: &no_zai,
    };
    for_all(
        &w.home,
        std::slice::from_ref(&w.record),
        &sources,
        now,
        force,
    )
}

fn cache(w: &World) -> String {
    std::fs::read_to_string(w.home.usage()).unwrap()
}

#[test]
fn a_lookup_files_the_reading_in_the_bytes_node_files_it() {
    let w = world();
    let url = serve("200 OK", "Content-Type: application/json\r\n", RESPONSE, 1);
    let found = run(&w, &url, false, NOW);
    assert_eq!(cache(&w), NODE_OK);
    let reading = &found.first().unwrap().1;
    assert_eq!(reading.get("state"), Some(&json!("ok")));
    assert_eq!(reading.get("account"), Some(&json!("a-1/o-1")));
    assert_eq!(reading.pointer("/fiveHour/pct"), Some(&json!(42.5)));
}

#[test]
fn a_429_is_filed_with_the_endpoints_own_retry_after_as_node_files_it() {
    let w = world();
    let url = serve("429 Too Many Requests", "Retry-After: 90\r\n", "{}", 1);
    let found = run(&w, &url, false, NOW);
    assert_eq!(cache(&w), NODE_THROTTLED);
    assert_eq!(
        found.first().unwrap().1.get("state"),
        Some(&json!("throttled"))
    );
}

#[test]
fn a_second_call_within_the_poll_is_served_from_the_cache_without_asking() {
    let w = world();
    let url = serve("200 OK", "", RESPONSE, 1);
    run(&w, &url, false, NOW);
    let dead_url = "http://127.0.0.1:9/never";
    let again = run(&w, dead_url, false, NOW + 60_000.0);
    assert_eq!(again.first().unwrap().1.get("state"), Some(&json!("ok")));
    assert_eq!(
        again.first().unwrap().1.pointer("/fiveHour/pct"),
        Some(&json!(42.5))
    );
}

#[test]
fn a_failed_lookup_after_a_good_one_keeps_the_numbers_stale() {
    let w = world();
    run(&w, &serve("200 OK", "", RESPONSE, 1), false, NOW);
    // Forced, so the poll interval does not hold it; the endpoint is unreachable.
    let later = run(&w, "http://127.0.0.1:9/never", true, NOW + 400_000.0);
    let reading = &later.first().unwrap().1;
    assert_eq!(reading.get("state"), Some(&json!("stale")));
    assert_eq!(reading.pointer("/fiveHour/pct"), Some(&json!(42.5)));
}

#[test]
fn an_expired_token_is_reported_not_refreshed() {
    let w = world();
    let Source::Anthropic { identity_file, .. } = &w.record.source else {
        return;
    };
    let dir = identity_file.parent().unwrap();
    std::fs::write(
        dir.join(".credentials.json"),
        r#"{"claudeAiOauth":{"accessToken":"old","refreshToken":"r","expiresAt":1000}}"#,
    )
    .unwrap();
    let found = run(&w, "http://127.0.0.1:9/never", false, NOW);
    assert_eq!(
        found.first().unwrap().1.get("state"),
        Some(&json!("stale-token"))
    );
    assert_eq!(
        std::fs::read_to_string(dir.join(".credentials.json")).unwrap(),
        r#"{"claudeAiOauth":{"accessToken":"old","refreshToken":"r","expiresAt":1000}}"#,
        "the login file is never written"
    );
}

#[test]
fn a_signed_out_slot_says_so_and_one_without_a_file_is_unauthorized() {
    let w = world();
    let Source::Anthropic { identity_file, .. } = &w.record.source else {
        return;
    };
    let dir = identity_file.parent().unwrap();
    std::fs::remove_file(dir.join(".credentials.json")).unwrap();
    let found = run(&w, "http://127.0.0.1:9/never", false, NOW);
    assert_eq!(
        found.first().unwrap().1.get("state"),
        Some(&json!("unauthorized"))
    );
    assert!(
        Path::new(&w.home.usage()).exists(),
        "a definite answer is cached"
    );
}

#[test]
fn two_names_on_one_account_share_one_lookup() {
    let w = world();
    let twin = Record {
        name: "twin".into(),
        source: w.record.source.clone(),
    };
    let url = serve("200 OK", "", RESPONSE, 1);
    let no_zai = |_: &str| Err("no key".to_owned());
    let sources = Sources {
        env: &w.env,
        endpoints: Endpoints {
            anthropic_usage: url,
            zai_quota: String::new(),
        },
        zai_key: &no_zai,
    };
    let found = for_all(&w.home, &[w.record.clone(), twin], &sources, NOW, false);
    assert_eq!(found.len(), 2);
    assert_eq!(found.first().map(|f| &f.1), found.get(1).map(|f| &f.1));
    assert_eq!(found.first().unwrap().1.get("state"), Some(&json!("ok")));
}

#[test]
fn an_account_is_read_by_the_login_that_still_serves() {
    let (w, old) = (world(), world());
    let Source::Anthropic { identity_file, .. } = &old.record.source else {
        return;
    };
    let file = identity_file.with_file_name(".credentials.json");
    let mut default = old.record.clone();
    default.name = "claude".into();
    let url = serve("200 OK", "", RESPONSE, 1);
    let no_zai = |_: &str| Err("no key".to_owned());
    let sources = Sources {
        env: &w.env,
        endpoints: Endpoints {
            anthropic_usage: url,
            zai_quota: String::new(),
        },
        zai_key: &no_zai,
    };
    let state = |records: &[Record]| {
        for_all(&w.home, records, &sources, NOW, true)
            .iter()
            .map(|(_, reading)| reading["state"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let ran_out = r#"{"claudeAiOauth":{"accessToken":"old","refreshToken":"r","expiresAt":1000}}"#;
    std::fs::write(&file, ran_out).unwrap();
    // On its own it says why it cannot be read; beside a login that serves, that one answers.
    assert_eq!(state(std::slice::from_ref(&default)), ["stale-token"]);
    std::fs::remove_file(w.home.usage()).unwrap();
    assert_eq!(state(&[default, w.record.clone()]), ["ok", "ok"]);
}

#[test]
fn a_zai_profile_is_read_with_its_key_and_the_worst_limit_per_window() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("home"));
    let body = r#"{"data":{"level":"pro","limits":[{"type":"TOKENS_LIMIT","unit":3,"percentage":33,"nextResetTime":1797760000000},{"type":"TIME_LIMIT","unit":3,"percentage":12},{"type":"TOKENS_LIMIT","unit":6,"percentage":55}]}}"#;
    let url = serve("200 OK", "", body, 1);
    let record = Record {
        name: "chinese".into(),
        source: Source::Zai,
    };
    let key = |name: &str| {
        if name == "chinese" {
            Ok("zai-key".to_owned())
        } else {
            Err("no".to_owned())
        }
    };
    let env = Env::default();
    let sources = Sources {
        env: &env,
        endpoints: Endpoints {
            anthropic_usage: String::new(),
            zai_quota: url,
        },
        zai_key: &key,
    };
    let found = for_all(&home, &[record], &sources, NOW, false);
    let reading = &found.first().unwrap().1;
    assert_eq!(reading.get("account"), Some(&json!("zai:chinese")));
    assert_eq!(
        reading.pointer("/fiveHour"),
        Some(&json!({"pct": 33, "resetsAt": 1_797_760_000_000_i64}))
    );
    assert_eq!(reading.pointer("/weekly/pct"), Some(&json!(55)));
    assert!(
        std::fs::read_to_string(home.usage())
            .unwrap()
            .contains("\"zai:chinese\"")
    );
}

#[test]
fn a_zai_profile_without_a_key_is_unauthorized_and_one_that_is_down_is_offline() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("home"));
    let record = Record {
        name: "chinese".into(),
        source: Source::Zai,
    };
    let env = Env::default();
    let none = |_: &str| Err("no key".to_owned());
    let down = Sources {
        env: &env,
        endpoints: Endpoints {
            anthropic_usage: String::new(),
            zai_quota: "http://127.0.0.1:9/q".into(),
        },
        zai_key: &none,
    };
    let found = for_all(&home, std::slice::from_ref(&record), &down, NOW, false);
    assert_eq!(
        found.first().unwrap().1.get("state"),
        Some(&json!("unauthorized"))
    );
    let key = |_: &str| Ok("k".to_owned());
    let offline = Sources {
        zai_key: &key,
        ..down
    };
    let found = for_all(&home, &[record], &offline, NOW + 1_000_000.0, true);
    assert_eq!(
        found.first().unwrap().1.get("state"),
        Some(&json!("offline"))
    );
}
#[test]
fn a_retry_after_date_is_read_like_a_count_of_seconds() {
    let at = std::time::SystemTime::now() + std::time::Duration::from_secs(120);
    let url = serve(
        "429 Too Many Requests",
        &format!("Retry-After: {}\r\n", httpdate::fmt_http_date(at)),
        "{}",
        1,
    );
    let failed = crate::providers::driver(crate::providers::ProviderId::Anthropic)
        .poll(
            Some(&url),
            &crate::providers::Credential::Secret("tok".into()),
        )
        .unwrap_err();
    let ms = failed.retry_after_ms.unwrap();
    assert!(
        (100_000.0..=120_000.0).contains(&ms),
        "Retry-After as a date gave {ms} ms"
    );
}

/// A login made by `cdeck sync login` has its credential but no `oauthAccount` block: its
/// numbers are filed under the account the profile is bound to, where the ranking reads them,
/// never under `slot:<name>` (mini, 21 Dec 2026: four accounts ranked blind).
#[test]
fn a_bound_login_without_an_identity_block_is_filed_under_its_binding() {
    let mut w = world();
    let Source::Anthropic {
        identity_file,
        bound,
        ..
    } = &mut w.record.source
    else {
        return;
    };
    std::fs::write(&*identity_file, "{}").unwrap();
    *bound = crate::model::registry::Binding::from_value(
        &json!({"accountUuid": "a-2", "organizationUuid": "o-2"}),
    );
    run(&w, &serve("200 OK", "", RESPONSE, 1), false, NOW);
    let filed: Value = serde_json::from_str(&cache(&w)).unwrap();
    assert!(
        filed.pointer("/accounts/a-2~1o-2/fiveHour").is_some(),
        "{filed}"
    );
    assert!(filed.pointer("/accounts/slot:work").is_none(), "{filed}");
}

/// The daemon polls for itself: a Z.ai reading hours old (mini, 21 Dec: 326 minutes, 91% where
/// the account stood at 100%) is refreshed with no client asking for usage.
#[test]
fn the_daemon_s_own_poll_refreshes_a_reading_no_client_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("zc"));
    let root = home.root().join("profiles/chinese");
    let profile_dir = root.join("home");
    std::fs::create_dir_all(&profile_dir).unwrap();
    std::fs::write(
        home.registry(),
        format!(
            r#"{{"version":2,"profiles":{{"chinese":{{"name":"chinese","provider":"zai","login":{{"dir":"{}","share":{{"config":false,"history":false}},"account":null}}}}}}}}"#,
            crate::model::spelling::worded(&profile_dir)
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("zai-credentials.json"),
        r#"{"apiKey":"id.secret"}"#,
    )
    .unwrap();
    std::fs::write(
        home.usage(),
        r#"{"version":2,"accounts":{"zai:chinese":{"state":"ok","fiveHour":{"pct":50},"weekly":{"pct":91},"fetchedAt":1000}}}"#,
    )
    .unwrap();
    let body = r#"{"data":{"level":"pro","limits":[{"type":"TOKENS_LIMIT","unit":3,"percentage":17},{"type":"TOKENS_LIMIT","unit":6,"percentage":100}]}}"#;
    let url = serve("200 OK", "", body, 1);
    let base = url.trim_end_matches("/api/oauth/usage").to_owned();
    let home_dir = dir.path().to_string_lossy().into_owned();
    let env = Env::from_pairs([
        ("CDECK_NO_KEYCHAIN", "1"),
        ("HOME", home_dir.as_str()),
        ("CDECK_BASE_URL", base.as_str()),
    ]);
    super::poll_for_ranking(&home, &env);
    let filed: Value = serde_json::from_str(&cache_text(&home)).unwrap();
    assert_eq!(
        filed.pointer("/accounts/zai:chinese/weekly/pct"),
        Some(&json!(100)),
        "{filed}"
    );
}

fn cache_text(home: &Home) -> String {
    std::fs::read_to_string(home.usage()).unwrap()
}

#[test]
fn a_models_own_week_names_its_tier_and_one_the_table_does_not_know_names_none() {
    let read = super::with_tiers(json!({
        "max": { "state": "ok", "scoped": [{ "name": "Fable", "pct": 0 }, { "name": "Claude Design", "pct": 4 }] },
        "ml": null,
    }));
    assert_eq!(read.pointer("/max/scoped/0/tier"), Some(&json!("T1")));
    assert_eq!(read.pointer("/max/scoped/1/tier"), None);
}
