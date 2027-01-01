use serde_json::Value;

use super::*;
use crate::afar::noise::tests::{bytes, key};

const VECTOR: &str = include_str!("../../goldens/line/cpace.json");

impl Given<'_> {
    /// What the two sides show, as the one that asked works it out.
    pub(in crate::afar) fn proven_by(&self, mine: &Share, second: &[u8; 32]) -> Option<Proof> {
        let key = self.key(mine, second, &mine.public, second)?;
        Some(self.proof(&key, &mine.public, second))
    }
}

#[test]
fn the_digits_choose_the_published_point_and_give_the_published_key() {
    let of: Value = serde_json::from_str(VECTOR).unwrap();
    let text = |name: &str| bytes(of[name].as_str().unwrap());
    let (digits, about, line) = (text("PRS"), text("CI"), text("sid"));
    let given = Given {
        digits: &digits,
        about: &about,
        line: &line,
    };
    assert_eq!(given.point(), key(&of, "g"));
    let [one, other] = ["ya", "yb"].map(|name| given.share_of(key(&of, name)).unwrap());
    assert_eq!((one.public, other.public), (key(&of, "Ya"), key(&of, "Yb")));
    for (mine, theirs) in [(&one, &other), (&other, &one)] {
        let shared = cipher::x25519_shared(&mine.secret, &theirs.public).unwrap();
        assert_eq!(shared, key(&of, "K"));
    }
    let said = joined(&[
        KEY,
        &line,
        &key(&of, "K"),
        &one.public,
        b"ADa",
        &other.public,
        b"ADb",
    ]);
    assert_eq!(Sha512::digest(said).to_vec(), text("ISK_IR"));
}

#[test]
fn a_share_that_everybody_has_in_common_is_refused() {
    let of: Value = serde_json::from_str(VECTOR).unwrap();
    let secret = key(&of["low"], "s");
    for pair in of["low"]["points"].as_array().unwrap() {
        let [point, gives] = [0, 1].map(|at| bytes(pair[at].as_str().unwrap()).try_into().unwrap());
        let shared = cipher::x25519_shared(&secret, &point);
        assert_eq!(shared, (gives != [0; 32]).then_some(gives));
    }
}

#[test]
fn only_the_same_digits_on_the_same_line_prove_anything() {
    let given = |digits, about, line| Given {
        digits,
        about,
        line,
    };
    let asks = given(
        b"123456".as_slice(),
        b"step 7".as_slice(),
        b"one line".as_slice(),
    );
    let first = asks.share().unwrap();
    let agrees = |other: &Given<'_>| {
        let second = other.share().unwrap();
        let theirs = other.proven_to(&second, &first.public).unwrap();
        let mine = asks.proven_by(&first, &second.public).unwrap();
        (
            theirs.of_first == mine.of_first,
            theirs.of_second == mine.of_second,
        )
    };
    assert_eq!(
        agrees(&given(b"123456", b"step 7", b"one line")),
        (true, true)
    );
    assert_eq!(
        agrees(&given(b"123457", b"step 7", b"one line")),
        (false, false)
    );
    assert_eq!(
        agrees(&given(b"123456", b"step 8", b"one line")),
        (false, false)
    );
    assert_eq!(
        agrees(&given(b"123456", b"step 7", b"another")),
        (false, false)
    );
}
