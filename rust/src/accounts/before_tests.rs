use std::collections::BTreeMap;

use super::*;
use crate::accounts::test_support::{Scratch, add, call, put};
use crate::fleet::store::now;
use crate::model::keychain::KeychainError;

/// The system's secure store as the version before left it.
#[derive(Default)]
struct Kept {
    items: BTreeMap<(String, String), String>,
    is_shut: bool,
}

impl Keychain for Kept {
    fn read(&self, service: &str, account: &str) -> Result<Option<String>, KeychainError> {
        if self.is_shut {
            return Err(KeychainError::Failed("shut".to_owned()));
        }
        let at = (service.to_owned(), account.to_owned());
        Ok(self.items.get(&at).cloned())
    }

    fn write(&self, _: &str, _: &str, _: &str) -> Result<(), KeychainError> {
        unreachable!("the old ones stay as they are")
    }

    fn remove(&self, _: &str, _: &str) -> Result<bool, KeychainError> {
        unreachable!("the old ones stay as they are")
    }

    fn is_there(&self, _: &Env) -> bool {
        true
    }
}

impl Kept {
    fn with(mut self, service: &str, account: &str, secret: &Value) -> Self {
        let text = secret
            .as_str()
            .map_or_else(|| secret.to_string(), str::to_owned);
        self.items
            .insert((service.to_owned(), account.to_owned()), text);
        self
    }
}

fn grant(token: &str) -> Value {
    json!({
        "company": "xai", "accessToken": token, "refreshToken": "r-1", "expiresAtMs": 77,
        "clientId": "c", "account": "me", "site": "https://auth.x.ai",
        "tokenUrl": "https://auth.x.ai/t", "apiBase": "https://api.x.ai/v1"
    })
}

/// A machine as the version before left it: some of it in the secure store, some in files.
fn left() -> (Scratch, Kept) {
    let scratch = Scratch::new();
    add(&scratch, "grok", "xai", &json!({ "way": "subscription" }));
    add(&scratch, "filed", "xai", &json!({ "way": "subscription" }));
    let made = json!({ "apiKey": "removed-before-0", "limits": { "plan": "metered", "dailyBudgetUsd": 2 } });
    add(&scratch, "typed", "xai", &made);
    // The version before had no such store.
    std::fs::remove_dir_all(scratch.home.fleet()).unwrap();
    add(&scratch, "plan", "xai", &made);
    call(
        &scratch,
        "POST",
        "profiles/plan/login",
        json!({ "step": "logout" }),
    )
    .0
    .unwrap();
    let at = |rel: &str| scratch.path(&format!("cdeck/{rel}"));
    put(
        &at("profiles/filed/oauth-login.json"),
        &grant("a-filed").to_string(),
    );
    put(
        &at("profiles/typed/zai-credentials.json"),
        &json!({ "apiKey": "k-typed", "email": "me@example.com", "source": "manual" }).to_string(),
    );
    put(
        &at("mcp.json"),
        &json!({ "mcpServers": { "a": { "url": "https://a.example/mcp" }, "b": { "command": "b" } } })
            .to_string(),
    );
    put(
        &at("sync/google-oauth.json"),
        &json!({ "fetchedAt": 1, "config": { "client_id": "c", "client_secret": "s",
            "auth_uri": "https://a.example", "token_uri": "https://t.example" } })
        .to_string(),
    );
    put(
        &at("sync/state.json"),
        &json!({ "email": "me@example.com" }).to_string(),
    );
    let server = format!("mcp:{}", servers::kept_at("https://a.example/mcp").name);
    let kept = Kept::default()
        .with("cdeck", "oauth:grok", &grant("a-grok"))
        .with("cdeck", "zai:plan", &json!("k-plan"))
        .with(
            "cdeck",
            &server,
            &json!({ "accessToken": "a-server", "expiresAtMs": 88 }),
        )
        .with(
            "cdeck-sync-google",
            &credential_account(&scratch.env),
            &json!("r-google"),
        );
    (scratch, kept)
}

#[test]
fn what_a_machine_kept_by_itself_comes_into_the_store_once() {
    let (scratch, mut kept) = left();
    let take = |kept: &Kept| take_over(&scratch.home, &scratch.env, kept);
    kept.is_shut = true;
    take(&kept).unwrap_err();
    kept.is_shut = false;
    take(&kept).unwrap();

    let is = |key: &Key, at: &str| {
        let held = now(&scratch.home).unwrap();
        let value: Value = held.entries.get(key).unwrap_or_default();
        value.pointer(at).cloned().unwrap_or_default()
    };
    let google = Kind::Google.alone();
    let server = servers::kept_at("https://a.example/mcp");
    let expected = [
        (
            Kind::Login.of("grok"),
            "/grant/accessToken",
            json!("a-grok"),
        ),
        (Kind::Login.of("grok"), "/until_ms", json!(77)),
        (
            Kind::Login.of("filed"),
            "/grant/accessToken",
            json!("a-filed"),
        ),
        (Kind::ApiKey.of("typed"), "/email", json!("me@example.com")),
        (server, "/until_ms", json!(88)),
        (google.clone(), "/refreshToken", json!("r-google")),
        (google, "/client/client_id", json!("c")),
    ];
    for (key, at, value) in &expected {
        assert_eq!(is(key, at), *value, "{key} {at}");
    }
    // Signed out in the store: that counts, whatever is still kept elsewhere.
    assert_eq!(is(&Kind::ApiKey.of("plan"), ""), Value::Null);

    let again = kept.with("cdeck", "oauth:grok", &grant("a-older"));
    take(&again).unwrap();
    assert_eq!(is(&expected[0].0, expected[0].1), "a-grok", "only once");
}
