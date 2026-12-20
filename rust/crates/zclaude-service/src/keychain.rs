//! The Keychain as renewal uses it: read a login, and write back a refreshed
//! one. Core's credential layer is read only on purpose (the default login is
//! never written); the one write zclaude makes to a login is this, after a
//! refresh, into the profile's own item, and it reads back what it wrote.
//! Node's credentials/keychain.js `writeCredential` is the model: the value
//! goes over `security -i` as hex, a line past the buffer goes in argv, and
//! `-i` exits 0 when its inner command failed, so stderr counts.

use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};

use zclaude_core::credentials::{self, ReadError, SECURITY_BIN, SystemSecurity};
use zclaude_core::env::Env;

/// `security -i` reads stdin with a 4096-byte buffer; leave headroom (Node's `STDIN_LINE_LIMIT`).
const STDIN_LINE_LIMIT: usize = 4096 - 64;

/// Where a login can be read and written; injectable so tests never reach a real Keychain.
pub trait Keychain {
    /// Whether logins live in a Keychain here (macOS) or only in `.credentials.json` files.
    fn enabled(&self) -> bool;
    fn read(&self, service: &str, account: &str) -> Result<Option<String>, ReadError>;
    fn write(&self, service: &str, account: &str, secret: &str) -> Result<(), String>;
}

/// The real one: `/usr/bin/security`, pinned, nothing from `PATH`.
#[derive(Debug, Clone, Copy)]
pub struct SystemKeychain {
    enabled: bool,
}

impl SystemKeychain {
    #[must_use]
    pub fn new(env: &Env) -> Self {
        Self {
            enabled: cfg!(target_os = "macos") && !env.flag("ZCLAUDE_NO_KEYCHAIN"),
        }
    }
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn hex_of(secret: &str) -> String {
    zclaude_core::paths::hex(secret.as_bytes())
}

fn shut_out(code: Option<i32>, stderr: &str) -> bool {
    code == Some(36) || stderr.contains("interaction is not allowed") || stderr.contains("-25308")
}

/// Run `security` with optional stdin: its exit code and stderr.
fn security(args: &[&str], stdin: Option<&str>) -> (Option<i32>, String) {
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
        return (None, format!("{SECURITY_BIN} could not be started"));
    };
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(text.as_bytes());
    }
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    (child.wait().ok().and_then(|s| s.code()), stderr)
}

impl Keychain for SystemKeychain {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn read(&self, service: &str, account: &str) -> Result<Option<String>, ReadError> {
        credentials::read_keychain(&SystemSecurity, service, account)
    }

    fn write(&self, service: &str, account: &str, secret: &str) -> Result<(), String> {
        let hex = hex_of(secret);
        let line = format!(
            "add-generic-password -U -a {} -s {} -X {hex}\n",
            quote(account),
            quote(service)
        );
        let via_stdin = line.len() <= STDIN_LINE_LIMIT;
        let (code, stderr) = if via_stdin {
            security(&["-i"], Some(&line))
        } else {
            security(
                &[
                    "add-generic-password",
                    "-U",
                    "-a",
                    account,
                    "-s",
                    service,
                    "-X",
                    &hex,
                ],
                None,
            )
        };
        let lowered = stderr.to_lowercase();
        let failed = code != Some(0)
            || (via_stdin
                && (lowered.contains("error")
                    || lowered.contains("failed")
                    || shut_out(code, &stderr)));
        if failed {
            let why = stderr.trim();
            return Err(format!(
                "Could not write the {service} item: {}",
                if why.is_empty() {
                    format!("security exited {code:?}")
                } else {
                    why.to_owned()
                }
            ));
        }
        let stored = self
            .read(service, account)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        if !same_secret(stored.as_bytes(), secret.as_bytes()) {
            return Err(format!(
                "The {service} item did not read back as written; nothing was changed elsewhere."
            ));
        }
        Ok(())
    }
}

/// Constant-time equality, as Node's read-back uses.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
pub(crate) mod fake {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::{Keychain, ReadError};

    /// An in-memory Keychain that records every write; `shut_out` makes every read refuse.
    #[derive(Default)]
    pub struct Memory {
        pub items: RefCell<BTreeMap<String, String>>,
        pub writes: RefCell<Vec<String>>,
        pub shut_out: bool,
        pub refuse_writes_to: Option<String>,
    }

    impl Keychain for Memory {
        fn enabled(&self) -> bool {
            true
        }

        fn read(&self, service: &str, _account: &str) -> Result<Option<String>, ReadError> {
            if self.shut_out {
                return Err(ReadError::ShutOut(service.to_owned()));
            }
            Ok(self.items.borrow().get(service).cloned())
        }

        fn write(&self, service: &str, _account: &str, secret: &str) -> Result<(), String> {
            if self.refuse_writes_to.as_deref() == Some(service) {
                return Err("refused".into());
            }
            self.writes.borrow_mut().push(service.to_owned());
            self.items
                .borrow_mut()
                .insert(service.to_owned(), secret.to_owned());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_and_hexes_as_node_does() {
        assert_eq!(quote(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(hex_of("{\"a\":1}"), "7b2261223a317d");
        assert!(same_secret(b"abc", b"abc"));
        assert!(!same_secret(b"abc", b"abd"));
        assert!(!same_secret(b"abc", b"ab"));
        assert!(shut_out(Some(36), ""));
        assert!(shut_out(Some(1), "User interaction is not allowed."));
        assert!(!shut_out(Some(1), "boom"));
    }
}
