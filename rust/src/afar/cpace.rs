//! Two sides prove to each other that they know the same few digits, and neither learns them from the
//! other: [CPace](https://datatracker.ietf.org/doc/draft-irtf-cfrg-cpace/), suite
//! `CPACE-X25519-SHA512`, with each side's confirmation. Whoever poses as one of them has one guess.

use sha2::{Digest as _, Sha512};

use super::field;
use crate::model::cipher;

const SUITE: &[u8] = b"CPace255";
const KEY: &[u8] = b"CPace255_ISK";
const CONFIRMS: &[u8] = b"CPaceMac";
/// What SHA-512 takes in at once.
const BLOCK: usize = 128;

/// What both sides put in.
pub struct Given<'a> {
    pub digits: &'a [u8],
    /// Who they are, and what the digits are for.
    pub about: &'a [u8],
    /// This one line, which no other has in common with it.
    pub line: &'a [u8],
}

/// This side, before it has heard of the other.
pub struct Share {
    secret: [u8; 32],
    pub public: [u8; 32],
}

/// What each side shows the other at the end.
pub struct Proof {
    pub of_first: [u8; 64],
    pub of_second: [u8; 64],
}

/// `text`, with its length before it, seven bits in a byte.
#[allow(clippy::cast_possible_truncation)]
fn framed(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 2);
    let mut left = text.len();
    while left >= 128 {
        out.push((left & 0x7f) as u8 | 0x80);
        left >>= 7;
    }
    out.push(left as u8);
    out.extend_from_slice(text);
    out
}

fn joined(texts: &[&[u8]]) -> Vec<u8> {
    texts.iter().flat_map(|text| framed(text)).collect()
}

impl Given<'_> {
    /// The point that the digits choose, on which both sides build.
    fn point(&self) -> [u8; 32] {
        let before = framed(SUITE).len() + framed(self.digits).len() + 1;
        let empty = vec![0; BLOCK.saturating_sub(before)];
        let text = joined(&[SUITE, self.digits, &empty, self.about, self.line]);
        let hash = Sha512::digest(text);
        field::point_of(&first_of(&hash))
    }

    /// `None`: this system gives no random numbers.
    #[must_use]
    pub fn share(&self) -> Option<Share> {
        self.share_of(cipher::random().ok()?)
    }

    fn share_of(&self, secret: [u8; 32]) -> Option<Share> {
        let public = cipher::x25519_shared(&secret, &self.point())?;
        Some(Share { secret, public })
    }

    /// The key that both have once each has heard the other's share; `first` is that of whoever began.
    fn key(
        &self,
        mine: &Share,
        theirs: &[u8; 32],
        first: &[u8; 32],
        second: &[u8; 32],
    ) -> Option<[u8; 64]> {
        let shared = cipher::x25519_shared(&mine.secret, theirs)?;
        let text = joined(&[KEY, self.line, &shared, first, &[], second, &[]]);
        Some(Sha512::digest(text).into())
    }

    fn proof(&self, key: &[u8; 64], first: &[u8; 32], second: &[u8; 32]) -> Proof {
        let key = Sha512::digest([CONFIRMS, self.line, key].concat());
        let of = |share: &[u8; 32]| cipher::mac_512(&key, &joined(&[share, &[]]));
        Proof {
            of_first: of(first),
            of_second: of(second),
        }
    }

    /// What the two sides show, as the one that was asked works it out. `None`: `first` is no share.
    #[must_use]
    pub fn proven_to(&self, mine: &Share, first: &[u8; 32]) -> Option<Proof> {
        let key = self.key(mine, first, first, &mine.public)?;
        Some(self.proof(&key, first, &mine.public))
    }
}

fn first_of(hash: &[u8]) -> [u8; 32] {
    std::array::from_fn(|at| hash.get(at).copied().unwrap_or_default())
}

#[cfg(test)]
#[path = "cpace_tests.rs"]
mod tests;
