use std::sync::{Arc, mpsc};
use std::time::Duration;

use base64::Engine as _;

use super::super::claude::{self, Claude};
use super::super::exchange::Issued;
use super::super::sign_in::{At, Step, sign_in};
use super::super::whose::{PER_USER_QUOTA, USER_API_VERSION, whose};
use super::super::{App, Options, Port, Urls, pkce};
use super::*;
use crate::model::testkit::{Answer, Requests, http_server};
use std::sync::Mutex;

fn gitlab_login(token_url: &str) -> Login {
    Login {
        company: "gitlab".to_owned(),
        access_token: "glpat_old".to_owned(),
        refresh_token: Some("glrt_old".to_owned()),
        expires_at_ms: Some(crate::model::time::now_ms() + 60_000),
        client_id: "app-1".to_owned(),
        client_secret: None,
        account: Some("me@example.test".to_owned()),
        site: "https://gitlab.example.com".to_owned(),
        token_url: token_url.to_owned(),
        api_base: "https://gitlab.example.com/api/v4".to_owned(),
        scope: Some("api".to_owned()),
        redirect_uri: Some("http://127.0.0.1:8080/callback".to_owned()),
        host_id: None,
        key: None,
        nonce: None,
        ends_at_ms: None,
        claude: None,
    }
}

fn redirect_of(login: &Login) -> &str {
    login.redirect_uri.as_deref().unwrap_or_default()
}

fn saw(seen: &Requests, path: &str) -> Vec<crate::model::testkit::Seen> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|ask| ask.path() == path)
        .cloned()
        .collect()
}

