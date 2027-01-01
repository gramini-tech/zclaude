//! What a company says of whoever signed in, in the signed words that it gives with it.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;

/// A token's payload as JSON, read without checking its signature: the token came from the
/// company's own endpoint over TLS, and this crate has no JOSE verifier (see `dpop`).
#[must_use]
pub fn payload(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_payload_is_read_and_a_token_without_one_is_none() {
        let says = URL_SAFE_NO_PAD.encode(b"{\"chatgpt_account_id\":\"acc-1\"}");
        let token = format!("e30.{says}.sig");
        assert_eq!(payload(&token).unwrap()["chatgpt_account_id"], "acc-1");
        assert_eq!(payload("two-parts"), None);
        assert_eq!(payload("a.!!!.c"), None);
    }
}
