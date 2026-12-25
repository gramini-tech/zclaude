//! What is sent, against the example of RFC 8291 and a browser that reads it with its own key.

use std::io::{Read as _, Write as _};

use rustls::crypto::{ActiveKeyExchange, aws_lc_rs};

use super::*;

fn bytes(text: &str) -> Vec<u8> {
    URL_SAFE_NO_PAD.decode(text).unwrap()
}

/// A browser: it gives its address, and reads one notice.
pub struct Browser {
    key: Box<dyn ActiveKeyExchange>,
    auth: [u8; 16],
}

impl Browser {
    pub fn new() -> Self {
        Self {
            key: aws_lc_rs::kx_group::SECP256R1.start().unwrap(),
            auth: [9; 16],
        }
    }

    pub fn at(&self, endpoint: &str) -> Address {
        Address {
            endpoint: endpoint.to_owned(),
            keys: Keys {
                p256dh: URL_SAFE_NO_PAD.encode(self.key.pub_key()),
                auth: URL_SAFE_NO_PAD.encode(self.auth),
            },
        }
    }

    /// The words in `body`, as RFC 8188 and 8291 have a browser read them.
    fn reads(self, body: &[u8]) -> Vec<u8> {
        let (salt, rest) = body.split_at(16);
        assert_eq!(rest[..5], [0, 0, 16, 0, 65], "records of 4096, a key of 65");
        let (sender, sealed) = rest[5..].split_at(65);
        let mine = self.key.pub_key().to_vec();
        let secret = self.key.complete(sender).unwrap();
        let expand = |salt: &[u8], from: &[u8], info: &[u8], len: usize| {
            let mut out = vec![0; len];
            Hkdf::<Sha256>::new(Some(salt), from)
                .expand(info, &mut out)
                .unwrap();
            out
        };
        let info = [b"WebPush: info\0", mine.as_slice(), sender].concat();
        let key = expand(&self.auth, secret.secret_bytes(), &info, 32);
        let content = expand(salt, &key, b"Content-Encoding: aes128gcm\0", 16);
        let nonce = expand(salt, &key, b"Content-Encoding: nonce\0", 12);
        let mut plain = Aes128Gcm::new_from_slice(&content)
            .unwrap()
            .decrypt(Nonce::from_slice(&nonce), sealed)
            .unwrap();
        assert_eq!(plain.pop(), Some(2), "the last record");
        plain
    }
}

pub fn notice(key: &str) -> Notice {
    Notice {
        key: key.to_owned(),
        title: "shop on lab asks".to_owned(),
        body: "Drop the old table?".to_owned(),
        to: "#session/m1/s1".to_owned(),
        waits: true,
    }
}

/// A push service that takes one notice and answers `answer`.
fn service(answer: &'static str) -> (String, std::thread::JoinHandle<(String, Vec<u8>)>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = format!(
        "http://{}/send/secret-of-the-browser",
        listener.local_addr().unwrap()
    );
    let took = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut all = Vec::new();
        let (head, body) = loop {
            let mut piece = [0; 4096];
            let n = stream.read(&mut piece).unwrap();
            all.extend(&piece[..n]);
            let Some(at) = all.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8(all[..at].to_vec())
                .unwrap()
                .to_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap();
            if all.len() >= at + 4 + length.parse::<usize>().unwrap() {
                break (head, all[at + 4..].to_vec());
            }
        };
        stream.write_all(answer.as_bytes()).unwrap();
        (head, body)
    });
    (at, took)
}

/// The example of RFC 8291, section 5, with the values of its appendix A.
#[test]
fn the_standard_s_example_comes_out_byte_for_byte() {
    let theirs = bytes(
        "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
    );
    let mine = bytes(
        "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
    );
    let secret = bytes("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs");
    let auth = bytes("BTBZMqHH6r4Tts7J_aSIgg");
    let salt = bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
    let words = b"When I grow up, I want to be a watermelon";
    let sealed = seal(words, (&theirs, &auth), (&mine, &secret), salt).unwrap();
    let head = "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8";
    let rest = "8pfeW0KbunFT06SuDKoJH9Ql87S1QUrdirN6GcG7sFz1y1sqLgVi1VhjVkHsUoEsbI_0LpXMuGvnzQ";
    assert_eq!(sealed, [bytes(head), bytes(rest)].concat());
}