#[test]
fn a_gitlab_refresh_rotates_the_token_and_repeats_the_registered_redirect() {
    let (base, seen) = http_server(|_| {
        Answer::ok(&serde_json::json!({
            "access_token": "glb_new", "token_type": "bearer", "refresh_token": "glrt_new",
            "scope": "api", "created_at": 1_700_000_000_u64
        }))
    });
    let login = gitlab_login(&format!("{base}/oauth/token"));
    let before = crate::model::time::now_ms();
    let new = refresh(&login).unwrap();
    let asked = seen.lock().unwrap();
    assert_eq!(
        asked[0].form("grant_type").as_deref(),
        Some("refresh_token")
    );
    assert_eq!(asked[0].form("refresh_token").as_deref(), Some("glrt_old"));
    assert_eq!(asked[0].form("client_id").as_deref(), Some("app-1"));
    assert_eq!(
        asked[0].form("redirect_uri").as_deref(),
        Some("http://127.0.0.1:8080/callback")
    );
    assert!(
        asked[0].form("client_secret").is_none(),
        "a public client sends no secret"
    );
    assert_eq!(
        asked[0].header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    drop(asked);
    assert_eq!(
        (new.access_token.as_str(), new.refresh_token.as_deref()),
        ("glb_new", Some("glrt_new"))
    );
    let left = new.expires_in_ms(crate::model::time::now_ms()).unwrap();
    assert!(
        (3_500_000..=3_600_000).contains(&left),
        "{left}: a life the reply leaves out is taken as an hour"
    );
    assert_eq!(new.client_id, "app-1", "the issuing client is kept");
    assert!(
        login.needs_refresh(before) && !new.needs_refresh(before),
        "the old one was due, the new one is not"
    );
}

#[test]
fn a_dead_refresh_token_says_sign_in_again_and_a_silent_company_says_try_later() {
    for (status, answer, expected) in [
        (
            400,
            r#"{"error":"invalid_grant","error_description":"expired"}"#,
            Refused::Again(
                "GitLab refused the refresh token (invalid_grant: expired). Sign in again.".into(),
            ),
        ),
        (
            400,
            r#"{"error":"invalid_client"}"#,
            Refused::Again(
                "GitLab refused the refresh token (invalid_client). Sign in again.".into(),
            ),
        ),
        (
            400,
            r#"{"error":"server_error"}"#,
            Refused::Later(
                "GitLab did not refresh the token (server_error). It is tried again later.".into(),
            ),
        ),
        (
            200,
            "not json",
            Refused::Later("GitLab answered the refresh without an access token.".into()),
        ),
        (
            200,
            r#"{"access_token":""}"#,
            Refused::Later("GitLab answered the refresh without an access token.".into()),
        ),
        (
            401,
            r#"{"error_description":"token expired"}"#,
            Refused::Again(
                "GitLab refused the refresh token (token expired). Sign in again.".into(),
            ),
        ),
        (
            429,
            "",
            Refused::Later(
                "GitLab did not refresh the token (HTTP 429). It is tried again later.".into(),
            ),
        ),
    ] {
        let (base, _) = http_server(move |_| Answer::status(status, answer));
        assert_eq!(
            refresh(&gitlab_login(&format!("{base}/oauth/token"))),
            Err(expected),
            "{answer}"
        );
    }
    let (base, _) = http_server(|_| Answer::status(503, "busy"));
    assert_eq!(
        refresh(&gitlab_login(&format!("{base}/oauth/token"))),
        Err(Refused::Later(
            "GitLab did not refresh the token (HTTP 503). It is tried again later.".into()
        ))
    );
    let (base, _) = http_server(|_| Answer::status(401, ""));
    assert_eq!(
        refresh(&gitlab_login(&format!("{base}/oauth/token"))),
        Err(Refused::Again(
            "GitLab refused the refresh token (HTTP 401). Sign in again.".into()
        ))
    );
    let mut poor = gitlab_login("https://gitlab.example.com/oauth/token");
    poor.refresh_token = None;
    assert_eq!(
        refresh(&poor),
        Err(Refused::Again(
            "This GitLab login has no refresh token. Sign in again.".into()
        ))
    );
    poor.redirect_uri = None;
    poor.refresh_token = Some("glrt_old".to_owned());
    assert_eq!(
        refresh(&poor),
        Err(Refused::Again(
            "This GitLab login has no registered redirect. Sign in again.".into()
        ))
    );
    let mut unknown = gitlab_login("https://x.test/oauth/token");
    unknown.company = "someone".to_owned();
    assert_eq!(
        refresh(&unknown),
        Err(Refused::Again(
            "\"someone\" is not a sign-in cdeck knows. Sign in again.".into()
        ))
    );
}

#[test]
fn chatgpt_and_xai_send_what_their_token_endpoints_need_and_copilot_never_refreshes() {
    let (base, seen) = http_server(|_| {
        Answer::ok(&serde_json::json!({ "access_token": "new", "expires_in": 3600 }))
    });
    let chatgpt = Login {
        company: "openai".to_owned(),
        refresh_token: Some("rt-1".to_owned()),
        client_id: "issued-7".to_owned(),
        api_base: "https://api.openai.com/v1".to_owned(),
        token_url: format!("{base}/api/accounts/oauth/token"),
        redirect_uri: None,
        ..gitlab_login("")
    };
    assert_eq!(refresh(&chatgpt).unwrap().access_token, "new");
    let asked = seen.lock().unwrap();
    assert_eq!(asked[0].form("client_id").as_deref(), Some("issued-7"));
    assert_eq!(
        asked[0].form("resource").as_deref(),
        Some("https://api.openai.com/v1")
    );
    assert_eq!(asked[0].form("refresh_token").as_deref(), Some("rt-1"));
    drop(asked);
    let xai = Login {
        company: "xai".to_owned(),
        refresh_token: Some("xrt-1".to_owned()),
        client_id: "b1a00492-073a-47ea-816f-4c329264a828".to_owned(),
        token_url: format!("{base}/oauth2/token"),
        ..gitlab_login("")
    };
    let new = refresh(&xai).unwrap();
    assert_eq!(
        new.refresh_token.as_deref(),
        Some("xrt-1"),
        "no new refresh token keeps the old one"
    );
    assert_eq!(
        saw(&seen, "/oauth2/token")[0].form("resource"),
        None,
        "xAI is sent no resource"
    );
    let copilot = Login {
        company: "github-copilot".to_owned(),
        refresh_token: None,
        expires_at_ms: None,
        ..gitlab_login(&format!("{base}/never"))
    };
    assert_eq!(refresh(&copilot), Ok(copilot.clone()));
    assert!(
        !copilot.needs_refresh(crate::model::time::now_ms()),
        "a token that does not expire is never refreshed"
    );
    assert!(saw(&seen, "/never").is_empty());
}

/// Google's id token for a sign-in with this nonce, one claim changed.
fn google_id_token(nonce: &str, changed: &str, to: serde_json::Value) -> String {
    let mut claims = serde_json::json!({
        "iss": "https://accounts.google.com", "aud": "app-1", "email": "me@example.test",
        "nonce": nonce, "exp": crate::model::time::now_ms() / 1000 + 3600,
    });
    if !changed.is_empty() {
        claims[changed] = to;
    }
    let part = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("h.{part}.s")
}

/// One Google sign-in against a stand-in that gives `refresh_token` and answers a refresh with
/// `refreshed`; its login, the address the browser was sent to, and what Google was asked.
fn google_sign_in(
    refresh_token: Option<&'static str>,
    refreshed: fn(&crate::model::testkit::Seen) -> Answer,
) -> (
    Result<Login, Fault>,
    String,
    Vec<crate::model::testkit::Seen>,
) {
    let nonce = Arc::new(Mutex::new(String::new()));
    let held = Arc::clone(&nonce);
    let (base, seen) = http_server(move |asked| {
        if asked.form("grant_type").as_deref() == Some("refresh_token") {
            return refreshed(asked);
        }
        Answer::ok(&serde_json::json!({
            "access_token": "ga-1", "refresh_token": refresh_token, "expires_in": 3600,
            "scope": format!("openid email profile {PER_USER_QUOTA}"),
            "id_token": google_id_token(&held.lock().unwrap(), "", serde_json::Value::Null),
        }))
    });
    let google = *row("google").unwrap();
    let shown = Mutex::new(String::new());
    let (waiting, _) = browser_redirect(
        google,
        &google.urls(None).at(&base),
        None,
        "code=c1",
        &|url| {
            let address = url::Url::parse(url).unwrap();
            let pair = address.query_pairs().find(|(key, _)| key == "nonce");
            *nonce.lock().unwrap() = pair.unwrap().1.into_owned();
            url.clone_into(&mut shown.lock().unwrap());
        },
    );
    let login = waiting.join().unwrap();
    let asked = std::mem::take(&mut *seen.lock().unwrap());
    (login, shown.into_inner().unwrap(), asked)
}

#[test]
fn a_google_sign_in_proves_its_key_at_once_and_asks_anew_for_a_lasting_one() {
    // Google wants a nonce of its own in the first refresh, as its guide says.
    let good = |asked: &crate::model::testkit::Seen| {
        let proof = asked.header("dpop").unwrap_or_default().to_owned();
        let claims = crate::model::jwt::payload(&proof).unwrap();
        if claims.get("nonce").is_none() {
            return Answer::status(400, r#"{"error":"use_dpop_nonce"}"#)
                .with_header("dpop-nonce", "n-1");
        }
        Answer::ok(&serde_json::json!({"access_token": "ga-2", "expires_in": 3600}))
    };
    let (login, address, asked) = google_sign_in(Some("gr-1"), good);
    let login = login.unwrap();
    assert!(!address.contains("prompt=consent"), "{address}");
    assert_eq!(asked.len(), 3, "the code once, the refresh twice");
    assert!(
        asked
            .iter()
            .all(|a| a.form("client_secret").as_deref() == Some("s-1"))
    );
    assert!(asked.iter().all(|a| a.header("dpop").is_some()));
    assert_eq!(
        login.access_token, "ga-2",
        "the refreshed token is the one kept"
    );
    assert_eq!(login.refresh_token.as_deref(), Some("gr-1"));
    assert_eq!(login.account.as_deref(), Some("me@example.test"));
    assert_eq!(login.nonce.as_deref(), Some("n-1"), "for the next proof");
    assert!(login.key.is_some() && login.client_secret.is_some());

    let refused = |_: &crate::model::testkit::Seen| {
        Answer::status(400, r#"{"error":"invalid_grant","error_description":"no"}"#)
    };
    let (login, _, _) = google_sign_in(Some("gr-1"), refused);
    assert!(
        matches!(login, Err(Fault::Again(_))),
        "found now, not in an hour"
    );

    let (login, _, asked) = google_sign_in(None, good);
    assert!(matches!(login, Err(Fault::Again(why)) if why.contains("no lasting")));
    assert_eq!(asked.len(), 1);
    let (login, address, _) = google_sign_in(Some("gr-2"), good);
    assert!(address.contains("prompt=consent"), "{address}");
    assert!(login.is_ok());
    let (_, address, _) = google_sign_in(Some("gr-2"), good);
    assert!(!address.contains("prompt=consent"), "asked once: {address}");
}

#[test]
fn a_google_id_token_of_another_app_or_time_or_without_the_plan_is_refused() {
    let google = row("google").unwrap();
    let urls = google.urls(None);
    let of = |scope: &str, changed: &str, to: serde_json::Value| {
        let issued = Issued {
            client_id: "app-1".to_owned(),
            tokens: Tokens {
                refresh_token: Some("gr-1".to_owned()),
                id_token: (changed != "id_token").then(|| google_id_token("n", changed, to)),
                scope: Some(scope.to_owned()),
                ..Tokens::default()
            },
        };
        let who = whose(google, &urls, "n", &issued);
        who.map(|who| who.account.unwrap())
    };
    let good = format!("openid {PER_USER_QUOTA}");
    let none = serde_json::Value::Null;
    assert_eq!(of(&good, "", none.clone()).unwrap(), "me@example.test");
    assert!(of(&good, "iss", "accounts.google.com".into()).is_ok());
    assert!(of("openid email", "", none.clone()).is_err());
    assert!(of(&good, "id_token", none.clone()).is_err());
    for (changed, to) in [
        ("iss", "https://accounts.example.test".into()),
        ("aud", "app-2".into()),
        ("exp", 1000.into()),
        ("nonce", "m".into()),
        ("email", none),
    ] {
        assert!(of(&good, changed, to).is_err(), "{changed}");
    }
}

#[test]
fn a_sign_out_is_told_to_a_company_that_has_a_way_to_hear_it() {
    let (base, seen) = http_server(|_| Answer::ok(&serde_json::json!({})));
    let gitlab = gitlab_login(&format!("{base}/token"));
    revoke(&gitlab);
    assert!(seen.lock().unwrap().is_empty(), "GitLab's row has none");
    let google = Login {
        company: "google".to_owned(),
        ..gitlab
    };
    revoke(&Login {
        refresh_token: None,
        ..google.clone()
    });
    revoke(&google);
    let asked = seen.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].path(), "/revoke");
    assert_eq!(asked[0].form("token"), google.refresh_token);
}

fn fast() -> Options {
    Options {
        timeout: Duration::from_secs(10),
        min_poll: Duration::from_millis(5),
        safety: Duration::ZERO,
        slow_down: Duration::from_millis(5),
    }
}

/// Run a browser sign-in elsewhere, take the address it shows, and send the browser's
/// redirect: its own `redirect_uri` with `query` and that address's `state`.
fn browser_redirect(
    row: Row,
    urls: &Urls,
    host_id: Option<&'static str>,
    query: &str,
    on_show: &dyn Fn(&str),
) -> (std::thread::JoinHandle<Result<Login, Fault>>, (u16, String)) {
    let (send, receive) = mpsc::channel();
    let urls = urls.clone();
    let shown = move |step: Step<'_>| {
        if let Step::Url(url) = step {
            let _ = send.send(url.to_owned());
        }
    };
    let waiting = std::thread::spawn(move || {
        let app = App {
            id: row.client.registration().unwrap_or("app-1"),
            secret: (row.name == "google").then_some("s-1"),
            host: host_id,
            who: Some("me@example.test"),
        };
        let at = At {
            row: &row,
            urls: &urls,
            app: &app,
        };
        sign_in(at, &fast(), &|| false, &shown)
    });
    let url = receive.recv_timeout(Duration::from_secs(5)).unwrap();
    let pair = |name: &str| {
        url::Url::parse(&url)
            .unwrap()
            .query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .unwrap()
    };
    on_show(&url);
    let response = crate::model::testkit::fetch(format!(
        "{}?{query}&state={}",
        pair("redirect_uri"),
        pair("state")
    ))
    .unwrap();
    (
        waiting,
        (response.status().as_u16(), response.text().unwrap()),
    )
}

