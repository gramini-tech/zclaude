//! Numbers modulo 2^255 - 19, for what the library does not offer: a point of Curve25519 that is made
//! from a text, and the X25519 half of a key that signs. No step depends on what a number is.

/// Five pieces of 51 bits each.
#[derive(Clone, Copy)]
pub(super) struct Element([u64; 5]);

const PIECE: u64 = (1 << 51) - 1;
/// Four times the modulus, piece by piece: what is added before something is taken away.
const LOWEST: u64 = (PIECE - 18) << 2;
const OTHERS: u64 = PIECE << 2;
/// What makes a whole turn of the number worth: 2^255 is 19.
const TURN: u128 = 19;

const ONE: Element = Element::small(1);
/// The curve's own constant.
const A: u64 = 486_662;

/// Exponents, from the lowest byte: the modulus less 2, and half of the modulus less 1.
const INVERSE: [u8; 32] = with_ends(0xeb, 0x7f);
const SQUARE: [u8; 32] = with_ends(0xf6, 0x3f);

const fn with_ends(first: u8, last: u8) -> [u8; 32] {
    let mut all = [0xff; 32];
    all[0] = first;
    all[31] = last;
    all
}

impl Element {
    const fn small(value: u64) -> Self {
        Self([value, 0, 0, 0, 0])
    }

    /// The highest bit is left out, as RFC 7748 says.
    pub(super) fn from_bytes(bytes: &[u8; 32]) -> Self {
        let whole = bytes.iter().enumerate();
        let mut pieces = [0u64; 5];
        for (at, piece) in pieces.iter_mut().enumerate() {
            let from = at * 51;
            let bits = whole.clone().fold(0u128, |sum, (i, byte)| {
                let place = i * 8;
                let is_near = place + 8 > from && place < from + 51;
                if is_near {
                    sum | (u128::from(*byte) << (place + 8 - from))
                } else {
                    sum
                }
            });
            *piece = narrow(bits >> 8) & PIECE;
        }
        Self(pieces)
    }

    pub(super) fn to_bytes(self) -> [u8; 32] {
        let Self(pieces) = self.carried().carried();
        // One more than the modulus turns over, and only then is there something to take away.
        let over = pieces.iter().fold(19, |carry, piece| (piece + carry) >> 51);
        let mut carry = over * 19;
        let mut bits = 0u128;
        let mut held = 0;
        let mut out = Vec::with_capacity(32);
        for piece in pieces {
            let sum = piece + carry;
            carry = sum >> 51;
            bits |= u128::from(sum & PIECE) << held;
            held += 51;
            while held >= 8 {
                out.push(bits.to_le_bytes()[0]);
                bits >>= 8;
                held -= 8;
            }
        }
        out.push(bits.to_le_bytes()[0]);
        out.try_into().unwrap_or_default()
    }

    /// Each piece below 2^51, but for a little in the lowest.
    fn carried(self) -> Self {
        reduced(self.0.map(u128::from))
    }

    fn plus(self, other: Self) -> Self {
        let Self([a0, a1, a2, a3, a4]) = self;
        let Self([b0, b1, b2, b3, b4]) = other;
        Self([a0 + b0, a1 + b1, a2 + b2, a3 + b3, a4 + b4]).carried()
    }

    fn minus(self, other: Self) -> Self {
        let Self([a0, a1, a2, a3, a4]) = self;
        let Self([b0, b1, b2, b3, b4]) = other;
        Self([
            a0 + LOWEST - b0,
            a1 + OTHERS - b1,
            a2 + OTHERS - b2,
            a3 + OTHERS - b3,
            a4 + OTHERS - b4,
        ])
        .carried()
    }