#[tokio::test]
async fn the_browser_reads_the_notice_and_nobody_on_the_way_does() {
    let (at, took) = service("HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n");
    let browser = Browser::new();
    let (_, signer) = Signer::new().unwrap();
    let client = reqwest::Client::new();
    let to = browser.at(&at);
    send(&client, &signer, &to, &notice("ask/1")).await.unwrap();
    let (head, body) = took.join().unwrap();
    assert!(!body.windows(5).any(|w| w == b"table"), "sealed");
    for line in ["content-encoding: aes128gcm", "ttl: 86400", "urgency: high"] {
        assert!(head.contains(line), "{line} in {head}");
    }
    let topic = head
        .lines()
        .find_map(|l| l.strip_prefix("topic: "))
        .unwrap();
    assert_eq!(topic.len(), 32, "all that a push service takes");
    let said: serde_json::Value = serde_json::from_slice(&browser.reads(&body)).unwrap();
    assert_eq!(
        said,
        json!({"key":"ask/1","title":"shop on lab asks","body":"Drop the old table?","to":"#session/m1/s1"})
    );
}

#[test]
fn the_proof_names_the_push_service_and_no_person_and_ends_within_a_day() {
    let (_, signer) = Signer::new().unwrap();
    let proof = proof(
        &signer,
        "https://push.example.com/send/secret",
        1_800_000_000_000,
    )
    .unwrap();
    let (token, key) = proof
        .strip_prefix("vapid t=")
        .unwrap()
        .split_once(", k=")
        .unwrap();
    assert_eq!(bytes(key), signer.public);
    let claims: serde_json::Value =
        serde_json::from_slice(&bytes(token.split('.').nth(1).unwrap())).unwrap();
    assert_eq!(claims["aud"], "https://push.example.com");
    assert_eq!(claims["sub"], CONTACT);
    let lasts = claims["exp"].as_i64().unwrap() - 1_800_000_000;
    assert!((3600..86_400).contains(&lasts), "{lasts}");
}

#[tokio::test]
async fn what_the_push_service_answers_says_what_to_do_next_and_the_address_is_not_told() {
    let (_, signer) = Signer::new().unwrap();
    let client = reqwest::Client::new();
    for (answer, want) in [
        ("HTTP/1.1 410 Gone\r\ncontent-length: 0\r\n\r\n", "gone"),
        (
            "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n",
            "gone",
        ),
        (
            "HTTP/1.1 429 Too Many\r\ncontent-length: 0\r\n\r\n",
            "later",
        ),
        ("HTTP/1.1 503 Away\r\ncontent-length: 0\r\n\r\n", "later"),
        (
            "HTTP/1.1 403 No\r\ncontent-length: 9\r\n\r\nBadJwtTok",
            "refused",
        ),
    ] {
        let (at, took) = service(answer);
        let fault = send(&client, &signer, &Browser::new().at(&at), &notice("k"))
            .await
            .unwrap_err();
        took.join().unwrap();
        let is = match &fault {
            Fault::Gone => "gone",
            Fault::Later(_) => "later",
            Fault::Refused(why) => {
                assert!(why.contains("403 BadJwtTok"), "{why}");
                "refused"
            }
        };
        assert_eq!(is, want, "{answer}");
    }
    let nobody = Browser::new().at("http://127.0.0.1:9/send/secret-of-the-browser");
    let fault = send(&client, &signer, &nobody, &notice("k"))
        .await
        .unwrap_err();
    assert!(
        matches!(&fault, Fault::Later(why) if !why.contains("secret")),
        "{fault}"
    );
}

#[test]
fn only_the_address_of_a_public_service_is_taken() {
    let browser = Browser::new();
    assert!(
        browser
            .at("https://push.example.com/send/1")
            .checked()
            .is_ok()
    );
    for endpoint in [
        "http://push.example.com/send/1",
        "https://127.0.0.1/send/1",
        "https://[::1]/send/1",
        "https://localhost/send/1",
        "https://push.example.com:8443/send/1",
        "nonsense",
    ] {
        assert!(browser.at(endpoint).checked().is_err(), "{endpoint}");
    }
    let mut broken = browser.at("https://push.example.com/send/1");
    broken.keys.auth = "short".to_owned();
    assert!(broken.checked().is_err());
}