/// GitLab's row on a free port: 8080 belongs to whatever else runs on a test machine.
fn gitlab_free() -> Row {
    Row {
        port: Port::Free,
        ..*row("gitlab").unwrap()
    }
}

#[test]
fn a_gitlab_sign_in_exchanges_its_code_with_the_verifier_and_stores_what_a_request_needs() {
    let (base, seen) = http_server(|_| {
        Answer::ok(&serde_json::json!({
            "access_token": "glb-1", "refresh_token": "glrt-1", "token_type": "bearer", "scope": "api", "expires_in": 7200
        }))
    });
    let urls = row("gitlab").unwrap().urls(None).at(&base);
    let (waiting, page) = browser_redirect(gitlab_free(), &urls, None, "code=abc%201", &|_| {});
    assert_eq!(page.0, 200);
    assert!(page.1.contains("Signed in to GitLab."), "{}", page.1);
    let login = waiting.join().unwrap().unwrap();
    let asked = seen.lock().unwrap();
    assert_eq!(asked[0].path(), "/oauth/token");
    assert_eq!(
        asked[0].form("grant_type").as_deref(),
        Some("authorization_code")
    );
    assert_eq!(asked[0].form("code").as_deref(), Some("abc 1"));
    assert_eq!(
        asked[0].form("redirect_uri").as_deref(),
        Some(redirect_of(&login)),
        "the same redirect the authorization page was given"
    );
    assert_eq!(asked[0].form("client_id").as_deref(), Some("app-1"));
    let verifier = asked[0].form("code_verifier").unwrap();
    assert_eq!(verifier.len(), 43);
    assert!(asked[0].form("client_secret").is_none());
    drop(asked);
    assert_eq!(login.company, "gitlab");
    assert_eq!(
        (login.access_token.as_str(), login.refresh_token.as_deref()),
        ("glb-1", Some("glrt-1"))
    );
    assert_eq!(
        (login.site.as_str(), login.base_url()),
        (base.as_str(), format!("{base}/api/v4").as_str())
    );
    assert_eq!(login.token_url, format!("{base}/oauth/token"));
    assert!(redirect_of(&login).starts_with("http://127.0.0.1:"));
    assert_eq!(login.account_header(), None);
    assert_eq!(login.access_token, "glb-1");
    assert!(!login.needs_refresh(crate::model::time::now_ms()));
    let stored = serde_json::to_value(&login).unwrap();
    assert_eq!(stored["company"], "gitlab");
    assert!(
        stored.get("refreshToken").is_some() && stored.get("refresh_token").is_none(),
        "camelCase on disk"
    );
    let back: Login = serde_json::from_value(stored).unwrap();
    assert_eq!(back, login);
    assert!(!login.describe().contains("glb-1") && !login.describe().contains("glrt-1"));
}

