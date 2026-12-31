//! The six digits that a machine which asks to be let in shows, and the one that it asks. Both make
//! them of their two keys and of a random number from each. The one that asks fixes its number before
//! it sees the other's, so whoever sits in between can try once, and is right once in a million times.

use sha2::{Digest, Sha256};

use super::keys::Public;

/// What the one that asks sends first: it holds it to its number.
#[must_use]
pub fn fixed(random: &[u8]) -> [u8; 32] {
    Sha256::digest(random).into()
}

/// One side: its key on the line, and its number.
#[derive(Debug, Clone, Copy)]
pub struct Side<'a> {
    pub key: &'a Public,
    pub random: &'a [u8],
}

#[must_use]
pub fn digits(fleet: &str, asks: Side<'_>, asked: Side<'_>) -> String {
    let mut hash = Sha256::new();
    for part in [
        b"cdeck-knock-v1",
        fleet.as_bytes(),
        asks.key.der(),
        asks.random,
        asked.key.der(),
        asked.random,
    ] {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    let hash = hash.finalize();
    let first = hash.iter().take(8);
    let number = first.fold(0_u64, |n, byte| n << 8 | u64::from(*byte)) % 1_000_000;
    format!("{:03} {:03}", number / 1_000, number % 1_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_show_the_same_and_nobody_in_between_does() {
        let (a, b, c) = (Public::of(b"a"), Public::of(b"b"), Public::of(b"c"));
        let side = |key, random| Side { key, random };
        let shown = |asks, asked| digits("fleet", asks, asked);
        let honest = shown(side(&a, b"1"), side(&b, b"2"));
        assert_eq!(honest, shown(side(&a, b"1"), side(&b, b"2")));
        assert_eq!(honest.len(), 7);
        for other in [
            shown(side(&c, b"1"), side(&b, b"2")),
            shown(side(&a, b"1"), side(&c, b"2")),
            shown(side(&a, b"3"), side(&b, b"2")),
            shown(side(&a, b"1"), side(&b, b"3")),
            digits("another", side(&a, b"1"), side(&b, b"2")),
        ] {
            assert_ne!(honest, other);
        }
    }
}
