use serde_json::json;

use super::*;
use crate::model::testkit::{Answer, Seen, http_server};
use crate::sync::testkit::machine;

fn client(base: &str) -> ClientConfig {
    ClientConfig {
        client_id: "cid".into(),
        client_secret: "secret".into(),
        auth_uri: "https://accounts.example/auth".into(),
        token_uri: format!("{base}/token"),
        revoke_uri: Some(format!("{base}/revoke")),
    }
}

/// Answers the token endpoint with a short-lived access token and Drive calls from `drive`.
fn google(
    drive: impl Fn(&Seen) -> Answer + Send + 'static,
) -> (String, crate::model::testkit::Requests) {
    http_server(move |seen| {
        if seen.path() == "/token" {
            return match seen.form("grant_type").as_deref() {
                Some("refresh_token")
                    if seen.form("refresh_token").as_deref() == Some("revoked") =>
                {
                    Answer::status(
                        400,
                        r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#,
                    )
                }
                _ => Answer::ok(&json!({ "access_token": "access-1", "expires_in": 3600 })),
            };
        }
        drive(seen)
    })
}

fn drive_at(base: &str, refresh: &str) -> HttpDrive {
    HttpDrive::at(
        Auth::new(refresh.into(), client(base)),
        &format!("{base}/drive"),
        &format!("{base}/upload"),
    )
    .unwrap()
}