#[test]
fn a_chatgpt_sign_in_takes_the_client_openai_issued_and_the_account_of_its_id_token() {
    // The stand-in repeats the nonce the authorization page was given, as OpenAI does.
    let nonce = Arc::new(Mutex::new(String::new()));
    let (base, seen) = {
        let nonce = Arc::clone(&nonce);
        http_server(move |_| {
            let claims = serde_json::json!({
                "iss": "https://auth.openai.com", "email": "me@example.test",
                "nonce": nonce.lock().unwrap().clone(),
                "https://api.openai.com/auth": { "chatgpt_account_id": "acc-9" }
            });
            let part = |value: &serde_json::Value| {
                base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
            };
            Answer::ok(&serde_json::json!({
                "access_token": "oat-1", "refresh_token": "ort-1", "expires_in": 3600,
                "id_token": format!("{}.{}.sig", part(&serde_json::json!({"alg":"RS256"})), part(&claims)),
                "scope": "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
            }))
        })
    };
    let urls = row("openai").unwrap().urls(None).at(&base);
    let shown = Arc::new(Mutex::new(String::new()));
    let (waiting, page) = browser_redirect(
        *row("openai").unwrap(),
        &urls,
        Some("urn:uuid:11111111-2222-4333-8444-555555555555"),
        "code=c1&client_id=issued-7",
        &|url| {
            let pairs = url::Url::parse(url).unwrap();
            let pair = |name: &str| {
                pairs
                    .query_pairs()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.into_owned())
            };
            *nonce.lock().unwrap() = pair("nonce").unwrap_or_default();
            *shown.lock().unwrap() = url.to_owned();
        },
    );
    assert_eq!(page.0, 200, "{}", page.1);
    let login = waiting.join().unwrap().unwrap();
    let asked = seen.lock().unwrap();
    assert_eq!(
        asked[0].form("client_id").as_deref(),
        Some("issued-7"),
        "the code is redeemed with the issued client"
    );
    assert_eq!(
        asked[0].form("resource").as_deref(),
        Some("https://api.openai.com/v1")
    );
    drop(asked);
    assert_eq!(login.client_id, "issued-7");
    assert_eq!(login.account.as_deref(), Some("acc-9"));
    assert_eq!(
        login.account_header(),
        Some(("chatgpt-account-id", "acc-9"))
    );
    assert_eq!(
        login.host_id.as_deref(),
        Some("urn:uuid:11111111-2222-4333-8444-555555555555"),
        "saved with the login for the next sign-in"
    );
    assert_eq!(
        login
            .expires_in_ms(crate::model::time::now_ms())
            .map(|left| (left + 999) / 1000),
        Some(3600)
    );
    let page = url::Url::parse(&shown.lock().unwrap()).unwrap();
    let shown = |name: &str| {
        page.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    };
    assert_eq!(
        shown("client_id").as_deref(),
        Some("dynamic_agent_client"),
        "the registration placeholder"
    );
    assert_eq!(shown("agent_name_hint").as_deref(), Some("cdeck"));
    assert_eq!(shown("code_challenge_method").as_deref(), Some("S256"));
    assert_eq!(
        shown("scope").as_deref(),
        Some("openid profile email offline_access resource.invoke chatgpt.tokens.use.direct")
    );
    assert!(shown("nonce").is_some_and(|n| n.len() == 43));
    assert_eq!(
        shown("resource").as_deref(),
        Some("https://api.openai.com/v1")
    );
}

