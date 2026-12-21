//! macOS: zclaude's own items in the login Keychain through the pinned `/usr/bin/security`, in
//! the shape Claude Code uses itself (Node's credentials/keychain.js):
//!
//!   write   add-generic-password -U -a <user> -s <service> -X <hex>   (over `security -i`)
//!   delete  delete-generic-password -a <user> -s <service>
//!
//! The value goes as hex (`-X`) so a JSON blob survives the line protocol; `security -i`
//! reads stdin with a 4096-byte buffer, so a longer command goes in argv; `-i`
//! exits 0 when its inner command failed, so its stderr counts.
//!
//! The runner is [`Security`], so a test drives a script and never touches a real Keychain.

use crate::model::credentials::{
    Ran, ReadError, Security, SystemSecurity, read_keychain, shut_out,
};
use crate::model::keychain::{KeychainError, same_secret};

/// `security -i` reads stdin with a 4096-byte buffer; leave headroom.
const STDIN_LINE_LIMIT: usize = 4096 - 64;
const NOT_FOUND: i32 = 44;

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn detail(ran: &Ran) -> String {
    match ran.stderr.trim() {
        "" => format!("security exited {}", ran.code),
        text => text.to_owned(),
    }
}

fn refused(ran: &Ran, service: &str) -> Option<KeychainError> {
    shut_out(ran).then(|| KeychainError::ShutOut(service.to_owned()))
}

/// An item's text; `None` when there is none. A refusal is an error, never "absent".
pub fn read_with(
    security: &impl Security,
    service: &str,
    account: &str,
) -> Result<Option<String>, KeychainError> {
    read_keychain(security, service, account).map_err(|e| match e {
        ReadError::ShutOut(service) => KeychainError::ShutOut(service),
        ReadError::Failed { .. } => KeychainError::Failed(e.to_string()),
    })
}

/// Write an item (replacing any) and read it back.
pub fn write_with(
    security: &impl Security,
    service: &str,
    account: &str,
    secret: &str,
) -> Result<(), KeychainError> {
    let hex = crate::model::paths::hex(secret.as_bytes());
    let command = format!(
        "add-generic-password -U -a {} -s {} -X {hex}\n",
        quote(account),
        quote(service)
    );
    let via_stdin = command.len() <= STDIN_LINE_LIMIT;
    let ran = if via_stdin {
        security.feed(&["-i"], Some(&command))
    } else {
        security.feed(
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
    let lowered = ran.stderr.to_lowercase();
    let failed = ran.code != 0
        || (via_stdin
            && (lowered.contains("error") || lowered.contains("failed") || shut_out(&ran)));
    if failed {
        return Err(refused(&ran, service).unwrap_or_else(|| {
            KeychainError::Failed(format!(
                "Could not write the {service} item: {}",
                detail(&ran)
            ))
        }));
    }
    match read_with(security, service, account)? {
        Some(stored) if same_secret(stored.as_bytes(), secret.as_bytes()) => Ok(()),
        _ => Err(KeychainError::Failed(format!(
            "The {service} item did not read back as written; nothing was changed elsewhere."
        ))),
    }
}

/// Remove an item; whether there was one (a missing item is not an error).
pub fn remove_with(
    security: &impl Security,
    service: &str,
    account: &str,
) -> Result<bool, KeychainError> {
    let ran = security.feed(
        &["delete-generic-password", "-a", account, "-s", service],
        None,
    );
    match ran.code {
        0 => Ok(true),
        NOT_FOUND => Ok(false),
        _ => Err(refused(&ran, service).unwrap_or_else(|| {
            KeychainError::Failed(format!(
                "Could not remove the {service} item: {}",
                detail(&ran)
            ))
        })),
    }
}

/// The login Keychain itself, through the pinned binary.
pub fn read(service: &str, account: &str) -> Result<Option<String>, KeychainError> {
    read_with(&SystemSecurity, service, account)
}

/// The login Keychain itself, through the pinned binary.
pub fn write(service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
    write_with(&SystemSecurity, service, account, secret)
}

/// The login Keychain itself, through the pinned binary.
pub fn remove(service: &str, account: &str) -> Result<bool, KeychainError> {
    remove_with(&SystemSecurity, service, account)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// `security` in memory: it speaks the three verbs these functions use, from argv or from the
    /// one line of a `-i` script, and can be told to fail on stderr whatever it exits with.
    #[derive(Default)]
    struct Fake {
        items: Mutex<Vec<(String, String, String)>>,
        stderr: Option<&'static str>,
    }

    impl Security for Fake {
        fn run(&self, args: &[&str]) -> Ran {
            self.feed(args, None)
        }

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
            let hex = at("-X");
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .filter_map(|i| {
                    hex.get(i..i + 2)
                        .and_then(|b| u8::from_str_radix(b, 16).ok())
                })
                .collect();
            let mut items = self.items.lock().unwrap();
            match words.first().map(String::as_str) {
                Some("add-generic-password") if self.stderr.is_none() => {
                    items.retain(|(s, a, _)| !(*s == at("-s") && *a == at("-a")));
                    items.push((at("-s"), at("-a"), String::from_utf8(bytes).unwrap()));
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
    fn a_write_goes_over_security_dash_i_and_is_read_back() {
        let kc = Fake::default();
        write_with(&kc, "zclaude", "zai:work", "{\"key\":\"x\"}").unwrap();
        assert_eq!(
            read_with(&kc, "zclaude", "zai:work").unwrap().as_deref(),
            Some("{\"key\":\"x\"}")
        );
        assert!(remove_with(&kc, "zclaude", "zai:work").unwrap());
        assert!(!remove_with(&kc, "zclaude", "zai:work").unwrap());
    }

    #[test]
    fn a_write_that_security_rejects_on_stderr_is_an_error_though_it_exits_zero() {
        let kc = Fake {
            stderr: Some("security: SecKeychainItemCreateFromContent: error"),
            ..Fake::default()
        };
        assert!(matches!(
            write_with(&kc, "zclaude", "a", "s"),
            Err(KeychainError::Failed(_))
        ));
    }

    #[test]
    fn a_secret_too_long_for_security_dash_i_goes_in_argv_and_reads_back() {
        let kc = Fake::default();
        let long = "x".repeat(5000);
        write_with(&kc, "Claude Code-credentials-0a1b2c3d", "vipinr", &long).unwrap();
        assert_eq!(
            read_with(&kc, "Claude Code-credentials-0a1b2c3d", "vipinr")
                .unwrap()
                .as_deref(),
            Some(long.as_str())
        );
    }

    /// Through the real login Keychain and `/usr/bin/security`: `cargo test -- --ignored
    /// a_secret_round_trips_through_the_login_keychain`. Ignored in a plain run, which never
    /// touches the developer's Keychain.
    #[test]
    #[ignore = "writes and removes one item in the real login Keychain"]
    fn a_secret_round_trips_through_the_login_keychain() {
        let (service, account) = ("zclaude-test-platforms-lane", "scratch");
        assert_eq!(read(service, account).unwrap(), None);
        write(service, account, "first").unwrap();
        write(service, account, "replaced").unwrap();
        assert_eq!(read(service, account).unwrap().as_deref(), Some("replaced"));
        assert!(remove(service, account).unwrap());
        assert!(!remove(service, account).unwrap());
    }
}
