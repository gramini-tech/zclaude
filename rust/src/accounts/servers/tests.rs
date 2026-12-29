use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use url::Url;

use super::*;
use crate::accounts::test_support::Scratch;
use crate::model::testkit::{Answer, Seen, http_server};

/// A server, and the service that signs people in for it.
fn service(given: &Mutex<u32>, seen: &Seen) -> Answer {
    let base = format!("http://{}", seen.header("host").unwrap());
    match seen.path() {
        "/mcp" => Answer::status(401, "").with_header(
            "www-authenticate",
            &format!(r#"Bearer resource_metadata="{base}/about", scope="read""#),
        ),
        "/about" => Answer::ok(&json!({
            "resource": format!("{base}/mcp"), "authorization_servers": [base],
        })),
        "/.well-known/oauth-authorization-server" => Answer::ok(&json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "registration_endpoint": format!("{base}/register"),
            "revocation_endpoint": format!("{base}/revoke"),
            "code_challenge_methods_supported": ["S256"],
            "authorization_response_iss_parameter_supported": true,
        })),
        "/register" => {
            Answer::ok(&json!({ "client_id": "c-1", "token_endpoint_auth_method": "none" }))
        }
        "/token" => {
            assert_eq!(seen.form("client_id").as_deref(), Some("c-1"));
            assert_eq!(seen.form("resource"), Some(format!("{base}/mcp")));
            if seen.form("refresh_token").as_deref() == Some("r-2") {
                return Answer::status(400, r#"{"error":"invalid_grant"}"#);
            }
            let mut given = given.lock().unwrap();
            *given += 1;
            Answer::ok(
                &json!({ "access_token": format!("a-{given}"), "expires_in": 3600,
                "refresh_token": format!("r-{given}"), "token_type": "Bearer" }),
            )
        }
        "/revoke" => Answer::ok(&json!({})),
        _ => Answer::status(404, ""),
    }
}

struct Bed {
    scratch: Scratch,
    url: String,
}

impl Bed {
    fn does(&self, what: Value) -> Value {
        let mut what = what;
        what.as_object_mut()
            .unwrap()
            .insert("url".into(), self.url.clone().into());
        let read = serde_json::from_value(what).unwrap();
        step(&self.scratch.home, &self.scratch.env, read).unwrap()
    }

    fn token(&self, need: Value) -> Value {
        let mut need = need;
        need.as_object_mut()
            .unwrap()
            .insert("step".into(), "token".into());
        self.does(need)["token"].take()
    }

    /// Wait until the sign-in stands so.
    fn until(&self, state: &str, is_there: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let now = self.does(json!({ "step": "look" }));
            if now["flow"]["state"] == state && is_there(&now) {
                return now;
            }
            assert!(Instant::now() < until, "{now}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Sign in, with what the browser is sent back with; what it was asked, and what came of it.
    fn sign_in(&self, issuer: &str) -> (BTreeMap<String, String>, Value) {
        self.does(json!({ "step": "start" }));
        let shown = self.until("waiting", |now| now["flow"]["url"].is_string());
        let url = Url::parse(shown["flow"]["url"].as_str().unwrap()).unwrap();
        let asked: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        let back = format!(
            "{}?code=x&state={}&iss={issuer}",
            asked["redirect_uri"], asked["state"]
        );
        self.does(json!({ "step": "code", "code": back }));
        let done = self.until("done", |_| true);
        (asked, done["flow"]["result"].clone())
    }
}

#[test]
fn a_login_is_made_told_to_sessions_renewed_widened_and_ended() {
    let given = Mutex::new(0);
    let (base, seen) = http_server(move |seen| service(&given, seen));
    let bed = Bed {
        scratch: Scratch::new(),
        url: format!("{base}/mcp"),
    };
    assert_eq!(bed.token(json!({})), Value::Null, "nobody has signed in");

    let (_, refused) = bed.sign_in("https://other.example");
    assert_eq!(refused["ok"], false, "another service answered: {refused}");
    let (asked, done) = bed.sign_in(&base);
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!((&*asked["scope"], &*asked["client_id"]), ("read", "c-1"));
    assert_eq!(asked["resource"], bed.url);
    assert_eq!(bed.does(json!({ "step": "look" }))["signedIn"], true);
    assert_eq!(bed.token(json!({})), "a-1");
    assert_eq!(
        bed.token(json!({ "refused": "a-0" })),
        "a-1",
        "that was an older one"
    );
    assert_eq!(bed.token(json!({ "refused": "a-1" })), "a-2");

    // The server wants more than the login has: the next sign-in asks for both, as the same client.
    assert_eq!(bed.token(json!({ "scope": "write" })), Value::Null);
    let (asked, _) = bed.sign_in(&base);
    assert_eq!(asked["scope"], "read write");
    assert_eq!(bed.token(json!({})), "a-3");

    assert_eq!(
        bed.does(json!({ "step": "logout" }))["removed"],
        json!(["file"])
    );
    assert_eq!(bed.token(json!({})), Value::Null);
    let seen = seen.lock().unwrap();
    let ended = seen.iter().find(|s| s.path() == "/revoke").unwrap();
    assert_eq!(ended.form("token").as_deref(), Some("r-3"));
}

#[test]
fn a_login_that_the_service_has_ended_asks_for_a_sign_in_and_keeps_its_client() {
    let given = Mutex::new(1);
    let (base, seen) = http_server(move |seen| service(&given, seen));
    let bed = Bed {
        scratch: Scratch::new(),
        url: format!("{base}/mcp"),
    };
    bed.sign_in(&base);
    assert_eq!(bed.token(json!({ "refused": "a-2" })), Value::Null);
    assert_eq!(bed.does(json!({ "step": "look" }))["signedIn"], false);
    bed.sign_in(&base);
    assert_eq!(bed.token(json!({})), "a-3");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.iter().filter(|s| s.path() == "/register").count(), 1);
}

#[test]
fn a_person_s_surface_is_never_told_a_token() {
    let scratch = Scratch::new();
    let emit = |_: Value| {};
    let ctx = Ctx {
        home: &scratch.home,
        env: &scratch.env,
        emit: &emit,
    };
    let call = Call::new(
        "POST",
        "mcp/login",
        json!({ "step": "token", "url": "https://a.example" }),
    );
    assert!(api(&ctx, &call).unwrap().is_err());
}