#[test]
fn a_chatgpt_sign_in_without_token_sharing_or_with_another_nonce_is_refused() {
    let part = |value: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value);
    for (scope, nonce, expected) in [
        (
            "openid email",
            "n-1",
            "The ChatGPT sign-in finished without token sharing. Sign in again and allow it, or use an API key.",
        ),
        (
            "openid chatgpt.tokens.use.direct",
            "n-2",
            "The ChatGPT ID token belongs to another sign-in attempt. Sign in again.",
        ),
    ] {
        let (base, _) = http_server(move |_| {
            let claims = format!(
                r#"{{"nonce":"{nonce}","https://api.openai.com/auth":{{"chatgpt_account_id":"acc-9"}}}}"#
            );
            Answer::ok(
                &serde_json::json!({ "access_token": "a", "refresh_token": "r", "id_token": format!("h.{}.s", part(&claims)), "scope": scope }),
            )
        });
        let urls = row("openai").unwrap().urls(None).at(&base);
        let (waiting, page) =
            browser_redirect(*row("openai").unwrap(), &urls, None, "code=c1", &|_| {});
        assert_eq!(page.0, 400);
        let fault = waiting.join().unwrap().unwrap_err();
        assert_eq!(fault, Fault::Again(expected.to_owned()));
    }
}

