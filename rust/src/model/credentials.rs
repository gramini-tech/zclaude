//! Claude Code logins, read only (src/credentials/keychain.js, formats spec
//! 3.1-3.3). On macOS a profile's login is a Keychain item Claude Code writes
//! through `/usr/bin/security`; reading through the same pinned binary keeps
//! its access list from prompting. Elsewhere it is `<dir>/.credentials.json`.
//!
//! The default login (`Claude Code-credentials`) belongs to Claude Code, its
//! editor extension and the desktop app: cdeck may read it and must never
//! write or refresh it. That is a type here, not a convention: [`Login::Default`]
//! exists only on the reading side, and nothing in this crate writes logins.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use crate::model::env::Env;
use crate::model::paths::claude_credential_service;

pub const SECURITY_BIN: &str = "/usr/bin/security";
const NOT_FOUND: i32 = 44;
const SHUT_OUT: i32 = 36;
const TIMEOUT: Duration = Duration::from_secs(5);

/// Which login to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    /// The default login: Claude Code's own, readable, never writable.
    Default { home_dir: PathBuf },
    /// A profile's login, by its canonical config directory.
    Profile { canonical_dir: String },
}

impl Login {
    #[must_use]
    pub fn keychain_service(&self) -> String {
        match self {
            Self::Default { .. } => claude_credential_service(None),
            Self::Profile { canonical_dir } => claude_credential_service(Some(canonical_dir)),
        }
    }

