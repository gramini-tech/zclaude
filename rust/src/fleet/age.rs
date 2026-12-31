//! Files in the open format [age](https://age-encryption.org/v1): one body, sealed to the public
//! keys of several machines, or locked with a passphrase. The stock `age` program opens them too.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;

use super::bech32;
use crate::model::cipher::{self, CHACHA20_POLY1305, NONCE, random};

const VERSION: &[u8] = b"age-encryption.org/v1\n";
const FOR_KEY: &str = "X25519";
const FOR_WORDS: &str = "scrypt";
const SECRET: &str = "age-secret-key-";
const PUBLIC: &str = "age";
/// A body has lines of this many characters; the first shorter one ends it.
const COLUMNS: usize = 64;
/// The payload is sealed in pieces of this size, each with a tag.
const PIECE: usize = 64 * 1024;
const TAG: usize = 16;
/// 2^17 rounds take 128 MiB, the figure that OWASP names.
const WORK: u8 = 17;
/// What a file may ask of us at most: 1 GiB.
const MOST_WORK: u8 = 20;

type FileKey = [u8; 16];

/// Why a file does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Shut {
    #[error("it is no age file, or a damaged one")]
    Malformed,
    #[error("it is sealed for others")]
    Foreign,
    #[error("it was altered or cut off")]
    Altered,
}

/// The private half of a machine's key. It never prints.
#[derive(Clone, PartialEq, Eq)]
pub struct Identity([u8; 32]);

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Identity(..)")
    }
}

/// The public half: what a file is sealed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Recipient([u8; 32]);

impl Identity {
    pub fn create() -> Result<Self, getrandom::Error> {
        random().map(Self)
    }

    /// As `age-keygen` writes it.
    #[must_use]
    pub fn to_text(&self) -> String {
        bech32::encode(SECRET, &self.0).to_uppercase()
    }

    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        let is_upper = !text.contains(|c: char| c.is_ascii_lowercase());
        let text = is_upper.then(|| text.to_lowercase())?;
        bech32::decode(SECRET, &text).map(Self)
    }

    #[must_use]
    pub fn recipient(&self) -> Option<Recipient> {
        cipher::x25519_public(&self.0).map(Recipient)
    }

    /// 32 bytes for another use of this identity, named by `use_for`: they tell nothing of the key.
    #[must_use]
    pub fn derive(&self, use_for: &[u8]) -> Option<[u8; 32]> {
        cipher::derive(&[], &self.0, &[use_for])
    }

    /// The file's key, where `stanza` was made for this identity.
    fn unwrap(&self, stanza: &Stanza) -> Result<Option<FileKey>, Shut> {
        let Some(share) = stanza.of_key()? else {
            return Ok(None);
        };
        let public = self.recipient().ok_or(Shut::Malformed)?;
        let shared = cipher::x25519_shared(&self.0, &share).ok_or(Shut::Malformed)?;
        Ok(unwrap(&key_for(&share, &public, &shared), stanza))
    }
}

impl Recipient {
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        bech32::decode(PUBLIC, text).map(Self)
    }

    #[must_use]
    pub const fn bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn wrap(&self, key: &FileKey) -> Option<Stanza> {
        let once = random().ok()?;
        let share = cipher::x25519_public(&once)?;
        let shared = cipher::x25519_shared(&once, &self.0)?;
        let body = wrap(&key_for(&share, self, &shared), key)?;
        let args = vec![FOR_KEY.to_owned(), STANDARD_NO_PAD.encode(share)];
        Some(Stanza { args, body })
    }
}

impl std::fmt::Display for Recipient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&bech32::encode(PUBLIC, &self.0))
    }
}

/// What wraps the file's key for one recipient.
fn key_for(share: &[u8; 32], public: &Recipient, shared: &[u8; 32]) -> [u8; 32] {
    let salt = [share.as_slice(), &public.0].concat();
    expand(&salt, shared, b"age-encryption.org/v1/X25519")
}