#[test]
fn a_copilot_sign_in_asks_github_whether_copilot_is_on_and_which_api_serves_the_account() {
    let (base, seen) = http_server(|ask| match ask.path() {
        "/login/device/code" => Answer::status(
            200,
            r#"{"device_code":"dc","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":0}"#,
        ),
        "/login/oauth/access_token" => Answer::ok(
            &serde_json::json!({ "access_token": "gho_1", "token_type": "bearer", "scope": "read:user" }),
        ),
        _ => Answer::ok(
            &serde_json::json!({ "login": "octocat", "chat_enabled": true, "endpoints": { "api": "https://api.individual.githubcopilot.com/" } }),
        ),
    });
    let urls = row("github-copilot").unwrap().urls(None).at(&base);
    let shown = Arc::new(Mutex::new(Vec::new()));
    let shown_to = {
        let shown = Arc::clone(&shown);
        move |step: Step<'_>| shown.lock().unwrap().push(format!("{step:?}"))
    };
    let login = sign_in(
        At {
            row: row("github-copilot").unwrap(),
            urls: &urls,
            app: &app("Iv1.ours"),
        },
        &fast(),
        &|| false,
        &shown_to,
    )
    .unwrap();
    assert!(
        shown.lock().unwrap()[0].contains("WDJB-MJHT"),
        "the code the person types"
    );
    let user = saw(&seen, "/copilot_internal/user");
    assert_eq!(user.len(), 1);
    assert_eq!(user[0].header("authorization"), Some("Bearer gho_1"));
    assert_eq!(
        user[0].header("x-github-api-version"),
        Some(USER_API_VERSION)
    );
    assert_eq!(
        login.api_base, "https://api.individual.githubcopilot.com",
        "no trailing slash"
    );
    assert_eq!(login.account.as_deref(), Some("octocat"));
    assert_eq!(
        (login.site.as_str(), login.expires_at_ms),
        (base.as_str(), None)
    );
    assert!(!login.needs_refresh(crate::model::time::now_ms()));
}

