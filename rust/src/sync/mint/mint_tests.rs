use std::sync::Mutex;

use serde_json::json;

use super::*;
use crate::model::testkit::{Answer, Requests, Seen, http_server};

fn binding(uuid: &str) -> Option<Binding> {
    Binding::from_value(
        &json!({ "accountUuid": uuid, "organizationUuid": "o-1", "email": "me@example.com", "organization": "Example Inc" }),
    )
}

fn account(name: &str) -> MintAccount {
    MintAccount {
        name: name.into(),
        email: Some("me@example.com".into()),
        organization: Some("Example Inc".into()),
        binding: binding("a-1"),
    }
}

/// Claude's token endpoint and profile: `who` is whose login the consent made.
fn claude(who: &'static str, token_status: u16) -> (Endpoints, Requests) {
    let (base, seen) = http_server(move |r: &Seen| {
        if r.path() == "/token" {
            return if token_status == 200 {
                Answer::ok(&json!({
                    "access_token": "access-not-real", "refresh_token": "refresh-not-real", "expires_in": 7200,
                    "scope": "user:profile user:inference",
                }))
            } else {
                Answer::status(token_status, "{}")
            };
        }
        Answer::ok(&json!({
            "account": { "uuid": who, "email": if who == "a-1" { "me@example.com" } else { "other@example.com" }, "has_claude_max": true },
            "organization": { "uuid": "o-1", "name": "Example Inc", "organization_type": "claude_max", "rate_limit_tier": "default_claude_max_5x" },
        }))
    });
    (
        Endpoints {
            token: format!("{base}/token"),
            profile: format!("{base}/profile"),
        },
        seen,
    )
}

type Settled = Mutex<Vec<(String, Minted)>>;

struct Run {
    results: Vec<(String, Option<String>)>,
    settled: Settled,
    wrong: Mutex<Vec<(String, String)>>,
}

/// Runs a batch while `visit` plays the person and the browser, from a thread that starts when the page is up.
fn batch(
    endpoints: Endpoints,
    timeout: Duration,
    visit: impl FnOnce(&str) + Send + 'static,
) -> Run {
    let settled: Settled = Mutex::default();
    let wrong: Mutex<Vec<(String, String)>> = Mutex::default();
    let visit = Mutex::new(Some(visit));
    let handle: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);
    let on_page = |page: &str, _: &[(String, String)], _: &[String]| {
        let page = page.replace("localhost", "127.0.0.1");
        let visit = visit.lock().unwrap().take().unwrap();
        *handle.lock().unwrap() = Some(std::thread::spawn(move || visit(&page)));
    };
    let on_settled = |name: &str, minted: &Minted| -> Result<()> {
        settled
            .lock()
            .unwrap()
            .push((name.to_owned(), minted.clone()));
        Ok(())
    };
    let on_wrong = |name: &str, why: &str| {
        wrong
            .lock()
            .unwrap()
            .push((name.to_owned(), why.to_owned()))
    };
    let ux = MintUx {
        on_page: &on_page,
        on_settled: &on_settled,
        on_wrong: &on_wrong,
        timeout,
        // Long enough for the test's last look at the page after the batch ended.
        linger: Duration::from_millis(500),
        endpoints: Some(endpoints),
    };
    let results = mint_logins(vec![account("work")], "mini", vec![], &[], &ux).unwrap();
    if let Some(h) = handle.lock().unwrap().take() {
        h.join().unwrap();
    }
    Run {
        results,
        settled,
        wrong,
    }
}

fn no_redirect() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

fn query_of(location: &str) -> std::collections::HashMap<String, String> {
    url::Url::parse(location)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}