#[test]
fn an_access_token_is_held_until_a_minute_before_it_lapses() {
    let (base, seen) = google(|_| Answer::ok(&json!({})));
    let auth = Auth::new("refresh-1".into(), client(&base));
    assert_eq!(auth.token().unwrap(), "access-1");
    assert_eq!(auth.token().unwrap(), "access-1");
    let asked = seen.lock().unwrap();
    assert_eq!(asked.len(), 1, "one call to Google, not two");
    let first = asked.first().unwrap();
    assert_eq!(first.form("client_id").as_deref(), Some("cid"));
    assert_eq!(first.form("client_secret").as_deref(), Some("secret"));
    assert_eq!(first.form("refresh_token").as_deref(), Some("refresh-1"));
    assert_eq!(
        first.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
}

#[test]
fn a_revoked_sign_in_is_the_signed_out_error_with_googles_reason() {
    let (base, _) = google(|_| Answer::ok(&json!({})));
    let error = Auth::new("revoked".into(), client(&base))
        .token()
        .unwrap_err();
    assert!(error.is_signed_out(), "{error}");
    assert!(
        error
            .to_string()
            .contains("Token has been expired or revoked."),
        "{error}"
    );
}

#[test]
fn revoking_posts_the_refresh_token_to_googles_revoke_address() {
    let (base, seen) = google(|_| Answer::ok(&json!({})));
    Auth::new("refresh-1".into(), client(&base)).revoke();
    let asked = seen.lock().unwrap();
    assert_eq!(asked.first().unwrap().path(), "/revoke");
    assert_eq!(
        asked.first().unwrap().form("token").as_deref(),
        Some("refresh-1")
    );
}

#[test]
fn lists_every_page_of_the_app_folder_with_the_fields_sync_reads() {
    let (base, seen) = google(|r| match r.query("pageToken").as_deref() {
        None => Answer::ok(
            &json!({ "files": [{ "id": "1", "name": "keyring.json", "createdTime": "t1" }], "nextPageToken": "p2" }),
        ),
        Some(_) => Answer::ok(
            &json!({ "files": [{ "id": "2", "name": "journal-a.json", "createdTime": "t2" }] }),
        ),
    });
    let files = drive_at(&base, "r").list().unwrap();
    assert_eq!(
        files.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
        ["keyring.json", "journal-a.json"]
    );
    assert_eq!(files[1].created_time, "t2");
    let asked = seen.lock().unwrap();
    let list = asked.iter().find(|r| r.path() == "/drive/files").unwrap();
    assert_eq!(list.query("spaces").as_deref(), Some("appDataFolder"));
    assert_eq!(list.query("pageSize").as_deref(), Some("1000"));
    assert_eq!(
        list.query("fields").as_deref(),
        Some("nextPageToken,files(id,name,createdTime)")
    );
    assert_eq!(list.header("authorization"), Some("Bearer access-1"));
}

#[test]
fn creates_a_file_in_the_app_folder_by_multipart_upload() {
    let (base, seen) = google(|_| Answer::ok(&json!({ "id": "new-id" })));
    let id = drive_at(&base, "r")
        .create("journal-a.json", r#"{"v":1}"#)
        .unwrap();
    assert_eq!(id, "new-id");
    let asked = seen.lock().unwrap();
    let post = asked.iter().find(|r| r.path() == "/upload/files").unwrap();
    assert_eq!(post.method, "POST");
    assert_eq!(post.query("uploadType").as_deref(), Some("multipart"));
    let kind = post.header("content-type").unwrap();
    let boundary = kind.strip_prefix("multipart/related; boundary=").unwrap();
    let part = "content-type: application/json; charset=utf-8";
    let want = format!(
        "--{boundary}\r\n{part}\r\n\r\n{{\"name\":\"journal-a.json\",\"parents\":[\"appDataFolder\"]}}\r\n--{boundary}\r\n{part}\r\n\r\n{{\"v\":1}}\r\n--{boundary}--\r\n"
    );
    assert_eq!(post.body, want);
}

#[test]
fn reads_updates_and_removes_by_id() {
    let (base, seen) = google(|r| {
        if r.method == "GET" {
            Answer::ok(&json!("text"))
        } else {
            Answer::status(200, "")
        }
    });
    let drive = drive_at(&base, "r");
    assert_eq!(drive.read("a b").unwrap(), "\"text\"");
    drive.update("a b", "body").unwrap();
    drive.remove("a b").unwrap();
    let asked = seen.lock().unwrap();
    let get = asked.iter().find(|r| r.method == "GET").unwrap();
    assert_eq!(get.target, "/drive/files/a%20b?alt=media");
    let patch = asked.iter().find(|r| r.method == "PATCH").unwrap();
    assert_eq!(
        (patch.target.as_str(), patch.body.as_str()),
        ("/upload/files/a%20b?uploadType=media", "body")
    );
    assert!(
        asked
            .iter()
            .any(|r| r.method == "DELETE" && r.target == "/drive/files/a%20b")
    );
}

#[test]
fn a_401_is_retried_once_on_a_fresh_token_and_a_second_is_the_error() {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let (base, seen) = google(move |_| {
        if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            Answer::status(401, "expired")
        } else {
            Answer::ok(&json!({ "files": [] }))
        }
    });
    assert!(drive_at(&base, "r").list().unwrap().is_empty());
    assert_eq!(
        seen.lock()
            .unwrap()
            .iter()
            .filter(|r| r.path() == "/token")
            .count(),
        2,
        "one more token"
    );
    let (base, _) = google(|_| Answer::status(401, "no"));
    let error = drive_at(&base, "r").list().unwrap_err();
    assert!(
        error.to_string().starts_with("Drive answered 401"),
        "{error}"
    );
}

#[test]
fn a_failing_drive_call_names_its_status_and_a_little_of_the_body() {
    let (base, _) = google(|_| Answer::status(503, &"x".repeat(500)));
    let text = drive_at(&base, "r").remove("1").unwrap_err().to_string();
    assert!(
        text.starts_with("Drive answered 503: xxx") && text.len() < 230,
        "{text}"
    );
}

#[test]
fn the_change_feed_collects_names_until_a_new_start_token() {
    let (base, seen) = google(|r| {
        if r.path() == "/drive/changes/startPageToken" {
            return Answer::ok(&json!({ "startPageToken": "7" }));
        }
        match r.query("pageToken").as_deref() {
            Some("7") => Answer::ok(&json!({
                "nextPageToken": "8",
                "changes": [{ "fileId": "1", "file": { "name": "journal-a.json" } }]
            })),
            _ => Answer::ok(&json!({
                "newStartPageToken": "9",
                "changes": [{ "fileId": "2", "removed": true }, { "fileId": "3", "file": { "name": "journal-a.json" } }]
            })),
        }
    });
    let drive = drive_at(&base, "r");
    assert_eq!(drive.start_page_token().unwrap(), "7");
    let changes = drive.changes("7").unwrap();
    assert_eq!(
        changes.names,
        ["journal-a.json", "2"],
        "a removed file is named by its id, a name once"
    );
    assert_eq!(changes.page_token, "9");
    let asked = seen.lock().unwrap();
    let last = asked.last().unwrap();
    assert_eq!(last.query("spaces").as_deref(), Some("appDataFolder"));
}

fn write_client_cache(m: &crate::sync::testkit::Machine, fetched_at: i64, base: &str) {
    let path = sync_dir(&m.home).join("google-oauth.json");
    store::write_json_atomic(
        &path,
        &json!({ "fetchedAt": fetched_at, "config": client(base).to_value() }),
        0o600,
    )
    .unwrap();
}

#[test]
fn the_client_comes_from_the_environment_then_a_fresh_cache_then_the_published_file() {
    let m = machine();
    let own = Env::from_pairs([
        ("CDECK_GOOGLE_CLIENT_ID", "id"),
        ("CDECK_GOOGLE_CLIENT_SECRET", "sec"),
    ]);
    let config = load_client(&m.home, &own).unwrap();
    assert_eq!(
        (config.client_id.as_str(), config.token_uri.as_str()),
        ("id", "https://oauth2.googleapis.com/token")
    );
    write_client_cache(&m, now_ms(), "http://cached.invalid");
    assert_eq!(
        load_client(&m.home, &m.env).unwrap().token_uri,
        "http://cached.invalid/token"
    );
    let (base, seen) = http_server(|_| Answer::ok(&client("http://published.invalid").to_value()));
    write_client_cache(&m, now_ms() - 2 * 86_400_000, "http://stale.invalid");
    let url = format!("{base}/google-oauth.json");
    let env = Env::from_pairs([("CDECK_GOOGLE_CLIENT_URL", url.as_str())]);
    assert_eq!(
        load_client(&m.home, &env).unwrap().token_uri,
        "http://published.invalid/token"
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
    // The refetched one is cached again.
    assert_eq!(
        load_client(&m.home, &m.env).unwrap().token_uri,
        "http://published.invalid/token"
    );
}

#[test]
fn an_unreachable_publisher_falls_back_to_a_stale_cache_and_else_is_an_error() {
    let m = machine();
    let env = Env::from_pairs([("CDECK_GOOGLE_CLIENT_URL", "http://127.0.0.1:1/none")]);
    assert!(
        load_client(&m.home, &env)
            .unwrap_err()
            .to_string()
            .contains("Google sign-in settings")
    );
    write_client_cache(&m, now_ms() - 3 * 86_400_000, "http://stale.invalid");
    assert_eq!(
        load_client(&m.home, &env).unwrap().token_uri,
        "http://stale.invalid/token"
    );
}

#[test]
fn a_pasted_address_or_bare_query_gives_the_same_answer() {
    let want = vec![
        ("code".to_owned(), "abc".to_owned()),
        ("state".to_owned(), "xyz".to_owned()),
    ];
    assert_eq!(
        pasted_query("http://127.0.0.1:5000/?code=abc&state=xyz"),
        want
    );
    assert_eq!(pasted_query("  code=abc&state=xyz\n"), want);
    assert_eq!(pasted_query("?code=abc&state=xyz"), want);
    assert!(pasted_query("").is_empty());
}

#[test]
fn the_email_is_read_from_the_id_token_and_nothing_else_is_trusted() {
    let payload = URL_SAFE_NO_PAD.encode(r#"{"email":"me@example.com"}"#);
    assert_eq!(
        email_of(&format!("h.{payload}.s")).as_deref(),
        Some("me@example.com")
    );
    assert_eq!(email_of("garbage"), None);
    assert_eq!(email_of("h.!!.s"), None);
}

#[test]
fn the_landing_page_says_one_step_is_left_and_where_and_escapes_the_place() {
    let page = landing_page(true, "VS <Code>");
    assert!(
        page.contains("Almost done") && page.contains("<b>VS Code</b>"),
        "{page}"
    );
    let failed = landing_page(false, "the terminal");
    assert!(failed.contains("Sign-in was not completed"));
}

fn sign_in_fixture(
    token: impl Fn(&Seen) -> Answer + Send + 'static,
) -> (
    crate::sync::testkit::Machine,
    String,
    crate::model::testkit::Requests,
) {
    let m = machine();
    let (base, seen) = http_server(token);
    write_client_cache(&m, now_ms(), &base);
    (m, base, seen)
}

fn grant_answer(scope: &str) -> Answer {
    let payload = URL_SAFE_NO_PAD.encode(r#"{"email":"me@example.com"}"#);
    Answer::ok(&json!({
        "refresh_token": "refresh-new", "access_token": "a", "scope": scope, "expires_in": 3600,
        "id_token": format!("h.{payload}.s"),
    }))
}

#[test]
fn a_sign_in_returns_when_the_browser_comes_back_with_the_code() {
    let all = format!("openid {APPDATA_SCOPE}");
    let (m, _, seen) = sign_in_fixture(move |_| grant_answer(&all));
    let challenge = std::sync::Mutex::new(String::new());
    let signed = sign_in(
        &m.home,
        &m.env,
        SignInUx {
            on_url: &|url| {
                let url = url::Url::parse(url).unwrap();
                let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
                assert_eq!(q["code_challenge_method"], "S256");
                assert_eq!(q["access_type"], "offline");
                assert_eq!(q["prompt"], "consent");
                assert!(q["scope"].contains("drive.appdata"));
                *challenge.lock().unwrap() = q["code_challenge"].clone();
                let back = format!("{}/?code=the-code&state={}", q["redirect_uri"], q["state"]);
                std::thread::spawn(move || {
                    crate::model::testkit::fetch(back).unwrap().text().unwrap()
                });
            },
            paste: None,
            return_to: "the terminal",
            port: 0,
            timeout: Duration::from_secs(10),
        },
    )
    .unwrap();
    assert_eq!(
        (signed.refresh_token.as_str(), signed.email.as_deref()),
        ("refresh-new", Some("me@example.com"))
    );
    let asked = seen.lock().unwrap();
    let exchange = asked.first().unwrap();
    assert_eq!(
        exchange.form("grant_type").as_deref(),
        Some("authorization_code")
    );
    assert_eq!(exchange.form("code").as_deref(), Some("the-code"));
    let verifier = exchange.form("code_verifier").unwrap();
    assert_eq!(
        URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
        *challenge.lock().unwrap()
    );
}

#[test]
fn a_pasted_address_signs_in_over_ssh_where_the_browser_cannot_reach_us() {
    let all = format!("openid {APPDATA_SCOPE}");
    let (m, _, _) = sign_in_fixture(move |_| grant_answer(&all));
    let state = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen_state = std::sync::Arc::clone(&state);
    let waiting = std::sync::Arc::clone(&state);
    let signed = sign_in(
        &m.home,
        &m.env,
        SignInUx {
            on_url: &move |url| {
                let url = url::Url::parse(url).unwrap();
                *seen_state.lock().unwrap() = url
                    .query_pairs()
                    .find(|(k, _)| k == "state")
                    .unwrap()
                    .1
                    .into_owned();
            },
            paste: Some(Box::new(move || {
                std::thread::sleep(Duration::from_millis(300));
                Some(format!(
                    "http://127.0.0.1:9/?code=pasted&state={}",
                    waiting.lock().unwrap()
                ))
            })),
            return_to: "the terminal",
            port: 0,
            timeout: Duration::from_secs(10),
        },
    )
    .unwrap();
    assert_eq!(signed.refresh_token, "refresh-new");
}

#[test]
fn a_sign_in_that_does_not_match_or_is_refused_stores_nothing() {
    let all = format!("openid {APPDATA_SCOPE}");
    let (m, _, seen) = sign_in_fixture(move |_| grant_answer(&all));
    let come_back = |query: &'static str| {
        sign_in(
            &m.home,
            &m.env,
            SignInUx {
                on_url: &|url| {
                    let redirect = url::Url::parse(url)
                        .unwrap()
                        .query_pairs()
                        .find(|(k, _)| k == "redirect_uri")
                        .unwrap()
                        .1
                        .into_owned();
                    std::thread::spawn(move || {
                        crate::model::testkit::fetch(format!("{redirect}/?{query}"))
                            .unwrap()
                            .text()
                            .unwrap()
                    });
                },
                paste: None,
                return_to: "the terminal",
                port: 0,
                timeout: Duration::from_secs(10),
            },
        )
        .unwrap_err()
        .to_string()
    };
    assert!(come_back("code=c&state=forged").contains("did not match this sign-in"));
    assert!(come_back("error=access_denied").contains("access_denied"));
    assert!(
        seen.lock().unwrap().is_empty(),
        "no code was ever exchanged"
    );
}

#[test]
fn a_consent_with_the_drive_box_unticked_or_no_refresh_token_is_refused() {
    let (m, _, _) = sign_in_fixture(|_| grant_answer("openid email"));
    let error = run_sign_in(&m).unwrap_err().to_string();
    assert!(error.contains("leave that box ticked"), "{error}");
    let (m, _, _) =
        sign_in_fixture(|_| Answer::ok(&json!({ "scope": APPDATA_SCOPE, "access_token": "a" })));
    assert!(
        run_sign_in(&m)
            .unwrap_err()
            .to_string()
            .contains("no refresh token")
    );
}

fn run_sign_in(m: &crate::sync::testkit::Machine) -> Result<SignedIn> {
    sign_in(
        &m.home,
        &m.env,
        SignInUx {
            on_url: &|url| {
                let q: std::collections::HashMap<_, _> = url::Url::parse(url)
                    .unwrap()
                    .query_pairs()
                    .into_owned()
                    .collect();
                let back = format!("{}/?code=c&state={}", q["redirect_uri"], q["state"]);
                std::thread::spawn(move || {
                    crate::model::testkit::fetch(back).unwrap().text().unwrap()
                });
            },
            paste: None,
            return_to: "the terminal",
            port: 0,
            timeout: Duration::from_secs(10),
        },
    )
}

#[test]
fn nobody_coming_back_ends_the_wait() {
    let (m, _, _) = sign_in_fixture(|_| Answer::ok(&json!({})));
    let error = sign_in(
        &m.home,
        &m.env,
        SignInUx {
            on_url: &|_| {},
            paste: None,
            return_to: "x",
            port: 0,
            timeout: Duration::from_millis(300),
        },
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("did not come back in time"),
        "{error}"
    );
}
