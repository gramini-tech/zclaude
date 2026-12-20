//! The Keychain calls zclaude makes for its own items, through the pinned
//! `/usr/bin/security`, exactly in the shape Claude Code uses itself:
//!
//!   write   add-generic-password -U -a <user> -s <service> -X <hex>   (over `security -i`)
//!   delete  security delete-generic-password -a <user> -s <service>
//!
//! Only zclaude's own items are ever written or removed (the `is_own_item`
//! guard): the default login's bare `Claude Code-credentials` belongs to
//! Claude Code and is never touched. Two details are not cosmetic: the value
//! is hex (`-X`), which is how a JSON blob with quotes survives the
//! line-oriented `security -i` protocol, and that protocol reads stdin with a
//! 4096-byte buffer, so a command past the limit goes in argv instead; it also
//! exits 0 when the command inside it failed, so its stderr counts, and every
//! write is read back.

use std::io::{Read as _, Write as _};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::model::credentials::{Ran, SECURITY_BIN, Security};

/// `security -i` reads stdin with a 4096-byte fgets buffer; leave headroom.
const STDIN_LINE_LIMIT: usize = 4096 - 64;
const TIMEOUT: Duration = Duration::from_secs(5);

/// A runner that can feed `security -i` its script; injectable so tests never touch a real Keychain.
pub trait Keychain: Security + Send + Sync {
    /// The same call with a script for `security -i` on its stdin.
    fn feed(&self, args: &[&str], stdin: Option<&str>) -> Ran;
}

/// The real one: the pinned binary, a 5 s limit, nothing from PATH.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemKeychain;

impl SystemKeychain {
    fn spawn(args: &[&str]) -> std::io::Result<std::process::Child> {
        Command::new(SECURITY_BIN)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    }
}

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
        let Ok(mut child) = Self::spawn(args) else {
            return failed(format!("{SECURITY_BIN} could not be started"));
        };
        if let Some(text) = stdin
            && let Some(mut pipe) = child.stdin.take()
        {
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

/// zclaude's own Keychain items: its Z.ai keys (`zclaude`), sync's secrets
/// (`zclaude-sync-…`), the profiles' shadows (`zclaude-shadow-…`) and the
/// profiles' Claude logins (`Claude Code-credentials-<8 hex>`). Not the default
/// login's bare service.
#[must_use]
pub fn is_own_item(service: &str) -> bool {
    let own_prefix = ["zclaude", "zclaude-"]
        .iter()
        .any(|prefix| service.starts_with(prefix))
        && service
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    let claude = service
        .strip_prefix("Claude Code-credentials-")
        .is_some_and(|tag| tag.len() == 8 && tag.bytes().all(|b| b.is_ascii_hexdigit()));
    own_prefix || claude
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn shut_out(ran: &Ran) -> bool {
    ran.code == 36
        || ran.stderr.contains("interaction is not allowed")
        || ran.stderr.contains("-25308")
}

fn failure(service: &str, ran: &Ran) -> String {
    let detail = match ran.stderr.trim() {
        "" => format!("security exited {}", ran.code),
        text => text.to_owned(),
    };
    format!("Could not write the {service} item: {detail}")
}

/// Write an item and read it back before reporting success: `security -i` can
/// truncate a long line and report nothing, and this is a credential.
pub fn write_item(
    keychain: &impl Keychain,
    service: &str,
    account: &str,
    secret: &str,
) -> Result<(), String> {
    if !is_own_item(service) {
        return Err(format!("{service} is not zclaude's item to write"));
    }
    if secret.is_empty() {
        return Err("a secret is required".to_owned());
    }
    let hex = crate::model::paths::hex(secret.as_bytes());
    let command = format!(
        "add-generic-password -U -a {} -s {} -X {hex}\n",
        quote(account),
        quote(service)
    );
    let via_stdin = command.len() <= STDIN_LINE_LIMIT;
    let ran = if via_stdin {
        keychain.feed(&["-i"], Some(&command))
    } else {
        keychain.feed(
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
    let failed = ran.code != 0
        || (via_stdin
            && (ran.stderr.to_lowercase().contains("error")
                || ran.stderr.to_lowercase().contains("failed")
                || shut_out(&ran)));
    if failed {
        return Err(failure(
            service,
            &Ran {
                code: ran.code,
                stdout: String::new(),
                stderr: ran.stderr,
            },
        ));
    }
    let stored = crate::model::credentials::read_keychain(keychain, service, account)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    if stored != secret {
        return Err(format!(
            "The {service} item did not read back as written; nothing was changed elsewhere."
        ));
    }
    Ok(())
}

/// Remove an item. Answers whether there was one; a missing item is not an error.
pub fn remove_item(keychain: &impl Keychain, service: &str, account: &str) -> Result<bool, String> {
    if !is_own_item(service) {
        return Err(format!("{service} is not zclaude's item to remove"));
    }
    let ran = keychain.feed(
        &["delete-generic-password", "-a", account, "-s", service],
        None,
    );
    if ran.code == 0 {
        return Ok(true);
    }
    if ran.code == 44 {
        return Ok(false);
    }
    Err(format!(
        "Could not remove the {service} item: {}",
        match ran.stderr.trim() {
            "" => format!("security exited {}", ran.code),
            text => text.to_owned(),
        }
    ))
}

/// Whether the machine keeps zclaude's items in the Keychain (Node's `keychainAvailable`).
#[must_use]
pub fn available(env: &crate::model::env::Env) -> bool {
    cfg!(target_os = "macos") && !env.flag("ZCLAUDE_NO_KEYCHAIN")
}
