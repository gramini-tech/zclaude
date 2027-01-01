//! A line that only its two ends can read, whoever carries it: [Noise](https://noiseprotocol.org/noise.html),
//! `Noise_IK_25519_AESGCM_SHA256`. Who begins it knows the key of the other end beforehand and shows its own.

use sha2::{Digest as _, Sha256, Sha512};

use super::field;
use crate::model::cipher::{self, AES_256_GCM, NONCE};

const NAME: &[u8; 28] = b"Noise_IK_25519_AESGCM_SHA256";
const KEY: usize = 32;
const TAG: usize = 16;
/// The longest message, sealed.
pub const MOST: usize = 65_535;
/// How much of a message may be said in it.
pub const ROOM: usize = MOST - TAG;

type Key = [u8; KEY];

/// A key with both its halves. It never prints.
#[derive(Clone)]
pub struct Pair {
    secret: Key,
    pub public: Key,
}

impl Pair {
    #[must_use]
    pub fn of(secret: Key) -> Option<Self> {
        let public = cipher::x25519_public(&secret)?;
        Some(Self { secret, public })
    }

    /// The pair of a machine that signs with the key made from `seed`: the same key, as one agrees with it.
    #[must_use]
    pub fn of_seed(seed: &Key) -> Option<Self> {
        let hash = Sha512::digest(seed);
        Self::of(*hash.first_chunk()?)
    }

    fn create() -> Option<Self> {
        Self::of(cipher::random().ok()?)
    }

    fn with(&self, other: &Key) -> Option<Key> {
        cipher::x25519_shared(&self.secret, other)
    }
}

/// The public half of a machine on a line, from the one by which it is known that it signs.
#[must_use]
pub fn public_of(signs: &Key) -> Key {
    field::agrees_as(signs)
}

/// One way of a line. Each message has its number, so one that is changed, left out or repeated ends it.
pub struct Way {
    key: Key,
    count: u64,
}

impl Way {
    const fn of(key: Key) -> Self {
        Self { key, count: 0 }
    }

    fn next(&mut self) -> Option<[u8; NONCE]> {
        let mut nonce = [0; NONCE];
        let count = self.count.to_be_bytes();
        let places = nonce.iter_mut().skip(NONCE - count.len());
        places.zip(count).for_each(|(place, byte)| *place = byte);
        self.count = self.count.checked_add(1)?;
        Some(nonce)
    }

    fn seals(&mut self, with: &[u8], plain: &[u8]) -> Option<Vec<u8>> {
        let nonce = self.next()?;
        cipher::seal(&AES_256_GCM, &self.key, nonce, with, plain)
    }

    fn opens(&mut self, with: &[u8], sealed: Vec<u8>) -> Option<Vec<u8>> {
        let nonce = self.next()?;
        cipher::open(&AES_256_GCM, &self.key, nonce, with, sealed)
    }

    /// `None`: it is longer than [`ROOM`], or the line has said all that it can.
    #[must_use]
    pub fn seal(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
        (plain.len() <= ROOM).then(|| self.seals(&[], plain))?
    }

    /// `None`: it is not what the other end said next. Nothing after it can be read.
    #[must_use]
    pub fn open(&mut self, sealed: Vec<u8>) -> Option<Vec<u8>> {
        self.opens(&[], sealed)
    }
}

/// What both ends have gone through together so far.
struct Shake {
    chain: Key,
    hash: Key,
    way: Option<Way>,
}

impl Shake {
    fn begun(before: &[u8], of_asked: &Key) -> Self {
        let mut name = [0; KEY];
        name.iter_mut().zip(NAME).for_each(|(at, byte)| *at = *byte);
        let mut shake = Self {
            chain: name,
            hash: name,
            way: None,
        };
        shake.heard(before);
        shake.heard(of_asked);
        shake
    }

    fn heard(&mut self, text: &[u8]) {
        let mut hash = Sha256::new();
        hash.update(self.hash);
        hash.update(text);
        self.hash = hash.finalize().into();
    }

    /// Two keys made of all before and of `more`.
    fn keys(&self, more: &[u8]) -> Option<[Key; 2]> {
        let made: [u8; 2 * KEY] = cipher::derive(&self.chain, more, &[])?;
        let (one, other) = made.split_at(KEY);
        Some([one.try_into().ok()?, other.try_into().ok()?])
    }

    fn mixes(&mut self, shared: &Key) -> Option<()> {
        let [chain, key] = self.keys(shared)?;
        self.chain = chain;
        self.way = Some(Way::of(key));
        Some(())
    }

    /// What `mine` and `theirs` have in common goes into all that follows.
    fn agrees(&mut self, mine: &Pair, theirs: &Key) -> Option<()> {
        self.mixes(&mine.with(theirs)?)
    }

    /// The other end names its key, sealed, and has to hold the other half of it from here on.
    fn hears_who(&mut self, own: &Pair, sealed: &[u8]) -> Option<Key> {
        let by = self.opens(sealed)?.try_into().ok()?;
        self.agrees(own, &by)?;
        Some(by)
    }

    fn seals(&mut self, plain: &[u8]) -> Option<Vec<u8>> {
        let sealed = self.way.as_mut()?.seals(&self.hash, plain)?;
        self.heard(&sealed);
        Some(sealed)
    }

    fn opens(&mut self, sealed: &[u8]) -> Option<Vec<u8>> {
        let plain = self.way.as_mut()?.opens(&self.hash, sealed.to_vec())?;
        self.heard(sealed);
        Some(plain)
    }
}

/// A line that stands, as the end that was asked has it.
pub struct Line {
    pub says: Way,
    pub hears: Way,
    /// Both ends have the same, and no other line has it.
    pub name: Key,
}

/// The first message of a line, opened.
pub struct Asked {
    shake: Shake,
    once: Key,
    /// The key of who asks: it has shown that it holds its other half.
    pub by: Key,
    /// What it said with it. That may be a repetition of what was said before, so nothing is done for it.
    pub said: Vec<u8>,
}

impl Asked {
    /// `None`: `message` was not made for the key `own`, or not after `before`.
    #[must_use]
    pub fn of(own: &Pair, before: &[u8], message: &[u8]) -> Option<Self> {
        let mut shake = Shake::begun(before, &own.public);
        let (once, rest) = message.split_first_chunk::<KEY>()?;
        shake.heard(once);
        shake.agrees(own, once)?;
        let (by, said) = rest.split_at_checked(KEY + TAG)?;
        let by = shake.hears_who(own, by)?;
        let said = shake.opens(said)?;
        let once = *once;
        Some(Self {
            shake,
            once,
            by,
            said,
        })
    }

    /// The answer, and the line that stands with it. `None`: this system gives no random numbers.
    #[must_use]
    pub fn answered(self, say: &[u8]) -> Option<(Vec<u8>, Line)> {
        self.answered_with(&Pair::create()?, say)
    }

    fn answered_with(mut self, mine: &Pair, say: &[u8]) -> Option<(Vec<u8>, Line)> {
        self.shake.heard(&mine.public);
        self.shake.agrees(mine, &self.once)?;
        self.shake.agrees(mine, &self.by)?;
        let said = self.shake.seals(say)?;
        let [hears, says] = self.shake.keys(&[])?;
        let line = Line {
            says: Way::of(says),
            hears: Way::of(hears),
            name: self.shake.hash,
        };
        Some(([mine.public.as_slice(), &said].concat(), line))
    }
}

#[cfg(test)]
#[path = "noise_tests.rs"]
pub(super) mod tests;
