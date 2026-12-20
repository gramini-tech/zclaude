//! zclaude's own Keychain items, read, written and removed through the pinned
//! `/usr/bin/security` in the shape Claude Code uses itself (Node's
//! credentials/keychain.js):
//!
//!   write   add-generic-password -U -a <user> -s <service> -X <hex>   (over `security -i`)
//!   delete  delete-generic-password -a <user> -s <service>
//!
//! Which items may be touched is a type: [`OwnItem`] cannot name the default
//! login's bare `Claude Code-credentials`, which belongs to Claude Code. The value
//! goes as hex (`-X`) so a JSON blob survives the line protocol; `security -i`
//! reads stdin with a 4096-byte buffer, so a longer command goes in argv; `-i`
//! exits 0 when its inner command failed, so its stderr counts; every write is
//! read back before it is reported done.

use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::model::credentials::{Ran, ReadError, SECURITY_BIN, Security, read_keychain};
use crate::model::env::Env;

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

/// A runner that can feed `security -i` its script; injectable so tests never touch a real Keychain.
pub trait Keychain: Security + Send + Sync {
    /// The same call with a script for `security -i` on its stdin.
    fn feed(&self, args: &[&str], stdin: Option<&str>) -> Ran;
}

/// The real one: the pinned binary, a 5 s limit, nothing from `PATH`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemKeychain;

impl Security for SystemKeychain {
    fn run(&self, args: &[&str]) -> Ran {
        self.feed(args, None)
    }
}

impl Keychain for SystemKeychain {
    fn feed(&self, args: &[&str], stdin: Option<&str>) -> Ran {
        let failed = |stderr: String| Ran {
            code: -1,
            stdout: String::new(),
            stderr,
        };
        let Ok(mut child) = Command::new(SECURITY_BIN)
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        else {
            return failed(format!("{SECURITY_BIN} could not be started"));
        };
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let _ = pipe.write_all(text.as_bytes());
        }
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < TIMEOUT => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return failed("security timed out".into());
                }
            }
        };
        let mut stdout = String::new();
        let mut stderr = String::new();
        if let Some(mut out) = child.stdout.take() {
            let _ = out.read_to_string(&mut stdout);
        }
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut stderr);
        }
        Ran {
            code: status.code().unwrap_or(-1),
            stdout,
            stderr,
        }
    }
}

/// Whether this machine keeps zclaude's items in the Keychain (Node's `keychainAvailable`).
#[must_use]
pub fn available(env: &Env) -> bool {
    cfg!(target_os = "macos") && !env.flag("ZCLAUDE_NO_KEYCHAIN")
}

/// A Keychain item that is zclaude's own: its Z.ai keys (`zclaude`), its own
/// secrets and shadows (`zclaude-<word>`) and the profiles' logins
/// (`Claude Code-credentials-<8 hex>`).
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

