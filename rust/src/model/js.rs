//! The few JavaScript behaviours cdeck's files depend on, so a value read or
//! written here is the value Node reads or writes.

use std::fmt::Write as _;

use serde_json::{Number, Value};

/// `decodeURIComponent`, of what [`encode_uri_component`] made.
#[must_use]
pub fn decode_uri_component(value: &str) -> String {
    // A form's pair, without the one thing that a form reads otherwise.
    let pair = format!("v={}", value.replace('+', "%2B"));
    let mut pairs = url::form_urlencoded::parse(pair.as_bytes());
    pairs
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ~` as percent-encoded UTF-8.
#[must_use]
pub fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// `Number(value)` for what a JSON file can hold: `null`, `""` and `false` are
/// 0, `true` is 1, a string is parsed after trimming (decimal, exponent, and
/// the `0x`/`0o`/`0b` forms), anything else is `NaN` (here `None`).
#[must_use]
pub fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::Null => Some(0.0),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::String(s) => parse_number(s.trim()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

fn parse_number(text: &str) -> Option<f64> {
    if text.is_empty() {
        return Some(0.0);
    }
    let radix = |prefix: &str, base: u32| {
        let digits = text
            .strip_prefix(prefix)
            .or_else(|| text.strip_prefix(&prefix.to_uppercase()))?;
        #[allow(clippy::cast_precision_loss)]
        u64::from_str_radix(digits, base).ok().map(|n| n as f64)
    };
    if let Some(n) = radix("0x", 16)
        .or_else(|| radix("0o", 8))
        .or_else(|| radix("0b", 2))
    {
        return Some(n);
    }
    match text {
        "Infinity" | "+Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        // Rust also accepts "inf", "nan" and "infinity", which Number() does not.
        _ if text
            .chars()
            .any(|c| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E')) =>
        {
            None
        }
        _ => text.parse().ok(),
    }
}

/// A number as `JSON.stringify` writes it: integral values without a fraction.
#[must_use]
pub fn number_value(n: f64) -> Value {
    #[allow(clippy::cast_possible_truncation)]
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        Value::Number(Number::from(n as i64))
    } else {
        Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

/// A key JavaScript treats as an array index (canonical decimal below 2^32 - 1):
/// such keys come first in an object, ascending, whatever order they were added in.
#[must_use]
pub fn array_index(key: &str) -> Option<u64> {
    let n: u64 = key.parse().ok()?;
    (n.to_string() == key && n < u64::from(u32::MAX)).then_some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn converts_as_javascript_number_does() {
        let cases = [
            (json!(5), Some(5.0)),
            (json!(1.5), Some(1.5)),
            (json!(null), Some(0.0)),
            (json!(true), Some(1.0)),
            (json!(""), Some(0.0)),
            (json!(" 42 "), Some(42.0)),
            (json!("1e3"), Some(1000.0)),
            (json!("0x10"), Some(16.0)),
            (json!("abc"), None),
            (json!("inf"), None),
            (json!([]), None),
        ];
        for (value, want) in cases {
            assert_eq!(number(&value), want, "{value}");
        }
    }

    #[test]
    fn writes_numbers_as_json_stringify_does() {
        assert_eq!(
            serde_json::to_string(&number_value(300_000.0)).unwrap(),
            "300000"
        );
        assert_eq!(serde_json::to_string(&number_value(1.5)).unwrap(), "1.5");
        assert_eq!(array_index("2"), Some(2));
        assert_eq!(array_index("02"), None);
        assert_eq!(array_index("x"), None);
    }
    #[test]
    fn a_component_is_encoded_as_javascript_encodes_it() {
        assert_eq!(encode_uri_component("/a b/ü&x"), "%2Fa%20b%2F%C3%BC%26x");
        assert_eq!(encode_uri_component("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(encode_uri_component("*.mjs"), "%2A.mjs");
    }
}