#[test]
fn a_copilot_sign_in_ends_without_copilot_and_goes_on_when_github_does_not_say() {
    let (base, _) = http_server(|ask| match ask.path() {
        "/login/oauth/access_token" => Answer::ok(&serde_json::json!({ "access_token": "gho_2" })),
        "/copilot_internal/user" => {
            Answer::ok(&serde_json::json!({ "login": "octocat", "chat_enabled": false }))
        }
        _ => Answer::status(
            200,
            r#"{"device_code":"dc","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":0}"#,
        ),
    });
    let urls = row("github-copilot").unwrap().urls(None).at(&base);
    let fault = sign_in(
        At {
            row: row("github-copilot").unwrap(),
            urls: &urls,
            app: &app("Iv1.ours"),
        },
        &fast(),
        &|| false,
        &|_| {},
    )
    .unwrap_err();
    assert_eq!(
        fault,
        Fault::Again("This GitHub account does not have GitHub Copilot access. It needs an active Copilot subscription or a seat assigned by an organization.".into())
    );
    let (base, _) = http_server(|ask| match ask.path() {
        "/login/oauth/access_token" => Answer::ok(&serde_json::json!({ "access_token": "gho_3" })),
        "/copilot_internal/user" => Answer::status(503, "busy"),
        _ => Answer::status(
            200,
            r#"{"device_code":"dc","user_code":"WDJB-MJHT","verification_uri":"https://github.com/login/device","expires_in":900,"interval":0}"#,
        ),
    });
    let urls = row("github-copilot").unwrap().urls(None).at(&base);
    let login = sign_in(
        At {
            row: row("github-copilot").unwrap(),
            urls: &urls,
            app: &app("Iv1.ours"),
        },
        &fast(),
        &|| false,
        &|_| {},
    )
    .unwrap();
    assert_eq!(
        (login.api_base.as_str(), login.account.as_deref()),
        (base.as_str(), None),
        "a failed lookup keeps the default API"
    );
}

fn app(id: &str) -> App<'_> {
    App {
        id,
        secret: None,
        host: None,
        who: None,
    }
}

/// Anthropic, as far as a sign-in asks it.
fn anthropic(ask: &crate::model::testkit::Seen) -> Answer {
    match ask.path() {
        "/v1/oauth/token" => Answer::ok(&serde_json::json!({
            "access_token": "ca-1", "refresh_token": "cr-1", "expires_in": 28_800,
            "scope": "user:inference user:profile"
        })),
        _ => Answer::ok(&serde_json::json!({
            "account": { "uuid": "a-1", "email": "me@example.test", "has_claude_max": true },
            "organization": { "uuid": "o-1", "name": "Example", "organization_type": "claude_max",
                "rate_limit_tier": "default_claude_max_20x" }
        })),
    }
}