fn shut_out(ran: &Ran) -> bool {
    ran.code == SHUT_OUT
        || ran.stderr.contains("interaction is not allowed")
        || ran.stderr.contains("-25308")
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn detail(ran: &Ran) -> String {
    match ran.stderr.trim() {
        "" => format!("security exited {}", ran.code),
        text => text.to_owned(),
    }
}

/// An item's text; `None` when there is none. A refusal is an error, never "absent".
pub fn read(
    kc: &impl Keychain,
    item: &OwnItem,
    account: &str,
) -> Result<Option<String>, KeychainError> {
    read_keychain(kc, item.service(), account).map_err(|e| match e {
        ReadError::ShutOut(service) => KeychainError::ShutOut(service),
        ReadError::Failed { .. } => KeychainError::Failed(e.to_string()),
    })
}

/// Write an item (replacing any) and read it back: `security -i` can truncate a long
/// line and report nothing, and this is a secret.
pub fn write(
    kc: &impl Keychain,
    item: &OwnItem,
    account: &str,
    secret: &str,
) -> Result<(), KeychainError> {
    if secret.is_empty() {
        return Err(KeychainError::Failed("a secret is required".to_owned()));
    }
    let hex = crate::model::paths::hex(secret.as_bytes());
    let command = format!(
        "add-generic-password -U -a {} -s {} -X {hex}\n",
        quote(account),
        quote(item.service())
    );
    let via_stdin = command.len() <= STDIN_LINE_LIMIT;
    let ran = if via_stdin {
        kc.feed(&["-i"], Some(&command))
    } else {
        kc.feed(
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
    match read(kc, item, account)? {
        Some(stored) if same_secret(stored.as_bytes(), secret.as_bytes()) => Ok(()),
        _ => Err(KeychainError::Failed(format!(
            "The {} item did not read back as written; nothing was changed elsewhere.",
            item.service()
        ))),
    }
}

/// Constant-time equality for the read-back, as Node's uses.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Remove an item; whether there was one (a missing item is not an error).
pub fn remove(kc: &impl Keychain, item: &OwnItem, account: &str) -> Result<bool, KeychainError> {
    let ran = kc.feed(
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
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A Keychain in memory, speaking the subset of `security` these functions use.
    #[derive(Default)]
    struct Fake {
        items: Mutex<Vec<(String, String, String)>>,
        stderr: Option<&'static str>,
    }

    fn unhex(hex: &str) -> String {
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .filter_map(|i| {
                hex.get(i..i + 2)
                    .and_then(|b| u8::from_str_radix(b, 16).ok())
            })
            .collect();
        String::from_utf8(bytes).unwrap()
    }

    impl Security for Fake {
        fn run(&self, args: &[&str]) -> Ran {
            self.feed(args, None)
        }
    }

    impl Keychain for Fake {
        fn feed(&self, args: &[&str], stdin: Option<&str>) -> Ran {
            let ok = |stdout: String| Ran {
                code: 0,
                stdout,
                stderr: self.stderr.unwrap_or_default().to_owned(),
            };
            let words: Vec<String> = match stdin {
                Some(line) => line
                    .trim()
                    .split(' ')
                    .map(|w| w.trim_matches('"').to_owned())
                    .collect(),
                None => args.iter().map(|w| (*w).to_owned()).collect(),
            };
            let at = |flag: &str| {
                words
                    .iter()
                    .position(|w| w == flag)
                    .and_then(|i| words.get(i + 1))
                    .cloned()
                    .unwrap_or_default()
            };
            let mut items = self.items.lock().unwrap();
            match words.first().map(String::as_str) {
                Some("add-generic-password") if self.stderr.is_none() => {
                    items.retain(|(s, a, _)| !(*s == at("-s") && *a == at("-a")));
                    items.push((at("-s"), at("-a"), unhex(&at("-X"))));
                    ok(String::new())
                }
                Some("add-generic-password") => ok(String::new()),
                Some("find-generic-password") => match items
                    .iter()
                    .find(|(s, a, _)| *s == at("-s") && *a == at("-a"))
                {
                    Some((_, _, v)) => ok(format!("{v}\n")),
                    None => Ran {
                        code: NOT_FOUND,
                        stdout: String::new(),
                        stderr: String::new(),
                    },
                },
                Some("delete-generic-password") => {
                    let before = items.len();
                    items.retain(|(s, a, _)| !(*s == at("-s") && *a == at("-a")));
                    Ran {
                        code: if items.len() < before { 0 } else { NOT_FOUND },
                        stdout: String::new(),
                        stderr: String::new(),
                    }
                }
                _ => Ran {
                    code: 1,
                    stdout: String::new(),
                    stderr: "unknown".into(),
                },
            }
        }
    }

    #[test]
    fn only_zclaudes_own_items_can_be_named() {
        for own in [
            "zclaude",
            "zclaude-sync-key",
            "zclaude-shadow-work",
            "Claude Code-credentials-0a1b2c3d",
        ] {
            assert!(OwnItem::new(own).is_ok(), "{own}");
        }
        for not_own in [
            "Claude Code-credentials",
            "zclaudes",
            "zclaude-",
            "Claude Code-credentials-0A1B2C3D",
            "other",
        ] {
            assert!(OwnItem::new(not_own).is_err(), "{not_own}");
        }
    }

    #[test]
    fn a_write_is_read_back_and_a_remove_says_whether_there_was_one() {
        let kc = Fake::default();
        let item = OwnItem::new("zclaude").unwrap();
        write(&kc, &item, "zai:work", "{\"key\":\"x\"}").unwrap();
        assert_eq!(
            read(&kc, &item, "zai:work").unwrap().as_deref(),
            Some("{\"key\":\"x\"}")
        );
        assert!(remove(&kc, &item, "zai:work").unwrap());
        assert!(!remove(&kc, &item, "zai:work").unwrap());
    }

    #[test]
    fn a_write_that_security_rejects_on_stderr_is_an_error_though_it_exits_zero() {
        let kc = Fake {
            stderr: Some("security: SecKeychainItemCreateFromContent: error"),
            ..Fake::default()
        };
        let item = OwnItem::new("zclaude").unwrap();
        assert!(matches!(
            write(&kc, &item, "a", "s"),
            Err(KeychainError::Failed(_))
        ));
    }

    #[test]
    fn a_secret_too_long_for_security_dash_i_goes_in_argv_and_reads_back() {
        let kc = Fake::default();
        let item = OwnItem::new("Claude Code-credentials-0a1b2c3d").unwrap();
        let long = "x".repeat(5000);
        write(&kc, &item, "vipinr", &long).unwrap();
        assert_eq!(
            read(&kc, &item, "vipinr").unwrap().as_deref(),
            Some(long.as_str())
        );
    }
}
