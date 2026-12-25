//! DPoP (RFC 9449): the proof that Google's token endpoint wants with every code and every
//! refresh, signed ES256 with a P-256 key kept beside the login (Google's own guide,
//! developers.google.com/identity/protocols/oauth2/native-app, read 24 Dec 2026). The access
//! token itself is a plain bearer token: no other request carries a proof.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::http::{self, Body, CALL, Reply, Request};
use super::{Fault, pkce};
use crate::model::p256::Signer;

/// A private P-256 device key as a JWK, stored with the login it signs for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    /// Always `EC`.
    pub kty: String,
    /// Always `P-256`.
    pub crv: String,
    pub x: String,
    pub y: String,
    /// The private scalar.
    pub d: String,
}

impl Key {
    /// A new device key.
    pub fn new() -> Result<Self, Fault> {
        let (d, signer) = Signer::new()
            .ok_or_else(|| Fault::Later("No key could be made. Try again.".to_owned()))?;
        // The point is `4`, then x and y.
        let (x, y) = signer.public.get(1..).unwrap_or_default().split_at(32);
        Ok(Self {
            kty: "EC".to_owned(),
            crv: "P-256".to_owned(),
            x: pkce::base64url(x),
            y: pkce::base64url(y),
            d: pkce::base64url(&d),
        })
    }

    /// A proof for a `POST` to `url`. `jti` is unique per request; `iat` is Unix seconds; `nonce`
    /// is the last `DPoP-Nonce` Google sent.
    fn proof(&self, url: &str, jti: &str, iat: i64, nonce: Option<&str>) -> Result<String, Fault> {
        let htu = url::Url::parse(url).map_or_else(
            |_| url.to_owned(),
            |at| format!("{}://{}{}", at.scheme(), at.authority(), at.path()),
        );
        let header = json!({
            "typ": "dpop+jwt",
            "alg": "ES256",
            "jwk": { "kty": self.kty, "crv": self.crv, "x": self.x, "y": self.y },
        });
        let mut claims = json!({ "jti": jti, "htm": "POST", "htu": htu, "iat": iat });
        if let Some(nonce) = nonce.filter(|n| !n.is_empty())
            && let Some(object) = claims.as_object_mut()
        {
            object.insert("nonce".to_owned(), json!(nonce));
        }
        URL_SAFE_NO_PAD
            .decode(&self.d)
            .ok()
            .and_then(|d| Signer::of(&d))
            .and_then(|signer| signer.token(&header, &claims))
            .ok_or_else(|| {
                Fault::Again("The key kept with this login is damaged. Sign in again.".to_owned())
            })
    }
}

fn post(
    url: &str,
    body: &Body,
    key: &Key,
    jti: &str,
    iat: i64,
    nonce: Option<&str>,
) -> Result<Reply, Fault> {
    let proof = key.proof(url, jti, iat, nonce)?;
    let request = Request::post_form(url, body.clone()).with("dpop", &proof);
    http::send(&request, CALL)
}

fn now() -> i64 {
    crate::model::time::now_ms() / 1000
}

/// A code for tokens. The proof is named after the code, which is good for one request, so this
/// one is never sent twice.
pub fn exchange(url: &str, body: &Body, key: &Key, code: &str) -> Result<Reply, Fault> {
    let jti = pkce::base64url(&Sha256::digest(code.as_bytes()));
    post(url, body, key, &jti, now(), None)
}

/// A refresh, and the nonce to begin the next one with. Two refusals are cured by asking again,
/// in either order: a nonce that is old or missing (the refusal brings the new one), and a clock
/// that is off (the refusal's `Date` is Google's).
pub fn refresh(
    url: &str,
    body: &Body,
    key: &Key,
    nonce: Option<&str>,
) -> Result<(Reply, Option<String>), Fault> {
    let mut nonce = nonce.map(str::to_owned);
    let mut iat = None;
    let mut left = 2;
    loop {
        let jti = pkce::random(24)?;
        let at = iat.unwrap_or_else(now);
        let reply = post(url, body, key, &jti, at, nonce.as_deref())?;
        let fresh = reply.header("dpop-nonce").map(str::to_owned);
        let told = reply.json().filter(|_| !reply.ok());
        let cured = match told
            .as_ref()
            .and_then(|t| t.get("error"))
            .and_then(Value::as_str)
        {
            Some("use_dpop_nonce") => fresh.is_some() && fresh != nonce,
            Some("invalid_dpop_proof") if iat.is_none() => {
                iat = reply.header("date").and_then(date);
                iat.is_some()
            }
            _ => false,
        };
        nonce = fresh.or(nonce);
        if left == 0 || !cured {
            return Ok((reply, nonce));
        }
        left -= 1;
    }
}

