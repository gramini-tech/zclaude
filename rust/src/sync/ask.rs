//! What the person is asked while a machine joins a vault, in the terminal and in
//! the editor. The editor's channel speaks JSON lines: each step goes out on stdout
//! as one line (`{"event":"open"|"signed-in"|"passphrase"|"join"|"done"|...}`), and
//! what only the person can give (the recovery passphrase) comes back on stdin, one
//! line each. The editor asks for it in its own masked input box, so nothing depends
//! on finding a terminal; the passphrase still never leaves this machine's two processes.

use std::sync::atomic::AtomicBool;

use crate::model::cli::{Stream, Style, info, out, paint, warn};
use serde_json::{Value, json};

use crate::sync::crypto::{CryptoError, Key, MIN_PASSPHRASE, show_code, unlock_keyring};
use crate::sync::devices::{JoinRequest, Me};
use crate::sync::error::{Result, SyncError};
use crate::sync::terminal::Input;
use crate::sync::vault::Ask;

/// Tries at the passphrase before `sync on` gives up; it is only ever checked here, on this machine.
pub const PASSPHRASE_TRIES: u32 = 3;

/// One step to the editor, as a JSON line on stdout.
pub fn say(event: &Value) {
    out(&event.to_string());
}

fn cyan(text: &str) -> String {
    paint(text, Style::Cyan, Stream::Stderr)
}

fn too_short(text: &str) -> bool {
    text.encode_utf16().count() < MIN_PASSPHRASE
}

/// A recovery passphrase typed by the person, tried against the keyring up to [`PASSPHRASE_TRIES`] times.
fn unlock_with(
    keyring: &Value,
    mut next: impl FnMut() -> Result<Option<String>>,
    mut failed: impl FnMut(&CryptoError, u32),
) -> Result<Option<Key>> {
    for attempt in 1.. {
        let Some(given) = next()? else {
            return Ok(None);
        };
        match unlock_keyring(keyring, &given) {
            Ok(key) => return Ok(Some(key)),
            Err(error @ CryptoError::BadPassphrase) if attempt < PASSPHRASE_TRIES => {
                failed(&error, PASSPHRASE_TRIES - attempt);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(None)
}

/// The terminal's questions.
#[derive(Default)]
pub struct TerminalAsk {
    pub input: Input,
}

impl TerminalAsk {
    fn secret(&mut self, prompt: &str, abort: &AtomicBool) -> Result<Option<String>> {
        self.input
            .secret(prompt, abort)
            .map_err(|_| SyncError::Cancelled)
    }
}

impl Ask for TerminalAsk {
    fn new_passphrase(&mut self) -> Result<String> {
        info(&format!(
            "One step left: choose a recovery passphrase (at least {MIN_PASSPHRASE} characters)."
        ));
        info(
            "  Other machines join when one that syncs approves them; this is the way in when none can. It is never stored or sent, and nobody can reset it: keep it in your password manager.",
        );
        let never = AtomicBool::new(false);
        loop {
            let first = self
                .secret("Sync passphrase", &never)?
                .ok_or(SyncError::Cancelled)?;
            if too_short(&first) {
                warn(&format!(
                    "That is {} characters; it needs at least {MIN_PASSPHRASE}.",
                    first.encode_utf16().count()
                ));
                continue;
            }
            if self.secret("The same passphrase again", &never)?.as_deref() == Some(first.as_str())
            {
                return Ok(first);
            }
            warn("The two did not match. Again.");
        }
    }

    fn joining(&mut self, request: &JoinRequest, me: &Me, can_type: bool) {
        info(&format!(
            "This machine asks to join your vault as \"{}\".",
            me.label
        ));
        info(&format!(
            "Approve it on a machine already syncing: VS Code's zclaude item asks, or run `zclaude sync approve` there. Its screen will show the code {}; approve only if it matches.",
            cyan(&show_code(&request.code))
        ));
        if can_type {
            info("Or type the recovery passphrase here.");
        }
    }

    fn recovery(&mut self, keyring: &Value, abort: &AtomicBool) -> Result<Option<Key>> {
        let input = &mut self.input;
        unlock_with(
            keyring,
            || {
                input
                    .secret("Recovery passphrase (or wait for the approval)", abort)
                    .map_err(|_| SyncError::Cancelled)
            },
            |error, _| warn(&error.to_string()),
        )
    }
}

/// The editor's questions, on the JSON-line channel.
#[derive(Default)]
pub struct EditorAsk {
    pub input: Input,
}

impl Ask for EditorAsk {
    fn new_passphrase(&mut self) -> Result<String> {
        say(&json!({ "event": "passphrase", "kind": "new", "min": MIN_PASSPHRASE }));
        let never = AtomicBool::new(false);
        loop {
            let given = self.input.line(&never).ok_or(SyncError::Cancelled)?;
            if !too_short(&given) {
                return Ok(given);
            }
            say(&json!({
                "event": "passphrase", "kind": "new", "min": MIN_PASSPHRASE,
                "error": format!("at least {MIN_PASSPHRASE} characters"),
            }));
        }
    }

    fn joining(&mut self, request: &JoinRequest, me: &Me, can_type: bool) {
        say(&json!({
            "event": "join", "code": request.code, "machine": me.machine, "label": me.label, "passphrase": can_type,
        }));
    }

    fn recovery(&mut self, keyring: &Value, abort: &AtomicBool) -> Result<Option<Key>> {
        let input = &mut self.input;
        unlock_with(
            keyring,
            || Ok(input.line(abort)),
            |error, left| {
                say(
                    &json!({ "event": "passphrase", "kind": "recovery", "error": error.to_string(), "left": left }),
                );
            },
        )
    }
}

#[cfg(test)]
mod ask_tests;