fn expand(salt: &[u8], secret: &[u8], use_for: &[u8]) -> [u8; 32] {
    // 32 bytes are always there to be had from SHA-256.
    cipher::derive(salt, secret, &[use_for]).unwrap_or_default()
}

fn wrap(with: &[u8; 32], key: &FileKey) -> Option<Vec<u8>> {
    cipher::seal(&CHACHA20_POLY1305, with, [0; NONCE], &[], key)
}

fn unwrap(with: &[u8; 32], stanza: &Stanza) -> Option<FileKey> {
    let body = stanza.body.clone();
    let key = cipher::open(&CHACHA20_POLY1305, with, [0; NONCE], &[], body)?;
    key.try_into().ok()
}

fn key_of_words(words: &str, salt: &[u8], work: u8) -> Option<[u8; 32]> {
    let salt = [b"age-encryption.org/v1/scrypt".as_slice(), salt].concat();
    let params = scrypt::Params::new(work, 8, 1, 32).ok()?;
    let mut out = [0; 32];
    scrypt::scrypt(words.as_bytes(), &salt, &params, &mut out).ok()?;
    Some(out)
}

/// One wrapping of the file's key.
#[derive(Debug, PartialEq, Eq)]
struct Stanza {
    args: Vec<String>,
    body: Vec<u8>,
}

impl Stanza {
    fn is_for(&self, kind: &str) -> bool {
        self.args.first().is_some_and(|first| first == kind)
    }

    /// The share of a wrapping for a public key; `None` for one of another kind.
    fn of_key(&self) -> Result<Option<[u8; 32]>, Shut> {
        if !self.is_for(FOR_KEY) {
            return Ok(None);
        }
        let [_, share] = self.args.as_slice() else {
            return Err(Shut::Malformed);
        };
        self.fixed(share).map(Some)
    }

    /// An argument that is `N` bytes, in a wrapping whose body has the one length it can have.
    fn fixed<const N: usize>(&self, text: &str) -> Result<[u8; N], Shut> {
        let bytes = STANDARD_NO_PAD.decode(text).ok();
        let is_whole = self.body.len() == size_of::<FileKey>() + TAG;
        bytes
            .filter(|_| is_whole)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or(Shut::Malformed)
    }

    /// The file's key, for whoever knows the passphrase.
    fn key_by(&self, words: &str) -> Result<FileKey, Shut> {
        let [_, salt, work] = self.args.as_slice() else {
            return Err(Shut::Malformed);
        };
        let salt: [u8; 16] = self.fixed(salt)?;
        let with = work_of(work).and_then(|work| key_of_words(words, &salt, work));
        unwrap(&with.ok_or(Shut::Malformed)?, self).ok_or(Shut::Foreign)
    }

    fn write(&self, out: &mut String) {
        out.push_str("-> ");
        out.push_str(&self.args.join(" "));
        out.push('\n');
        let body = STANDARD_NO_PAD.encode(&self.body);
        let mut rest = body.as_str();
        while rest.len() >= COLUMNS {
            let (line, after) = rest.split_at(COLUMNS);
            out.push_str(line);
            out.push('\n');
            rest = after;
        }
        out.push_str(rest);
        out.push('\n');
    }
}

/// The readable part of a file and what follows it.
struct Parsed<'a> {
    stanzas: Vec<Stanza>,
    /// What the header's code is made over.
    covered: &'a [u8],
    mac: Vec<u8>,
    payload: &'a [u8],
}

/// Reads line by line what may only be there in one form.
struct Lines<'a> {
    all: &'a [u8],
    at: usize,
}

