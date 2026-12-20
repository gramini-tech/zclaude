//! Test scaffolding: a local HTTP server standing in for a token or models
//! endpoint, and a scratch home with registered profiles. Nothing here touches
//! a real login, Keychain item or service.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use crate::model::paths::Home;
use crate::model::registry::{Kind, Profile, Provider, Registry};
use serde_json::{Value, json};

/// One scripted answer.
pub struct Answer {
    pub status: u16,
    pub body: Value,
}

pub fn answer(status: u16, body: Value) -> Answer {
    Answer { status, body }
}

/// A server that answers each connection with the next scripted answer (the last repeats) and records every request body.
pub struct Fake {
    pub url: String,
    pub bodies: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    pub fn start(answers: Vec<Answer>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let seen_bodies = Arc::clone(&bodies);
        std::thread::spawn(move || {
            for (turn, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else { break };
                let mut raw = Vec::new();
                let mut buffer = [0u8; 4096];
                let body_at = loop {
                    let n = stream.read(&mut buffer).unwrap_or(0);
                    raw.extend_from_slice(&buffer[..n]);
                    if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                    if n == 0 {
                        break raw.len();
                    }
                };
                let head = String::from_utf8_lossy(&raw[..body_at]).into_owned();
                let length = head
                    .lines()
                    .find_map(|l| {
                        l.to_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                while raw.len() < body_at + length {
                    let n = stream.read(&mut buffer).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buffer[..n]);
                }
                seen_bodies
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&raw[body_at..]).into_owned());
                let pick = turn.min(answers.len().saturating_sub(1));
                let (status, body) = answers
                    .get(pick)
                    .map_or((500, json!({})), |a| (a.status, a.body.clone()));
                let text = body.to_string();
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        Self { url, bodies }
    }

    pub fn calls(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }

    pub fn body(&self, n: usize) -> Value {
        serde_json::from_str(&self.bodies.lock().unwrap()[n]).unwrap_or(Value::Null)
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
                    label: None,
                })
                .collect(),
        };
        registry.write(&home.registry()).unwrap();
        Self { dir, home }
    }

    fn dir_in(root: &std::path::Path, name: &str) -> String {
        format!("{}/profiles/{name}/home", root.display())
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