#[test]
fn a_claude_sign_in_speaks_json_and_says_whose_account_and_plan_it_is() {
    let (base, seen) = http_server(anthropic);
    let claude = *row("anthropic").unwrap();
    let shown = Mutex::new(String::new());
    let (waiting, page) = browser_redirect(
        claude,
        &claude.urls(None).at(&base),
        None,
        "code=c-1",
        &|url| url.clone_into(&mut shown.lock().unwrap()),
    );
    assert_eq!(page.0, 200, "{}", page.1);
    let login = waiting.join().unwrap().unwrap();
    let address = url::Url::parse(&shown.lock().unwrap()).unwrap();
    let said = |name: &str| {
        let mut pairs = address.query_pairs();
        pairs.find_map(|(key, value)| (key == name).then(|| value.into_owned()))
    };
    let redirect = said("redirect_uri").unwrap();
    assert!(
        redirect.starts_with("http://localhost:") && redirect.ends_with("/callback"),
        "{redirect}"
    );
    assert_eq!(said("code").as_deref(), Some("true"));
    assert_eq!(said("login_hint").as_deref(), Some("me@example.test"));
    let asked = saw(&seen, "/v1/oauth/token");
    assert_eq!(asked[0].header("content-type"), Some("application/json"));
    let body: Value = serde_json::from_str(&asked[0].body).unwrap();
    assert_eq!(body["grant_type"], "authorization_code");
    assert_eq!(body["code"], "c-1");
    assert_eq!(body["state"].as_str(), said("state").as_deref());
    assert_eq!(body["redirect_uri"].as_str(), Some(&*redirect));
    let proof = pkce::challenge(body["code_verifier"].as_str().unwrap());
    assert_eq!(said("code_challenge"), Some(proof));
    let asked = saw(&seen, "/api/oauth/profile");
    assert_eq!(asked[0].header("authorization"), Some("Bearer ca-1"));
    assert_eq!(login.account.as_deref(), Some("me@example.test"));
    let of = login.claude.clone().unwrap();
    assert_eq!(of.identity["organizationUuid"], "o-1");
    assert_eq!(of.subscription_type.as_deref(), Some("max"));
    assert_eq!(
        of.rate_limit_tier.as_deref(),
        Some("default_claude_max_20x")
    );

    let renewed = refresh(&login).unwrap();
    let asked = saw(&seen, "/v1/oauth/token");
    let body: Value = serde_json::from_str(&asked[1].body).unwrap();
    assert_eq!(body["grant_type"], "refresh_token");
    assert_eq!(body["refresh_token"], "cr-1");
    assert_eq!(renewed.claude, login.claude, "the plan stays");
    assert_eq!(claude::with_the_plan_of_now(&renewed), None);
}

#[test]
fn a_plan_that_changed_since_the_sign_in_is_looked_up_for_the_same_account_alone() {
    let (base, seen) = http_server(anthropic);
    let said = |id: &str, tier: &str| Claude {
        identity: serde_json::json!({ "accountUuid": "a-1", "organizationUuid": id }),
        subscription_type: Some("max".to_owned()),
        rate_limit_tier: Some(tier.to_owned()),
    };
    let login = |id: &str| Login {
        company: "anthropic".to_owned(),
        claude: Some(said(id, "default_claude_max_5x")),
        ..gitlab_login(&format!("{base}/v1/oauth/token"))
    };
    let of_now = claude::with_the_plan_of_now;
    let is = of_now(&login("o-1")).unwrap();
    let tier = is.claude.as_ref().unwrap().rate_limit_tier.as_deref();
    assert_eq!(tier, Some("default_claude_max_20x"));
    assert_eq!(is.access_token, login("o-1").access_token);
    assert_eq!(of_now(&is), None, "nothing new");
    assert_eq!(of_now(&login("o-2")), None, "another account's");
    assert_eq!(saw(&seen, "/api/oauth/profile").len(), 3);
}

#[test]
fn only_a_named_refusal_of_the_token_itself_ends_a_claude_login() {
    let of = |status: u16, body: &'static str| {
        let (base, _) = http_server(move |_| Answer::status(status, body));
        refresh(&Login {
            company: "anthropic".to_owned(),
            ..gitlab_login(&format!("{base}/v1/oauth/token"))
        })
    };
    let dead = of(400, r#"{"error":"invalid_grant"}"#);
    assert!(matches!(dead, Err(Refused::Again(_))));
    let unwell = r#"{"type":"error","error":{"type":"authentication_error","message":"x"}}"#;
    assert!(matches!(of(401, unwell), Err(Refused::Later(_))));
}

#[test]
fn a_claude_sign_in_that_names_no_account_counts_for_nothing() {
    let (base, _) = http_server(|ask| match ask.path() {
        "/v1/oauth/token" => anthropic(ask),
        _ => Answer::ok(&serde_json::json!({ "account": { "uuid": "a-1" } })),
    });
    let claude = *row("anthropic").unwrap();
    let urls = claude.urls(None).at(&base);
    let (waiting, page) = browser_redirect(claude, &urls, None, "code=c-1", &|_| {});
    assert_eq!(page.0, 400);
    assert!(matches!(waiting.join().unwrap(), Err(Fault::Later(_))));
}