impl<'a> Lines<'a> {
    fn rest(&self) -> &'a [u8] {
        self.all.get(self.at..).unwrap_or_default()
    }

    fn next(&mut self) -> Option<&'a str> {
        let rest = self.rest();
        let end = rest.iter().position(|byte| *byte == b'\n')?;
        self.at += end + 1;
        std::str::from_utf8(rest.get(..end)?).ok()
    }

    /// Lines of the full length, and a shorter one.
    fn body(&mut self) -> Option<Vec<u8>> {
        let rest = self.all.get(self.at..)?;
        let mut lines = rest.split(|byte| *byte == b'\n');
        let full = lines.by_ref().take_while(|line| line.len() == COLUMNS);
        let start = full.count() * (COLUMNS + 1);
        let last = rest.get(start..)?.iter().position(|byte| *byte == b'\n');
        let end = start + last.filter(|length| *length < COLUMNS)?;
        self.at += end + 1;
        let letters = rest.iter().take(end).filter(|byte| **byte != b'\n');
        let letters: Vec<u8> = letters.copied().collect();
        STANDARD_NO_PAD.decode(letters).ok()
    }

    /// The next part; where it is not whole, it is still to be read.
    fn stanza(&mut self) -> Option<Stanza> {
        let from = self.at;
        let read = self.stanza_here();
        if read.is_none() {
            self.at = from;
        }
        read
    }

    fn stanza_here(&mut self) -> Option<Stanza> {
        let first = self.next()?.strip_prefix("-> ")?;
        let args: Vec<String> = first.split(' ').map(str::to_owned).collect();
        let is_word = |arg: &String| !arg.is_empty() && arg.bytes().all(|b| b.is_ascii_graphic());
        args.iter().all(is_word).then_some(())?;
        let body = self.body()?;
        Some(Stanza { args, body })
    }

    /// The line with the code, after `stanzas`, and what follows it.
    fn end(mut self, stanzas: Vec<Stanza>) -> Option<Parsed<'a>> {
        let covered = self.all.get(..self.at + 3)?;
        let mac = STANDARD_NO_PAD.decode(self.next()?.strip_prefix("--- ")?);
        let mac = mac.ok().filter(|mac| mac.len() == 32)?;
        let is_whole = !stanzas.is_empty();
        is_whole.then_some(Parsed {
            stanzas,
            covered,
            mac,
            payload: self.rest(),
        })
    }
}

fn parse(file: &[u8]) -> Option<Parsed<'_>> {
    let at = file.starts_with(VERSION).then_some(VERSION.len())?;
    let mut lines = Lines { all: file, at };
    let stanzas = std::iter::from_fn(|| lines.stanza()).collect();
    lines.end(stanzas)
}

/// A passphrase stands alone: whoever knows it is the only one who can have made the file.
fn is_mixed(stanzas: &[Stanza]) -> bool {
    stanzas.len() > 1 && stanzas.iter().any(|one| one.is_for(FOR_WORDS))
}

fn read(file: &[u8]) -> Result<Parsed<'_>, Shut> {
    let parsed = parse(file).filter(|parsed| !is_mixed(&parsed.stanzas));
    parsed.ok_or(Shut::Malformed)
}

fn mac_of(key: &FileKey, covered: &[u8]) -> Vec<u8> {
    cipher::mac(&expand(&[], key, b"header"), covered)
}

impl Parsed<'_> {
    fn open(&self, key: &FileKey) -> Result<Vec<u8>, Shut> {
        if !cipher::is_same(&mac_of(key, self.covered), &self.mac) {
            return Err(Shut::Altered);
        }
        let (salt, body) = self.payload.split_at_checked(16).ok_or(Shut::Malformed)?;
        open_payload(&expand(salt, key, b"payload"), body).ok_or(Shut::Altered)
    }
}

/// The number of a piece, and whether it is the last.
fn nonce(piece: usize, is_last: bool) -> [u8; NONCE] {
    let mut nonce = [0; NONCE];
    if let Some(count) = nonce.get_mut(3..11) {
        count.copy_from_slice(&(piece as u64).to_be_bytes());
    }
    if let Some(last) = nonce.last_mut() {
        *last = u8::from(is_last);
    }
    nonce
}

