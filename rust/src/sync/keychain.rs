//! zclaude's own Keychain items, written and removed through the pinned
//! `/usr/bin/security` (src/credentials/keychain.js). Reads go through core's
//! reader. Which items may be touched is a type, not a convention: the default
//! login's bare `Claude Code-credentials` cannot be named here ([`OwnItem`]
//! refuses it), because it belongs to Claude Code.

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::model::credentials::{ReadError, SECURITY_BIN, SystemSecurity, read_keychain};

/// `security -i` reads stdin with a 4096-byte buffer; leave headroom.
const STDIN_LINE_LIMIT: usize = 4096 - 64;
const NOT_FOUND: i32 = 44;
const SHUT_OUT: i32 = 36;
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum KeychainError {
    /// The item is not zclaude's: the default login is never served or written.
    #[error("{0} is not a zclaude item")]
    NotOwn(String),
    /// This process's session may not use the Keychain (an SSH session).
    #[error("the Keychain is shut out for {0}")]
    ShutOut(String),
    #[error("{0}")]
    Failed(String),
}

/// A Keychain item that is zclaude's own: its Z.ai keys (`zclaude`), sync's
/// secrets (`zclaude-sync-...`) and the profiles' logins (`Claude Code-credentials-<8 hex>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnItem {
    service: String,
}

impl OwnItem {
    pub fn new(service: &str) -> Result<Self, KeychainError> {
        let word = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        };
        let own = service == "zclaude"
            || service.strip_prefix("zclaude-").is_some_and(word)
            || service
                .strip_prefix("Claude Code-credentials-")
                .is_some_and(|h| {
                    h.len() == 8
                        && h.chars()
                            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
                });
        if own {
            Ok(Self {
                service: service.to_owned(),
            })
        } else {
            Err(KeychainError::NotOwn(service.to_owned()))
        }
    }

    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }
}

struct Ran {
    code: i32,
    stderr: String,
}

fn shut_out(ran: &Ran) -> bool {
    ran.code == SHUT_OUT
        || ran.stderr.contains("interaction is not allowed")
        || ran.stderr.contains("-25308")
}

fn run(args: &[&str], stdin: Option<&str>) -> Ran {
    let failed = |stderr: String| Ran { code: -1, stderr };
    let Ok(mut child) = Command::new(SECURITY_BIN)
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return failed(format!("{SECURITY_BIN} could not be started"));
    };
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(text.as_bytes());
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut stderr = String::new();
                if let Some(mut err) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
                }
                return Ran {
                    code: status.code().unwrap_or(-1),
                    stderr,
                };
            }
            Ok(None) if started.elapsed() < TIMEOUT => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return failed("security timed out".into());
            }
        }
    }
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// An item's text; `None` when there is none. A refusal is an error, never "absent".
pub fn read(item: &OwnItem, account: &str) -> Result<Option<String>, KeychainError> {
    read_keychain(&SystemSecurity, item.service(), account).map_err(|e| match e {
        ReadError::ShutOut(service) => KeychainError::ShutOut(service),
        ReadError::Failed { .. } => KeychainError::Failed(e.to_string()),
    })
}

/// Write an item (replacing any) and read it back: `security -i` can truncate a long
/// line and report nothing, and this is a secret.
pub fn write(item: &OwnItem, account: &str, secret: &str) -> Result<(), KeychainError> {
    let hex = crate::model::paths::hex(secret.as_bytes());
    let command = format!(
        "add-generic-password -U -a {} -s {} -X {hex}\n",
        quote(account),
        quote(item.service())
    );
    let via_stdin = command.len() <= STDIN_LINE_LIMIT;
    let ran = if via_stdin {
        run(&["-i"], Some(&command))
    } else {
        run(
            &[
                "add-generic-password",
                "-U",
                "-a",
                account,
                "-s",
                item.service(),
                "-X",
                &hex,
            ],
            None,
        )
    };
    // `security -i` exits 0 when the command it ran failed, so its stderr counts.
    let lowered = ran.stderr.to_lowercase();
    let failed = ran.code != 0
        || (via_stdin
            && (lowered.contains("error") || lowered.contains("failed") || shut_out(&ran)));
    if failed && shut_out(&ran) {
        return Err(KeychainError::ShutOut(item.service().to_owned()));
    }
    if failed {
        return Err(KeychainError::Failed(format!(
            "Could not write the {} item: {}",
            item.service(),
            detail(&ran)
        )));
    }
    match read(item, account)? {
        Some(stored) if stored == secret => Ok(()),
        _ => Err(KeychainError::Failed(format!(
            "The {} item did not read back as written.",
            item.service()
        ))),
    }
}

fn detail(ran: &Ran) -> String {
    match ran.stderr.trim() {
        "" => format!("security exited {}", ran.code),
        text => text.to_owned(),
    }
}

/// Remove an item; whether there was one.
pub fn remove(item: &OwnItem, account: &str) -> Result<bool, KeychainError> {
    let ran = run(
        &[
            "delete-generic-password",
            "-a",
            account,
            "-s",
            item.service(),
        ],
        None,
    );
    match ran.code {
        0 => Ok(true),
        NOT_FOUND => Ok(false),
        _ if shut_out(&ran) => Err(KeychainError::ShutOut(item.service().to_owned())),
        _ => Err(KeychainError::Failed(format!(
            "Could not remove the {} item: {}",
            item.service(),
            detail(&ran)
        ))),
    }
}

#[cfg(test)]
mod keychain_tests {
    use super::*;

    #[test]
    fn only_zclaudes_own_items_can_be_named() {
        for ok in [
            "zclaude",
            "zclaude-sync-vault",
            "Claude Code-credentials-0a1b2c3d",
        ] {
            assert!(OwnItem::new(ok).is_ok(), "{ok}");
        }
        for refused in [
            "Claude Code-credentials",
            "Claude Code-credentials-0A1B2C3D",
            "Claude Code-credentials-0a1b2c3",
            "zclaude-",
            "zclaude sync",
            "other",
        ] {
            assert!(OwnItem::new(refused).is_err(), "{refused}");
        }
    }
}