    fn times(self, other: Self) -> Self {
        let [a0, a1, a2, a3, a4] = self.0.map(u128::from);
        let [b0, b1, b2, b3, b4] = other.0.map(u128::from);
        reduced([
            a0 * b0 + TURN * (a1 * b4 + a2 * b3 + a3 * b2 + a4 * b1),
            a0 * b1 + a1 * b0 + TURN * (a2 * b4 + a3 * b3 + a4 * b2),
            a0 * b2 + a1 * b1 + a2 * b0 + TURN * (a3 * b4 + a4 * b3),
            a0 * b3 + a1 * b2 + a2 * b1 + a3 * b0 + TURN * (a4 * b4),
            a0 * b4 + a1 * b3 + a2 * b2 + a3 * b1 + a4 * b0,
        ])
    }

    /// The exponents are known to everybody, so their bits may decide what is done.
    fn to_the(self, exponent: &[u8; 32]) -> Self {
        let bits = exponent.iter().rev();
        let bits = bits.flat_map(|byte| (0..8).rev().map(move |at| byte >> at & 1));
        bits.fold(ONE, |so_far, bit| {
            let twice = so_far.times(so_far);
            if bit == 1 { twice.times(self) } else { twice }
        })
    }

    fn over(self, other: Self) -> Self {
        self.times(other.to_the(&INVERSE))
    }
}

#[allow(clippy::cast_possible_truncation)] // what is above 64 bits was taken out, or is not wanted
const fn narrow(bits: u128) -> u64 {
    bits as u64
}

fn reduced(mut pieces: [u128; 5]) -> Element {
    let mut carry = 0;
    for piece in &mut pieces {
        *piece += carry;
        carry = *piece >> 51;
        *piece &= u128::from(PIECE);
    }
    let [first, second, third, fourth, fifth] = pieces;
    let first = first + TURN * carry;
    let second = second + (first >> 51);
    let first = first & u128::from(PIECE);
    Element([first, second, third, fourth, fifth].map(narrow))
}

/// A point of Curve25519 for the number `from`: the map Elligator 2 of RFC 9380, its first half.
pub(super) fn point_of(from: &[u8; 32]) -> [u8; 32] {
    let (from, curve) = (Element::from_bytes(from), Element::small(A));
    let zero = Element::small(0);
    let square = from.times(from);
    let below = ONE.plus(square.plus(square));
    let first = zero.minus(curve).over(below);
    // The curve's equation at `first`, and whether what it gives is a square: 1, or less 1.
    let height = first.times(first.times(first.plus(curve)).plus(ONE));
    let is_on = height.to_the(&SQUARE);
    let half = ONE.minus(is_on).times(Element::small(A / 2));
    is_on.times(first).minus(half).to_bytes()
}

/// The X25519 half of an Ed25519 public key: the same point, on the other form of the curve.
pub(super) fn agrees_as(signs: &[u8; 32]) -> [u8; 32] {
    let height = Element::from_bytes(signs);
    ONE.plus(height).over(ONE.minus(height)).to_bytes()
}

#[cfg(test)]
mod tests {
    use sha2::{Digest as _, Sha512};

    use super::*;
    use crate::model::cipher;

    #[test]
    fn a_key_that_signs_has_the_half_that_its_owner_agrees_with() {
        for seed in 0..50 {
            let seed = [seed; 32];
            let signs = cipher::ed25519_public(&seed).unwrap();
            let secret = Sha512::digest(seed)[..32].try_into().unwrap();
            let signs = signs[12..].try_into().unwrap();
            assert_eq!(Some(agrees_as(&signs)), cipher::x25519_public(&secret));
        }
    }

    #[test]
    fn a_number_that_is_not_the_smallest_is_written_as_the_smallest() {
        let of = |low: u8, rest: u8| {
            let mut bytes = [rest; 32];
            (bytes[0], bytes[31]) = (low, rest & 0x7f);
            Element::from_bytes(&bytes).to_bytes()
        };
        assert_eq!(of(0xed, 0xff), [0; 32], "the modulus");
        assert_eq!(of(0xff, 0xff)[..2], [18, 0], "18 more");
        assert_eq!(of(0xec, 0xff)[0], 0xec, "one less stays");
    }
}
