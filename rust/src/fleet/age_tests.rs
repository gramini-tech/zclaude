//! Against the vectors that the format's authors publish (`goldens/age`, C2SP/CCTV).

use std::collections::BTreeMap;

use sha2::{Digest, Sha256};

use super::*;

struct Vector {
    name: String,
    says: BTreeMap<String, String>,
    identities: Vec<String>,
    file: Vec<u8>,
}

fn vector(name: String, bytes: &[u8]) -> Vector {
    let end = bytes.windows(2).position(|two| two == b"\n\n").unwrap();
    let head = std::str::from_utf8(&bytes[..end]).unwrap();
    let says = || head.lines().map(|line| line.split_once(": ").unwrap());
    let mut file = bytes[end + 2..].to_vec();
    if says().any(|(key, _)| key == "compressed") {
        file = miniz_oxide::inflate::decompress_to_vec_zlib(&file).unwrap();
    }
    Vector {
        name,
        identities: says()
            .filter(|(key, _)| *key == "identity")
            .map(|(_, text)| text.to_owned())
            .collect(),
        says: says()
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect(),
        file,
    }
}

fn vectors() -> Vec<Vector> {
    let at = concat!(env!("CARGO_MANIFEST_DIR"), "/goldens/age");
    let files = std::fs::read_dir(at).unwrap().map(Result::unwrap);
    files
        .map(|file| {
            let name = file.file_name().into_string().unwrap();
            vector(name, &std::fs::read(file.path()).unwrap())
        })
        .collect()
}

impl Vector {
    fn open(&self) -> Result<Vec<u8>, Shut> {
        if let Some(words) = self.says.get("passphrase") {
            return unlock(&self.file, words);
        }
        let named = self.identities.iter().map(|text| Identity::from_text(text));
        let anybody = Identity::create().ok();
        let tried = named
            .chain([anybody])
            .map(|one| open(&self.file, &one.unwrap()));
        let foreign = Err(Shut::Foreign);
        tried
            .into_iter()
            .find(|got| *got != foreign)
            .unwrap_or(foreign)
    }
}

#[test]
fn every_published_vector_opens_or_is_refused_as_it_says() {
    let vectors = vectors();
    assert!(vectors.len() > 80, "{}", vectors.len());
    for vector in vectors {
        let name = &vector.name;
        match (vector.says["expect"].as_str(), vector.open()) {
            ("success", Ok(plain)) => {
                let hash = crate::model::paths::hex(&Sha256::digest(&plain));
                assert_eq!(hash, vector.says["payload"], "{name}");
            }
            ("header failure", Err(Shut::Malformed))
            | ("no match", Err(Shut::Foreign))
            | ("HMAC failure" | "payload failure", Err(Shut::Altered)) => {}
            (expect, got) => panic!("{name}: {expect}, got {:?}", got.map(|p| p.len())),
        }
    }
}

#[test]
fn what_is_sealed_to_several_opens_for_each_of_them_and_for_nobody_else() {
    let all: Vec<Identity> = (0..3).map(|_| Identity::create().unwrap()).collect();
    let to: Vec<Recipient> = all.iter().map(|one| one.recipient().unwrap()).collect();
    for size in [0, 1, PIECE, PIECE + 1, 3 * PIECE] {
        let plain = vec![7; size];
        let file = seal(&plain, &to[..2]).unwrap();
        assert_eq!(open(&file, &all[0]).as_ref(), Ok(&plain));
        assert_eq!(open(&file, &all[1]).as_ref(), Ok(&plain));
        assert_eq!(open(&file, &all[2]), Err(Shut::Foreign));
    }
    assert_eq!(seal(b"for nobody", &[]), None);
}

#[test]
fn a_passphrase_opens_what_it_locked() {
    let file = lock(b"plain", "three quiet words").unwrap();
    assert_eq!(unlock(&file, "three quiet words").unwrap(), b"plain");
    assert_eq!(unlock(&file, "three quiet word"), Err(Shut::Foreign));
}

#[test]
fn a_key_is_written_as_the_specification_does() {
    let text = "AGE-SECRET-KEY-1GFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPYYSJZGFPQ4EGAEX";
    let identity = Identity::from_text(text).unwrap();
    assert_eq!(identity.to_text(), text);
    let public = identity.recipient().unwrap();
    let shown = "age1zvkyg2lqzraa2lnjvqej32nkuu0ues2s82hzrye869xeexvn73equnujwj";
    assert_eq!(public.to_string(), shown);
    assert_eq!(Recipient::from_text(shown), Some(public));
    assert_eq!(Recipient::from_text(&shown.replace("zvky", "zvkx")), None);
    assert_eq!(Identity::from_text(&text.to_lowercase()), None);
    assert_eq!(format!("{identity:?}"), "Identity(..)");
}