#[test]
fn an_account_signs_in_through_its_own_link_and_the_login_is_minted_for_it() {
    let (endpoints, seen) = claude("a-1", 200);
    let run = batch(endpoints, Duration::from_secs(10), |page| {
        let http = no_redirect();
        let list = http.get(page).send().unwrap().text().unwrap();
        assert!(
            list.contains("Sign in 1 Claude account for mini") && list.contains("me@example.com"),
            "{list}"
        );
        let start = http.get(format!("{page}a/1")).send().unwrap();
        assert_eq!(start.status(), 302);
        let q = query_of(start.headers()["location"].to_str().unwrap());
        assert_eq!(q["client_id"], OAUTH_CLIENT_ID);
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["login_hint"], "me@example.com");
        assert!(
            q["redirect_uri"].starts_with("http://localhost:")
                && q["redirect_uri"].ends_with("/callback")
        );
        assert!(q["scope"].contains("user:inference") && q["scope"].contains("user:mcp_servers"));
        let base = page
            .split("/a/")
            .next()
            .unwrap()
            .split('/')
            .take(3)
            .collect::<Vec<_>>()
            .join("/");
        let back = http
            .get(format!(
                "{base}/callback?code=the-code&state={}",
                q["state"]
            ))
            .send()
            .unwrap();
        assert!(back.text().unwrap().contains("Signed in"));
        let state: Value = http
            .get(format!("{page}state"))
            .send()
            .unwrap()
            .json()
            .unwrap();
        assert_eq!(state["accounts"][0]["status"], "done");
    });
    assert_eq!(run.results, [("work".to_owned(), None)]);
    let settled = run.settled.lock().unwrap();
    assert_eq!(settled.len(), 1);
    let oauth = &settled[0].1.blob["claudeAiOauth"];
    assert_eq!(oauth["accessToken"], "access-not-real");
    assert_eq!(oauth["refreshToken"], "refresh-not-real");
    assert_eq!(oauth["subscriptionType"], "max");
    assert_eq!(oauth["rateLimitTier"], "default_claude_max_5x");
    assert_eq!(oauth["scopes"], json!(["user:profile", "user:inference"]));
    assert!(oauth["expiresAt"].as_i64().unwrap() > now_ms() + 7_000_000);
    assert_eq!(settled[0].1.owner.account_uuid, "a-1");
    let asked = seen.lock().unwrap();
    let exchange: Value = serde_json::from_str(&asked[0].body).unwrap();
    assert_eq!(exchange["grant_type"], "authorization_code");
    assert_eq!(exchange["code"], "the-code");
    assert_eq!(exchange["client_id"], OAUTH_CLIENT_ID);
    assert_eq!(
        asked[1].header("authorization"),
        Some("Bearer access-not-real")
    );
    assert_eq!(asked[1].header("anthropic-beta"), Some("oauth-2025-04-20"));
}

#[test]
fn a_consent_made_as_another_account_is_refused_with_the_way_to_try_again_and_nothing_is_kept() {
    let (endpoints, _) = claude("a-9", 200);
    let run = batch(endpoints, Duration::from_secs(10), |page| {
        let http = no_redirect();
        let start = http.get(format!("{page}a/1")).send().unwrap();
        let q = query_of(start.headers()["location"].to_str().unwrap());
        let base = page.split('/').take(3).collect::<Vec<_>>().join("/");
        let text = http
            .get(format!("{base}/callback?code=c&state={}", q["state"]))
            .send()
            .unwrap()
            .text()
            .unwrap();
        assert!(
            text.contains("That was another account")
                && text.contains("other@example.com")
                && text.contains("Try again"),
            "{text}"
        );
        // A second answer for the same attempt is not one zclaude asked for.
        let again = http
            .get(format!("{base}/callback?code=x&state={}", q["state"]))
            .send()
            .unwrap();
        assert_eq!(again.status(), 400);
        let state: Value = http
            .get(format!("{page}state"))
            .send()
            .unwrap()
            .json()
            .unwrap();
        assert_eq!(state["accounts"][0]["status"], "wrong");
        assert_eq!(
            http.post(format!("{page}finish")).send().unwrap().status(),
            204
        );
    });
    assert!(
        run.settled.lock().unwrap().is_empty(),
        "the other account's login was dropped"
    );
    assert_eq!(run.wrong.lock().unwrap().len(), 1);
    assert_eq!(
        run.results[0].1.as_deref(),
        Some("that was other@example.com · Example Inc")
    );
}

#[test]
fn a_refused_exchange_and_an_answer_with_an_error_fail_the_row_without_ending_the_batch() {
    let (endpoints, _) = claude("a-1", 400);
    let run = batch(endpoints, Duration::from_secs(10), |page| {
        let http = no_redirect();
        let base = page.split('/').take(3).collect::<Vec<_>>().join("/");
        let go = |query: &str| {
            let q = query_of(
                http.get(format!("{page}a/1")).send().unwrap().headers()["location"]
                    .to_str()
                    .unwrap(),
            );
            http.get(format!("{base}/callback?{query}&state={}", q["state"]))
                .send()
                .unwrap()
                .text()
                .unwrap()
        };
        assert!(go("code=c").contains("HTTP 400"));
        assert!(go("error=access_denied").contains("access_denied"));
        http.post(format!("{page}finish")).send().unwrap();
    });
    assert!(
        run.results[0]
            .1
            .as_deref()
            .unwrap()
            .contains("access_denied")
    );
    assert!(run.settled.lock().unwrap().is_empty());
}

#[test]
fn a_batch_nobody_visits_ends_at_its_timeout_naming_what_was_not_signed_in() {
    let (endpoints, _) = claude("a-1", 200);
    let run = batch(endpoints, Duration::from_millis(400), |_| {});
    assert_eq!(
        run.results,
        [(
            "work".to_owned(),
            Some("not signed in before the batch ended".to_owned())
        )]
    );
}

