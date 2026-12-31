//! Secret redaction shared by the console, the run log and HTTP errors
//! (Node's redact.js): registered values show their last four characters,
//! a `Bearer` token shows nothing, and a dotted token shows its first four.
//! What a model reads is masked by [`redact_shown`]: it writes back what it saw, and stars in place
//! of a test's `Bearer first-account` would end up in the file.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Mutex;

use serde_json::Value;

/// What stands in the place of a secret.
pub const MASK: &str = "****";
/// A run of letters and digits this long, with two numbers in it, is no word of a text or a program:
/// those have one at most, as `base64EncodedString` has.
const RANDOM: usize = 16;

/// So many are remembered, the oldest dropped first: a daemon that runs for months sees each login's
/// token replaced every few hours.
const KEPT: usize = 512;

/// Values that must never appear in output, in the order they were registered.
static SECRETS: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

fn secrets() -> std::sync::MutexGuard<'static, VecDeque<String>> {
    SECRETS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Keep what a credential store holds out of everything shown: a key as it is, and of a login's
/// JSON every token, key and secret in it. Whoever reads or writes a store calls this.
pub fn keep_out(stored: &str) {
    match serde_json::from_str::<Value>(stored) {
        Ok(value @ (Value::Object(_) | Value::Array(_))) => tokens(&value, false),
        _ => register(stored.trim()),
    }
}

/// `named`: the key this value stands under says that it is a secret.
fn tokens(value: &Value, named: bool) {
    match value {
        Value::String(text) if named => register(text),
        Value::Array(items) => items.iter().for_each(|item| tokens(item, named)),
        Value::Object(map) => {
            for (key, value) in map {
                tokens(value, names_one(key));
            }
        }
        _ => {}
    }
}

/// Whether `key` stands before a secret. `keyName`, `tokenUrl`, `tokenType` say something about one.
fn names_one(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    let endings = ["token", "secret", "key", "password"];
    endings.iter().any(|end| key.ends_with(end))
}

/// Keep out what the variables hold whose names say that it is a secret, such as `MAPS_API_KEY`. One
/// that says where a key lies holds none.
pub fn keep_out_of(vars: &[(OsString, OsString)]) {
    for (name, value) in vars {
        if names_one(&name.to_string_lossy()) && !Path::new(value).is_absolute() {
            register(&value.to_string_lossy());
        }
    }
}

fn register(value: &str) {
    if value.chars().count() >= 8 {
        remember(&mut secrets(), value);
    }
}

fn remember(known: &mut VecDeque<String>, value: &str) {
    if known.iter().any(|s| s == value) {
        return;
    }
    if known.len() == KEPT {
        known.pop_front();
    }
    known.push_back(value.to_owned());
}

fn last_four(secret: &str) -> String {
    let count = secret.chars().count();
    secret.chars().skip(count.saturating_sub(4)).collect()
}

/// `text` with every secret, bearer token and dotted token hidden.
#[must_use]
pub fn redact(text: &str) -> String {
    hide_dotted(&hide_bearer(&hide_known(text), |_| true))
}

/// `text` with every secret hidden, and those tokens that look like one.
#[must_use]
pub fn redact_shown(text: &str) -> String {
    hide_dotted(&hide_bearer(&hide_known(text), |token| {
        token.split(|b| !b.is_ascii_alphanumeric()).any(is_random)
    }))
}

fn is_random(run: &[u8]) -> bool {
    let numbers = run.chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit());
    run.len() >= RANDOM
        && run.iter().any(u8::is_ascii_alphabetic)
        && numbers.filter(|n| n.iter().all(u8::is_ascii_digit)).count() >= 2
}

fn hide_known(text: &str) -> String {
    let mut out = text.to_owned();
    for secret in secrets().iter() {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), &format!("****{}", last_four(secret)));
        }
    }
    out
}

fn is_token_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'~' | b'+' | b'/' | b'=' | b'-')
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `Bearer <8 or more token characters>` becomes `Bearer ****`, any case.
fn hide_bearer(text: &str, is_secret: fn(&[u8]) -> bool) -> String {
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
        let is_token = token > at + 6 && end - token >= 8;
        if is_token && is_secret(bytes.get(token..end).unwrap_or_default()) {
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

/// `<16+ letters and digits>.<12+ alphanumerics>` on word boundaries becomes its
/// first four characters and `****` (an identifier-shaped token with a secret half). Without
/// numbers it is a name and its method: `applicationContext.getBeanFactory`.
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
        let matched = is_random(bytes.get(at..first_end).unwrap_or_default())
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
        keep_out("supersecretvalue123");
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
    fn a_model_reads_code_as_it_is_and_no_token() {
        for code in [
            "auth === \"Bearer first-account-login\"",
            "Bearer sk-ant-oat-the-clients-own-login",
            "applicationContext.getBeanFactoryNow()",
            "profileRepository2.findByAccountIdentifier",
            "base64EncodedString.decodedAsUtf8Text",
        ] {
            assert_eq!(redact_shown(code), code);
        }
        for token in [
            "sk-ant-oat01-aB3dE5gH7jK9mN1pQ3",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOjF9",
        ] {
            assert_eq!(redact_shown(&format!("Bearer {token}\"")), "Bearer ****\"");
        }
        keep_out("a known one");
        assert_eq!(redact_shown("x a known one"), "x **** one");
        let key = "0123456789abcdef0123.ABCDEFGHIJKLMNOP";
        assert_eq!(redact_shown(key), "0123****");
        assert_eq!(
            redact("applicationContext.getBeanFactoryNow"),
            "applicationContext.getBeanFactoryNow"
        );
    }

    #[test]
    fn of_a_stored_login_the_tokens_are_hidden_and_the_rest_is_not() {
        keep_out(
            r#"{"claudeAiOauth":{"accessToken":"first-made-up-token","refreshToken":"second-made-up-token",
            "subscriptionType":"a-made-up-plan"},"keyName":"a-made-up-name"}"#,
        );
        assert_eq!(
            redact("first-made-up-token second-made-up-token a-made-up-plan a-made-up-name"),
            "****oken ****oken a-made-up-plan a-made-up-name"
        );
    }

    #[test]
    fn of_variables_those_are_hidden_whose_names_say_that_they_are_secret() {
        let key = crate::model::spelling::whole("/keys/an-invented-place");
        let vars = [
            ("MAPS_API_KEY", "an-invented-key-of-maps"),
            ("SSH_KEY", key.as_str()),
            ("MAX_OUTPUT_TOKENS", "an-invented-number"),
        ];
        keep_out_of(&vars.map(|(name, value)| (name.into(), value.into())));
        let shown = redact_shown(&vars.map(|(_, value)| value).join(" "));
        assert_eq!(shown, format!("****maps {key} an-invented-number"));
    }

    #[test]
    fn the_oldest_secret_is_dropped_when_the_list_is_full() {
        let mut known = VecDeque::new();
        for n in 0..=KEPT {
            remember(&mut known, &format!("secret {n}"));
            remember(&mut known, &format!("secret {n}"));
        }
        assert_eq!(known.len(), KEPT);
        assert_eq!(known.front().unwrap(), "secret 1");
    }
}