/// An HTTP date as Unix seconds.
fn date(text: &str) -> Option<i64> {
    let at = httpdate::parse_http_date(text).ok()?;
    let since = at.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(since.as_secs()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testkit::{Answer, Seen, http_server};

    fn parts(proof: &str) -> (Value, Value) {
        let mut parts = proof
            .split('.')
            .map(|part| URL_SAFE_NO_PAD.decode(part).unwrap());
        let mut json = || serde_json::from_slice::<Value>(&parts.next().unwrap()).unwrap();
        (json(), json())
    }

    fn claims(ask: &Seen) -> Value {
        parts(ask.header("dpop").unwrap()).1
    }

    #[test]
    fn a_proof_has_google_s_shape_and_never_the_private_number() {
        let key = Key::new().unwrap();
        let url = "https://oauth2.googleapis.com/token?ignored=yes";
        let proof = key
            .proof(url, "jti-1", 1_700_000_000, Some("nonce-1"))
            .unwrap();
        let (header, claims) = parts(&proof);
        assert_eq!(
            header,
            json!({ "typ": "dpop+jwt", "alg": "ES256",
                "jwk": { "kty": "EC", "crv": "P-256", "x": key.x, "y": key.y } }),
            "only the public members: never d"
        );
        assert_eq!(
            claims,
            json!({ "jti": "jti-1", "htm": "POST", "htu": "https://oauth2.googleapis.com/token",
                "iat": 1_700_000_000_i64, "nonce": "nonce-1" })
        );
        let first = key.proof(url, "jti-1", 1, None).unwrap();
        assert_eq!(
            parts(&first).1.get("nonce"),
            None,
            "none until Google sends one"
        );
        assert_eq!([&key.x, &key.y, &key.d].map(String::len), [43; 3]);
        let bad = Key {
            d: "x".to_owned(),
            ..key
        };
        let fault = bad.proof(url, "j", 1, None).unwrap_err();
        assert!(matches!(&fault, Fault::Again(why) if why.contains("Sign in again")));
    }

    fn body() -> Body {
        Body::form(&[("grant_type", "refresh_token")])
    }

    const DATE: &str = "Tue, 14 Nov 2023 22:13:20 GMT";

    #[test]
    fn a_missing_nonce_and_a_wrong_clock_are_each_cured_once_in_either_order() {
        let key = Key::new().unwrap();
        for clock_first in [true, false] {
            let (base, seen) = http_server(move |ask| {
                let claims = claims(ask);
                let clock = claims["iat"] == 1_700_000_000_i64;
                let nonce = claims["nonce"] == "n-1";
                let wrong_clock = || {
                    Answer::status(400, r#"{"error":"invalid_dpop_proof"}"#)
                        .with_header("date", DATE)
                };
                let old_nonce = || {
                    Answer::status(400, r#"{"error":"use_dpop_nonce"}"#)
                        .with_header("dpop-nonce", "n-1")
                };
                match (clock, nonce) {
                    (true, true) => {
                        Answer::ok(&json!({ "access_token": "t" })).with_header("dpop-nonce", "n-2")
                    }
                    (false, _) if clock_first => wrong_clock(),
                    (_, false) => old_nonce(),
                    _ => wrong_clock(),
                }
            });
            let url = format!("{base}/token");
            let (reply, nonce) = refresh(&url, &body(), &key, Some("n-0")).unwrap();
            assert_eq!((reply.status, nonce.as_deref()), (200, Some("n-2")));
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 3, "clock first: {clock_first}");
            let ids: std::collections::BTreeSet<String> = seen
                .iter()
                .map(|ask| claims(ask)["jti"].to_string())
                .collect();
            assert_eq!(ids.len(), 3, "each request has an id of its own");
        }
    }

    #[test]
    fn a_refusal_that_asking_again_does_not_cure_is_handed_on() {
        let key = Key::new().unwrap();
        for (error, header, asked) in [
            // The nonce that was just used.
            ("use_dpop_nonce", Some(("dpop-nonce", "n-0")), 1),
            ("use_dpop_nonce", None, 1),
            ("invalid_dpop_proof", None, 1),
            // The clock is put right, and the proof is refused all the same.
            ("invalid_dpop_proof", Some(("date", DATE)), 2),
            ("invalid_grant", Some(("dpop-nonce", "n-1")), 1),
        ] {
            let (base, seen) = http_server(move |_| {
                let answer = Answer::status(400, &json!({ "error": error }).to_string());
                match header {
                    Some((name, value)) => answer.with_header(name, value),
                    None => answer,
                }
            });
            let url = format!("{base}/token");
            let (reply, _) = refresh(&url, &body(), &key, Some("n-0")).unwrap();
            assert_eq!(reply.status, 400);
            assert_eq!(seen.lock().unwrap().len(), asked, "{error} {header:?}");
        }
    }

    #[test]
    fn a_code_is_sent_once_under_its_own_name() {
        let key = Key::new().unwrap();
        let (base, seen) = http_server(|_| {
            Answer::status(400, r#"{"error":"use_dpop_nonce"}"#).with_header("dpop-nonce", "n-1")
        });
        let url = format!("{base}/token");
        assert_eq!(exchange(&url, &body(), &key, "abc").unwrap().status, 400);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        // The SHA-256 of "abc" (FIPS 180-2, appendix B.1).
        assert_eq!(
            claims(&seen[0])["jti"],
            "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0"
        );
    }

    #[test]
    fn the_stored_key_round_trips() {
        let key = Key::new().unwrap();
        let text = serde_json::to_string(&key).unwrap();
        assert_eq!(serde_json::from_str::<Key>(&text).unwrap(), key);
    }
}