#[test]
fn a_browser_on_another_device_is_sent_to_claude_for_a_code_to_paste() {
    let (endpoints, _) = claude("a-1", 200);
    let on_page = |_: &str, _: &[(String, String)], _: &[String]| {};
    let on_settled = |_: &str, _: &Minted| -> Result<()> { Ok(()) };
    let on_wrong = |_: &str, _: &str| {};
    let ux = MintUx {
        on_page: &on_page,
        on_settled: &on_settled,
        on_wrong: &on_wrong,
        timeout: Duration::from_secs(5),
        linger: Duration::ZERO,
        endpoints: Some(endpoints),
    };
    let shared = Shared::new(
        vec![Row {
            id: "1".into(),
            account: account("work"),
            status: Status::Waiting,
            detail: None,
        }],
        "mini",
        4000,
        "key".into(),
        &ux,
        vec![],
    )
    .unwrap();
    let get = |path: &str, method: &str, body: &str, peer: &str| {
        let request = Request {
            method: method.into(),
            path: path.into(),
            query: vec![],
            host: None,
            body: body.into(),
        };
        handle(&request, peer, &shared)
    };
    // Pasting before the link was opened is refused with what to do.
    let early = get("/key/code/1", "POST", "abc", "192.168.1.9");
    assert_eq!(early.status, 409);
    assert!(early.body.contains("open this account's link first"));
    // From another address: the paste redirect, not localhost.
    let start = get("/key/a/1", "GET", "", "192.168.1.9");
    let q = query_of(start.location.as_deref().unwrap());
    assert_eq!(q["redirect_uri"], PASTE_REDIRECT);
    // The code as Claude shows it: `code#state`.
    let done = get(
        "/key/code/1",
        "POST",
        &format!("pasted-code#{}", q["state"]),
        "192.168.1.9",
    );
    assert_eq!(done.status, 200);
    assert!(done.body.contains("\"done\""), "{}", done.body);
    // From this machine: its own callback.
    let local = get("/key/a/1", "GET", "", "127.0.0.1");
    assert_eq!(
        local.status, 200,
        "an account already signed in just says so"
    );
    assert!(local.body.contains("Signed in"));
}

#[test]
fn a_bare_pasted_code_takes_the_newest_paste_attempt_and_oversized_ones_are_refused() {
    let (endpoints, _) = claude("a-1", 200);
    let on_page = |_: &str, _: &[(String, String)], _: &[String]| {};
    let on_settled = |_: &str, _: &Minted| -> Result<()> {
        Err(SyncError::local("the vault would not take it"))
    };
    let on_wrong = |_: &str, _: &str| {};
    let ux = MintUx {
        on_page: &on_page,
        on_settled: &on_settled,
        on_wrong: &on_wrong,
        timeout: Duration::from_secs(5),
        linger: Duration::ZERO,
        endpoints: Some(endpoints),
    };
    let shared = Shared::new(
        vec![Row {
            id: "1".into(),
            account: account("work"),
            status: Status::Waiting,
            detail: None,
        }],
        "mini",
        4000,
        "key".into(),
        &ux,
        vec![],
    )
    .unwrap();
    let call = |path: &str, method: &str, body: &str| {
        handle(
            &Request {
                method: method.into(),
                path: path.into(),
                query: vec![],
                host: None,
                body: body.into(),
            },
            "10.0.0.2",
            &shared,
        )
    };
    assert_eq!(call("/key/a/1", "GET", "").status, 302);
    assert_eq!(call("/key/code/1", "POST", &"x".repeat(5000)).status, 409);
    let answer = call("/key/code/1", "POST", "bare-code");
    // The send to the vault failed: the row says so and its link works again.
    assert!(
        answer.body.contains("failed") && answer.body.contains("would not take it"),
        "{}",
        answer.body
    );
    assert_eq!(call("/key/a/1", "GET", "").status, 302);
    assert_eq!(call("/other/a/1", "GET", "").status, 404);
    assert_eq!(call("/key/a/9", "GET", "").status, 404);
}

#[test]
fn the_subscription_comes_from_the_organisation_then_the_account() {
    let of = |org: &str, max: bool, pro: bool| {
        subscription_of(
            &json!({ "organization": { "organization_type": org }, "account": { "has_claude_max": max, "has_claude_pro": pro } }),
        )
    };
    assert_eq!(of("claude_enterprise", true, false), Some("enterprise"));
    assert_eq!(of("claude_team", false, false), Some("team"));
    assert_eq!(of("", true, true), Some("max"));
    assert_eq!(of("", false, true), Some("pro"));
    assert_eq!(of("", false, false), None);
}

#[test]
fn every_page_escapes_what_it_shows() {
    let row = PageRow {
        id: "1",
        name: "<b>x</b>",
        email: Some("a\"@x.com"),
        organization: Some("O&Co"),
    };
    let page = batch_page(&[row], "mini <script>", "http://h/k/");
    assert!(
        !page.contains("<b>x</b>")
            && !page.contains("mini <script>")
            && page.contains("&#60;b&#62;"),
        "{page}"
    );
    assert_eq!(escape("a<>&\"'"), "a&#60;&#62;&#38;&#34;&#39;");
}