    /// Claude Code's plaintext fallback (Linux, Windows): `<dir>/.credentials.json`,
    /// a literal `/` even on Windows, as Node writes it.
    #[must_use]
    pub fn file(&self) -> PathBuf {
        match self {
            Self::Default { home_dir } => home_dir.join(".claude").join(".credentials.json"),
            Self::Profile { canonical_dir } => {
                PathBuf::from(format!("{canonical_dir}/.credentials.json"))
            }
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ReadError {
    /// The Keychain refused (locked, or an SSH session with no access).
    /// Never read as "signed out": that is how a tool overwrites a login.
    #[error("the Keychain is shut out for {0} (locked, or an SSH session)")]
    ShutOut(String),
    #[error("could not read the {service} item: {detail}")]
    Failed { service: String, detail: String },
}

/// What one `security` run said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `/usr/bin/security`; injectable so tests never touch a real Keychain.
pub trait Security: Sync {
    fn run(&self, args: &[&str]) -> Ran;
    /// The same call with a script for `security -i` on its stdin (cdeck's own writes).
    fn feed(&self, args: &[&str], stdin: Option<&str>) -> Ran;
}

/// The real one: the pinned binary, a 5 s limit, nothing from PATH.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemSecurity;

impl Security for SystemSecurity {
    fn run(&self, args: &[&str]) -> Ran {
        security(args, None)
    }

    fn feed(&self, args: &[&str], stdin: Option<&str>) -> Ran {
        security(args, stdin)
    }
}

/// `/usr/bin/security` with `args` (and `stdin` for `security -i`), under its 5 s limit.
/// A program that would not start or ran past the limit answers code -1 with the reason.
#[must_use]
pub fn security(args: &[&str], stdin: Option<&str>) -> Ran {
    let failed = |stderr: String| Ran {
        code: -1,
        stdout: String::new(),
        stderr,
    };
    match crate::model::proc::run(Command::new(SECURITY_BIN).args(args), stdin, TIMEOUT) {
        Err(_) => failed(format!("{SECURITY_BIN} could not be started")),
        Ok(ran) if ran.timed_out => failed("security timed out".into()),
        Ok(ran) => Ran {
            code: ran.code.unwrap_or(-1),
            stdout: ran.stdout,
            stderr: ran.stderr,
        },
    }
}

/// The account Claude Code keys its item under: `$USER`, then `$LOGNAME`, when
/// they look like a user name, else the literal `claude-code-user` (Node's
/// `credentialAccount`; a different value would address a different item).
#[must_use]
pub fn credential_account(env: &Env) -> String {
    let usable = |v: &&str| {
        !v.is_empty()
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
    };
    env.get("USER")
        .filter(usable)
        .or_else(|| env.get("LOGNAME").filter(usable))
        .unwrap_or("claude-code-user")
        .to_owned()
}

/// Node's `shutOut`: exit 36, or the Keychain's "interaction is not allowed" (-25308).
pub(crate) fn shut_out(ran: &Ran) -> bool {
    ran.code == SHUT_OUT
        || ran.stderr.contains("interaction is not allowed")
        || ran.stderr.contains("-25308")
}

/// A Keychain item's text, `None` when it does not exist (Node's `readCredential`).
pub fn read_keychain(
    security: &impl Security,
    service: &str,
    account: &str,
) -> Result<Option<String>, ReadError> {
    let ran = security.run(&["find-generic-password", "-a", account, "-w", "-s", service]);
    if ran.code == NOT_FOUND {
        return Ok(None);
    }
    if ran.code != 0 {
        if shut_out(&ran) {
            return Err(ReadError::ShutOut(service.to_owned()));
        }
        let detail = match ran.stderr.trim() {
            "" => format!("security exited {}", ran.code),
            text => text.to_owned(),
        };
        return Err(ReadError::Failed {
            service: service.to_owned(),
            detail,
        });
    }
    let secret = ran
        .stdout
        .strip_suffix('\n')
        .map_or(ran.stdout.as_str(), |s| s.strip_suffix('\r').unwrap_or(s));
    crate::model::logger::keep_out(secret);
    Ok((!secret.is_empty()).then(|| secret.to_owned()))
}

/// The login's text from wherever Claude Code keeps it on this platform: the Keychain on
/// macOS, else `<dir>/.credentials.json` ([`crate::model::keychain::claude_uses_keychain`]).
pub fn read_login(
    security: &impl Security,
    login: &Login,
    env: &Env,
) -> Result<Option<String>, ReadError> {
    if crate::model::keychain::claude_uses_keychain(env) {
        return read_keychain(
            security,
            &login.keychain_service(),
            &credential_account(env),
        );
    }
    match std::fs::read_to_string(login.file()) {
        Ok(text) => {
            crate::model::logger::keep_out(&text);
            Ok(Some(text))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ReadError::Failed {
            service: login.file().display().to_string(),
            detail: error.to_string(),
        }),
    }
}

/// The OAuth part of a Claude Code login, as cdeck reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct OAuth {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<f64>,
    /// When the refresh token itself stops working (`refreshTokenExpiresAt`).
    pub refresh_expires_at_ms: Option<f64>,
    pub subscription_type: Option<String>,
    pub rate_limit_tier: Option<String>,
    /// The whole blob, kept in order: a refresh changes only `claudeAiOauth` keys.
    pub blob: Value,
}

/// Node's `parseCredential`: an object with a string `claudeAiOauth.accessToken`, else no login. An
/// empty one is no login either: Claude Code blanks the tokens and keeps the rest when it signs out.
#[must_use]
pub fn parse_login(text: &str) -> Option<OAuth> {
    let blob: Value = serde_json::from_str(text).ok()?;
    let oauth = blob.get("claudeAiOauth")?;
    let text = |f: &str| oauth.get(f).and_then(Value::as_str).map(str::to_owned);
    Some(OAuth {
        access_token: text("accessToken").filter(|token| !token.is_empty())?,
        refresh_token: text("refreshToken"),
        expires_at_ms: oauth.get("expiresAt").and_then(Value::as_f64),
        refresh_expires_at_ms: oauth.get("refreshTokenExpiresAt").and_then(Value::as_f64),
        subscription_type: text("subscriptionType"),
        rate_limit_tier: text("rateLimitTier"),
        blob,
    })
}

impl OAuth {
    /// Node's `needsRefresh`: no numeric expiry, or within five minutes of it.
    #[must_use]
    pub fn needs_refresh(&self, now_ms: f64) -> bool {
        self.expires_at_ms.is_none_or(|at| now_ms + 300_000.0 >= at)
    }

    /// A refresh token's lineage: its fingerprint (the first 16 hex of its SHA-256).
    #[must_use]
    pub fn lineage(&self) -> Option<String> {
        self.refresh_token
            .as_deref()
            .and_then(crate::model::renew_state::fingerprint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A fake `security` that answers from a script and records what it was asked.
    struct Scripted {
        answer: Ran,
        asked: Mutex<Vec<Vec<String>>>,
    }

    impl Security for Scripted {
        fn run(&self, args: &[&str]) -> Ran {
            self.asked
                .lock()
                .unwrap()
                .push(args.iter().map(|a| (*a).to_owned()).collect());
            self.answer.clone()
        }

        fn feed(&self, _args: &[&str], _stdin: Option<&str>) -> Ran {
            self.answer.clone()
        }
    }

    fn answering(code: i32, stdout: &str, stderr: &str) -> Scripted {
        Scripted {
            answer: Ran {
                code,
                stdout: stdout.into(),
                stderr: stderr.into(),
            },
            asked: Mutex::default(),
        }
    }

    /// What a sign-out in Claude Code leaves in the store: the login with its tokens blanked.
    #[test]
    fn a_login_with_no_token_in_it_is_no_login() {
        let text = |token: &str| {
            serde_json::json!({ "claudeAiOauth": { "accessToken": token, "refreshToken": "" } })
                .to_string()
        };
        assert!(parse_login(&text("")).is_none());
        assert!(parse_login(&text("t")).is_some());
    }

    #[test]
    fn reads_as_node_does_and_never_mistakes_a_refusal_for_signed_out() {
        let ok = answering(0, "{\"claudeAiOauth\":{\"accessToken\":\"t\"}}\n", "");
        assert_eq!(
            read_keychain(&ok, "svc", "me").unwrap().as_deref(),
            Some("{\"claudeAiOauth\":{\"accessToken\":\"t\"}}")
        );
        assert_eq!(
            ok.asked.lock().unwrap()[0],
            ["find-generic-password", "-a", "me", "-w", "-s", "svc"]
        );
        assert_eq!(
            read_keychain(&answering(44, "", ""), "svc", "me"),
            Ok(None),
            "absent"
        );
        assert_eq!(
            read_keychain(&answering(0, "\r\n", ""), "svc", "me"),
            Ok(None),
            "empty"
        );
        assert!(matches!(
            read_keychain(&answering(36, "", ""), "svc", "me"),
            Err(ReadError::ShutOut(_))
        ));
        assert!(matches!(
            read_keychain(
                &answering(51, "", "User interaction is not allowed."),
                "svc",
                "me"
            ),
            Err(ReadError::ShutOut(_))
        ));
        assert!(matches!(
            read_keychain(&answering(1, "", "boom"), "svc", "me"),
            Err(ReadError::Failed { .. })
        ));
    }

    #[test]
    fn names_items_and_accounts_as_claude_code_does() {
        let profile = Login::Profile {
            canonical_dir: "/Users/me/.cdeck/accounts/work".into(),
        };
        assert_eq!(
            profile.keychain_service(),
            "Claude Code-credentials-d194a739"
        );
        assert_eq!(
            profile.file(),
            PathBuf::from("/Users/me/.cdeck/accounts/work/.credentials.json")
        );
        let default = Login::Default {
            home_dir: "/Users/u".into(),
        };
        assert_eq!(default.keychain_service(), "Claude Code-credentials");
        assert_eq!(credential_account(&Env::from_pairs([("USER", "me")])), "me");
        assert_eq!(
            credential_account(&Env::from_pairs([("USER", "a b"), ("LOGNAME", "lo")])),
            "lo"
        );
        assert_eq!(credential_account(&Env::default()), "claude-code-user");
    }

    #[test]
    fn parses_a_login_and_knows_when_it_needs_a_refresh() {
        let text = r#"{"claudeAiOauth":{"accessToken":"a","refreshToken":"r","expiresAt":1000000,"subscriptionType":"max","rateLimitTier":"default_claude_max_20x"},"other":1}"#;
        let login = parse_login(text).unwrap();
        assert_eq!(login.subscription_type.as_deref(), Some("max"));
        assert!(!login.needs_refresh(0.0));
        assert!(
            login.needs_refresh(700_000.0),
            "inside five minutes of expiry"
        );
        assert_eq!(
            login.lineage().as_deref(),
            Some("454349e422f05297"),
            "Node's sha256(\"r\").slice(0, 16)"
        );
        assert!(
            parse_login(r#"{"claudeAiOauth":{}}"#).is_none(),
            "no access token, no login"
        );
        assert!(parse_login("not json").is_none());
        let no_expiry = parse_login(r#"{"claudeAiOauth":{"accessToken":"a"}}"#).unwrap();
        assert!(no_expiry.needs_refresh(0.0));
    }

    #[test]
    fn a_login_that_was_read_is_never_shown() {
        let store = answering(
            0,
            r#"{"claudeAiOauth":{"accessToken":"a-made-up-access-token"}}"#,
            "",
        );
        read_keychain(&store, "service", "account").unwrap();
        let shown = crate::model::logger::redact("refused: a-made-up-access-token");
        assert_eq!(shown, "refused: ****oken");
    }
}