fn seal_payload(key: &FileKey, plain: &[u8]) -> Option<Vec<u8>> {
    let salt: [u8; 16] = random().ok()?;
    let key = expand(&salt, key, b"payload");
    let last = plain.len().saturating_sub(1) / PIECE;
    let mut out = salt.to_vec();
    for at in 0..=last {
        let end = plain.len().min((at + 1) * PIECE);
        let piece = plain.get(at * PIECE..end)?;
        out.extend(cipher::seal(
            &CHACHA20_POLY1305,
            &key,
            nonce(at, at == last),
            &[],
            piece,
        )?);
    }
    Some(out)
}

fn open_payload(key: &[u8; 32], body: &[u8]) -> Option<Vec<u8>> {
    let last = body.len().checked_sub(1)? / (PIECE + TAG);
    let mut out = Vec::with_capacity(body.len());
    for (at, piece) in body.chunks(PIECE + TAG).enumerate() {
        let nonce = nonce(at, at == last);
        let plain = cipher::open(&CHACHA20_POLY1305, key, nonce, &[], piece.to_vec())?;
        // Only a file without anything in it ends with an empty piece.
        (at == 0 || !plain.is_empty()).then_some(())?;
        out.extend(plain);
    }
    Some(out)
}

fn write(key: &FileKey, stanzas: &[Stanza], plain: &[u8]) -> Option<Vec<u8>> {
    let mut header = String::from_utf8_lossy(VERSION).into_owned();
    for stanza in stanzas {
        stanza.write(&mut header);
    }
    header.push_str("---");
    let mac = STANDARD_NO_PAD.encode(mac_of(key, header.as_bytes()));
    header.push(' ');
    header.push_str(&mac);
    header.push('\n');
    let mut file = header.into_bytes();
    file.extend(seal_payload(key, plain)?);
    Some(file)
}

/// `plain`, for whoever has the private half of one of `to`. `None` without anybody, or random numbers.
#[must_use]
pub fn seal(plain: &[u8], to: &[Recipient]) -> Option<Vec<u8>> {
    let key = random().ok()?;
    let stanzas: Option<Vec<Stanza>> = to.iter().map(|one| one.wrap(&key)).collect();
    write(&key, &stanzas.filter(|all| !all.is_empty())?, plain)
}

/// What [`seal`] made for this identity among others.
pub fn open(file: &[u8], identity: &Identity) -> Result<Vec<u8>, Shut> {
    let parsed = read(file)?;
    let mine = parsed.stanzas.iter().map(|one| identity.unwrap(one));
    let all: Vec<Option<FileKey>> = mine.collect::<Result<_, _>>()?;
    let key = all.into_iter().flatten().next().ok_or(Shut::Foreign)?;
    parsed.open(&key)
}

/// `plain`, for whoever knows `words`. It takes 128 MiB and part of a second.
#[must_use]
pub fn lock(plain: &[u8], words: &str) -> Option<Vec<u8>> {
    let (key, salt) = (random().ok()?, random::<16>().ok()?);
    let body = wrap(&key_of_words(words, &salt, WORK)?, &key)?;
    let salt = STANDARD_NO_PAD.encode(salt);
    let args = vec![FOR_WORDS.to_owned(), salt, WORK.to_string()];
    write(&key, &[Stanza { args, body }], plain)
}

/// How much work a passphrase asks for: digits alone, the first of them no zero.
fn work_of(text: &str) -> Option<u8> {
    let is_plain = !text.starts_with('0') && text.bytes().all(|b| b.is_ascii_digit());
    let work = text.parse().ok().filter(|work| *work <= MOST_WORK);
    work.filter(|_| is_plain)
}

/// What [`lock`] made with the same words.
pub fn unlock(file: &[u8], words: &str) -> Result<Vec<u8>, Shut> {
    let parsed = read(file)?;
    let stanza = parsed.stanzas.iter().find(|one| one.is_for(FOR_WORDS));
    let key = stanza.ok_or(Shut::Foreign)?.key_by(words)?;
    parsed.open(&key)
}

#[cfg(test)]
#[path = "age_tests.rs"]
mod tests;
