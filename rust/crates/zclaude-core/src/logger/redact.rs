//! Secret redaction shared by the console, the run log and HTTP errors
//! (Node's redact.js): registered values show their last four characters,
//! a `Bearer` token shows nothing, and a dotted token shows its first four.

use std::sync::Mutex;

/// Values that must never appear in output, in the order they were registered.
static SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn secrets() -> std::sync::MutexGuard<'static, Vec<String>> {
    SECRETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Register a value that must never appear in output (eight characters or more).
pub fn register_secret(value: &str) {
    if value.chars().count() < 8 {
        return;
    }
    let mut known = secrets();
    if !known.iter().any(|s| s == value) {
        known.push(value.to_owned());
    }
}

/// Stop redacting a value that can no longer be used (a refresh token the
/// server rotated away), so a long-running daemon's list does not grow.
pub fn forget_secret(value: &str) {
    secrets().retain(|s| s != value);
}

fn last_four(secret: &str) -> String {
    let count = secret.chars().count();
    secret.chars().skip(count.saturating_sub(4)).collect()
}

/// `text` with every secret, bearer token and dotted token hidden.
#[must_use]
pub fn redact(text: &str) -> String {
    let mut out = text.to_owned();
    for secret in secrets().iter() {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), &format!("****{}", last_four(secret)));
        }
    }
    hide_dotted(&hide_bearer(&out))
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'~' | b'+' | b'/' | b'=' | b'-')
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `Bearer <8 or more token characters>` becomes `Bearer ****`, any case.
fn hide_bearer(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at + 6 <= bytes.len() {
        let word = bytes.get(at..at + 6).unwrap_or_default();
        if !word.eq_ignore_ascii_case(b"bearer") {
            at += 1;
            continue;
        }
        let mut token = at + 6;
        while bytes.get(token).is_some_and(|b| is_js_space(*b)) {
            token += 1;
        }
        let mut end = token;
        while bytes.get(end).is_some_and(|b| is_token_char(*b)) {
            end += 1;
        }
        if token > at + 6 && end - token >= 8 {
            out.push_str(text.get(copied..token).unwrap_or_default());
            out.push_str("****");
            copied = end;
            at = end;
        } else {
            at += 1;
        }
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

fn is_js_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// The end of the alphanumeric run starting at `from`.
fn run_end(bytes: &[u8], from: usize) -> usize {
    let mut end = from;
    while bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
        end += 1;
    }
    end
}

/// `<16+ alphanumerics>.<12+ alphanumerics>` on word boundaries becomes its
/// first four characters and `****` (an identifier-shaped token with a secret half).
fn hide_dotted(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        let starts_run = bytes.get(at).is_some_and(u8::is_ascii_alphanumeric)
            && (at == 0 || !bytes.get(at - 1).is_some_and(|b| is_word(*b)));
        if !starts_run {
            at += 1;
            continue;
        }
        let first_end = run_end(bytes, at);
        let second_start = first_end + 1;
        let second_end = run_end(bytes, second_start);
        let matched = first_end - at >= 16
            && bytes.get(first_end) == Some(&b'.')
            && second_end - second_start >= 12
            && !bytes.get(second_end).is_some_and(|b| is_word(*b));
        if matched {
            out.push_str(text.get(copied..at).unwrap_or_default());
            out.push_str(text.get(at..at + 4).unwrap_or_default());
            out.push_str("****");
            copied = second_end;
            at = second_end;
        } else {
            at = first_end;
        }
    }
    out.push_str(text.get(copied..).unwrap_or_default());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // The lines come from Node's test/http.test.js and test/logger.test.js.
    #[test]
    fn hides_what_nodes_redact_hides() {
        register_secret("supersecretvalue123");
        assert_eq!(
            redact("token supersecretvalue123 here"),
            "token ****e123 here"
        );
        assert_eq!(
            redact("Authorization: Bearer abcdefghijklmnop"),
            "Authorization: Bearer ****"
        );
        assert_eq!(
            redact("key 0123456789abcdef0123.ABCDEFGHIJKLMNOP done"),
            "key 0123**** done"
        );
        assert_eq!(redact("short.x"), "short.x");
        assert_eq!(
            redact(r#"{"token":"Bearer supersecretvalue123"}"#),
            r#"{"token":"Bearer ****e123"}"#
        );
    }

    #[test]
    fn leaves_short_tokens_and_word_joined_runs_alone() {
        assert_eq!(redact("bearer short"), "bearer short");
        assert_eq!(redact("BEARER   abcdefgh12"), "BEARER   ****");
        assert_eq!(
            redact("_0123456789abcdef0123.ABCDEFGHIJKLMNOP"),
            "_0123456789abcdef0123.ABCDEFGHIJKLMNOP"
        );
        assert_eq!(
            redact("0123456789abcdef0123.ABCDEFGHIJKLMNOP_x"),
            "0123456789abcdef0123.ABCDEFGHIJKLMNOP_x"
        );
    }

    #[test]
    fn a_forgotten_secret_shows_again() {
        register_secret("rotated-away-refresh");
        assert_eq!(redact("x rotated-away-refresh"), "x ****resh");
        forget_secret("rotated-away-refresh");
        assert_eq!(redact("x rotated-away-refresh"), "x rotated-away-refresh");
    }
}
