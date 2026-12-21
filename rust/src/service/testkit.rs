//! Test scaffolding: a local HTTP server standing in for a token or models
//! endpoint, and a scratch home with registered profiles. Nothing here touches
//! a real login, Keychain item or service.

use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::model::testkit::{Answer, Requests, http_server};

use crate::model::paths::Home;
use crate::model::registry::{Kind, Profile, Provider, Registry};
use serde_json::{Value, json};

/// A scripted answer: a status and a JSON body.
pub fn answer(status: u16, body: &Value) -> Answer {
    Answer::status(status, &body.to_string())
}

/// A server that answers each request with the next scripted answer (the last
/// repeats) and records every request (`model::testkit`'s server).
pub struct Fake {
    pub url: String,
    pub seen: Requests,
}

impl Fake {
    pub fn start(answers: Vec<Answer>) -> Self {
        let turn = AtomicUsize::new(0);
        let (url, seen) = http_server(move |_| {
            let at = turn.fetch_add(1, Ordering::SeqCst);
            answers
                .get(at.min(answers.len().saturating_sub(1)))
                .cloned()
                .unwrap_or_else(|| Answer::status(500, "{}"))
        });
        Self { url, seen }
    }

    pub fn calls(&self) -> usize {
        self.seen.lock().unwrap().len()
    }

    pub fn body(&self, n: usize) -> Value {
        serde_json::from_str(&self.seen.lock().unwrap()[n].body).unwrap_or(Value::Null)
    }
}

/// A URL nothing listens on.
pub fn closed_port_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

/// A scratch home with Anthropic profiles registered by core's own writer.
pub struct Scratch {
    pub dir: tempfile::TempDir,
    pub home: Home,
}

impl Scratch {
    pub fn new(profiles: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("zc"));
        let registry = Registry {
            profiles: profiles
                .iter()
                .map(|name| Profile {
                    name: (*name).to_owned(),
                    kind: Kind::Login {
                        provider: Provider::Anthropic,
                        dir: Self::dir_in(dir.path(), name),
                        share_config: false,
                        share_history: false,
                        account: None,
                    },
                    created_at: None,
                    lock: None,
                    label: None,
                    roles: Vec::new(),
                })
                .collect(),
        };
        registry.write(&home.registry()).unwrap();
        Self { dir, home }
    }

    fn dir_in(root: &std::path::Path, name: &str) -> String {
        // Spelled as a configuration directory is, on every system (Windows: `C:/...`).
        crate::model::paths::canonical_config_dir(
            &format!("{}/profiles/{name}/home", root.display()),
            std::path::Path::new("/"),
        )
        .unwrap_or_default()
    }

    /// The canonical config directory of a profile.
    pub fn dir(&self, name: &str) -> String {
        Self::dir_in(self.dir.path(), name)
    }

    /// The Keychain service Claude Code keeps a profile's login under.
    pub fn service(&self, name: &str) -> String {
        crate::model::paths::claude_credential_service(Some(&self.dir(name)))
    }
}

/// A login blob as Claude Code writes it, with extra keys that a refresh must keep.
pub fn login(access: &str, refresh: &str, expires_at: u64) -> String {
    json!({
        "claudeAiOauth": {
            "accessToken": access,
            "refreshToken": refresh,
            "expiresAt": expires_at,
            "scopes": ["user:inference"],
            "subscriptionType": "max",
            "rateLimitTier": "default_claude_max_5x",
        },
        "other": {"kept": true},
    })
    .to_string()
}
