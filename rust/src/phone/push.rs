//! A notice for a browser that is not open: Web Push (RFC 8030). The browser's maker carries it,
//! and can read neither the words nor where they lead: they are encrypted for the one browser
//! that gave its key (RFC 8291). Who sends is proven by a key of this machine (RFC 8292).

use aes_gcm::aead::{Aead as _, KeyInit as _};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use super::notices::Notice;
use crate::model::api::reason;
use crate::model::p256::{self, POINT, Signer};

/// Who the push service may ask when something is wrong with what is sent.
const CONTACT: &str = "https://github.com/gramini-tech/zclaude";
/// A push service takes 4096 bytes; what is sent is far shorter.
const RECORD: u32 = 4096;
/// How long a notice waits for a phone that is off.
const KEPT_SECS: u32 = 24 * 60 * 60;
/// A proof is good for this long; a push service takes a day at most.
const PROOF_SECS: i64 = 12 * 60 * 60;

/// Where a browser is told something, and the keys it reads with, as it gave them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub endpoint: String,
    pub keys: Keys,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Keys {
    pub p256dh: String,
    pub auth: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    /// The browser gave the address up, or its owner took the permission back.
    #[error("the browser takes no more notices")]
    Gone,
    #[error("{0}")]
    Refused(String),
    /// Worth another try.
    #[error("{0}")]
    Later(String),
}

fn refused(why: &str) -> Fault {
    Fault::Refused(why.to_owned())
}

impl Address {
    /// The address, where it is one that a browser would give.
    pub fn checked(self) -> Result<Self, Fault> {
        let url = url::Url::parse(&self.endpoint).map_err(|_| refused("that is no address"))?;
        // A push service is a public one by name: nothing here may be made to call inside the network.
        let is_name = matches!(url.host(), Some(url::Host::Domain(name)) if name.contains('.'));
        if url.scheme() != "https" || !is_name || url.port().is_some() {
            return Err(refused("that is not the address of a push service"));
        }
        self.opened()?;
        Ok(self)
    }

    /// The browser's public key and its secret.
    fn opened(&self) -> Result<(Vec<u8>, Vec<u8>), Fault> {
        let read = |text: &str| URL_SAFE_NO_PAD.decode(text.trim_end_matches('=')).ok();
        read(&self.keys.p256dh)
            .zip(read(&self.keys.auth))
            .filter(|(key, auth)| key.len() == POINT && auth.len() == 16)
            .ok_or_else(|| refused("the browser's keys cannot be read"))
    }
}

/// `words` for the holder of `theirs` and `auth`: a header and one record.
fn seal(
    words: &[u8],
    (theirs, auth): (&[u8], &[u8]),
    (mine, secret): (&[u8], &[u8]),
    salt: [u8; 16],
) -> Option<Vec<u8>> {
    let info = [b"WebPush: info\0", theirs, mine].concat();
    let mut key = [0u8; 32];
    Hkdf::<Sha256>::new(Some(auth), secret)
        .expand(&info, &mut key)
        .ok()?;
    let keys = Hkdf::<Sha256>::new(Some(&salt), &key);
    let (mut content, mut nonce) = ([0u8; 16], [0u8; 12]);
    keys.expand(b"Content-Encoding: aes128gcm\0", &mut content)
        .ok()?;
    keys.expand(b"Content-Encoding: nonce\0", &mut nonce).ok()?;
    // 2: the last record.
    let plain = [words, &[2]].concat();
    let sealed = Aes128Gcm::new_from_slice(&content)
        .ok()?
        .encrypt(Nonce::from_slice(&nonce), plain.as_slice())
        .ok()?;
    let mut out = salt.to_vec();
    out.extend(RECORD.to_be_bytes());
    out.push(u8::try_from(mine.len()).ok()?);
    out.extend(mine);
    out.extend(sealed);
    Some(out)
}

/// The proof that this machine sends it, for the push service at `endpoint`.
fn proof(signer: &Signer, endpoint: &str, now_ms: i64) -> Option<String> {
    let service = url::Url::parse(endpoint).ok()?;
    let claims = json!({
        "aud": service.origin().ascii_serialization(),
        "exp": now_ms / 1000 + PROOF_SECS,
        "sub": CONTACT,
    });
    let token = signer.token(&json!({ "typ": "JWT", "alg": "ES256" }), &claims)?;
    let key = URL_SAFE_NO_PAD.encode(&signer.public);
    Some(format!("vapid t={token}, k={key}"))
}

/// A later notice about the same thing takes the place of one that was not delivered yet.
fn topic(key: &str) -> String {
    let mut topic = URL_SAFE_NO_PAD.encode(Sha256::digest(key));
    topic.truncate(32);
    topic
}

/// Tell the browser at `to`.
pub async fn send(
    client: &reqwest::Client,
    signer: &Signer,
    to: &Address,
    notice: &Notice,
) -> Result<(), Fault> {
    let (theirs, auth) = to.opened()?;
    let words = serde_json::to_vec(notice).map_err(|e| Fault::Refused(e.to_string()))?;
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| Fault::Later(e.to_string()))?;
    let sealed = p256::agree(&theirs)
        .and_then(|(mine, secret)| seal(&words, (&theirs, &auth), (&mine, &secret), salt))
        .ok_or_else(|| refused("the browser's keys do not work"))?;
    let proof = proof(signer, &to.endpoint, crate::model::time::now_ms())
        .ok_or_else(|| refused("this machine's key does not sign"))?;
    let answer = client
        .post(&to.endpoint)
        .header("authorization", proof)
        .header("content-encoding", "aes128gcm")
        .header("content-type", "application/octet-stream")
        .header("ttl", KEPT_SECS)
        .header("urgency", if notice.waits { "high" } else { "normal" })
        .header("topic", topic(&notice.key))
        .timeout(std::time::Duration::from_secs(20))
        .body(sealed)
        .send()
        .await
        .map_err(|e| Fault::Later(format!("the push service was not reached: {}", reason(&e))))?;
    let status = answer.status();
    match status.as_u16() {
        200..300 => Ok(()),
        404 | 410 => Err(Fault::Gone),
        code => {
            let mut why = answer.text().await.unwrap_or_default();
            why.truncate(why.floor_char_boundary(200));
            let why = format!("the push service answered {code} {why}")
                .trim_end()
                .to_owned();
            Err(if code == 429 || code >= 500 {
                Fault::Later(why)
            } else {
                Fault::Refused(why)
            })
        }
    }
}

#[cfg(test)]
#[path = "push_tests.rs"]
pub(crate) mod tests;
