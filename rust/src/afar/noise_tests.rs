use serde_json::Value;

use super::*;

const VECTOR: &str = include_str!("../../goldens/line/noise.json");

pub(in crate::afar) fn bytes(text: &str) -> Vec<u8> {
    let at = |i| u8::from_str_radix(&text[i..i + 2], 16).unwrap();
    (0..text.len()).step_by(2).map(at).collect()
}

pub(in crate::afar) fn key(of: &Value, name: &str) -> Key {
    bytes(of[name].as_str().unwrap()).try_into().unwrap()
}

/// The end that begins, as the browser has it in `ui/packages/line`.
pub(in crate::afar) struct Begun {
    shake: Shake,
    own: Pair,
    once: Pair,
}

impl Begun {
    pub(in crate::afar) fn to(
        other: &Key,
        own: Pair,
        before: &[u8],
        say: &[u8],
    ) -> (Vec<u8>, Self) {
        Self::with(other, own, Pair::create().unwrap(), before, say)
    }

    fn with(other: &Key, own: Pair, once: Pair, before: &[u8], say: &[u8]) -> (Vec<u8>, Self) {
        let mut shake = Shake::begun(before, other);
        shake.heard(&once.public);
        shake.agrees(&once, other).unwrap();
        let by = shake.seals(&own.public).unwrap();
        shake.agrees(&own, other).unwrap();
        let said = shake.seals(say).unwrap();
        let message = [once.public.as_slice(), &by, &said].concat();
        (message, Self { shake, own, once })
    }

    pub(in crate::afar) fn answered(mut self, message: &[u8]) -> Option<(Vec<u8>, Line)> {
        let (theirs, said) = message.split_first_chunk::<KEY>()?;
        self.shake.heard(theirs);
        self.shake.agrees(&self.once, theirs)?;
        self.shake.agrees(&self.own, theirs)?;
        let said = self.shake.opens(said)?;
        let [says, hears] = self.shake.keys(&[])?;
        let (says, hears) = (Way::of(says), Way::of(hears));
        let name = self.shake.hash;
        Some((said, Line { says, hears, name }))
    }
}

/// Both ends of a new line.
pub(in crate::afar) fn both() -> (Line, Line) {
    let (one, other) = (Pair::create().unwrap(), Pair::create().unwrap());
    let (hello, begun) = Begun::to(&other.public, one, b"", b"");
    let (answer, theirs) = Asked::of(&other, b"", &hello)
        .unwrap()
        .answered(b"")
        .unwrap();
    (begun.answered(&answer).unwrap().1, theirs)
}

#[test]
fn a_line_is_the_published_one_byte_for_byte() {
    let of: Value = serde_json::from_str(VECTOR).unwrap();
    let pair = |name| Pair::of(key(&of, name)).unwrap();
    let said = |n: usize, what: &str| bytes(of["messages"][n][what].as_str().unwrap());
    let before = bytes(of["init_prologue"].as_str().unwrap());
    let own = pair("resp_static");
    assert_eq!(own.public, key(&of, "init_remote_static"));

    let (first, once) = (pair("init_static"), pair("init_ephemeral"));
    let (hello, begun) = Begun::with(
        &own.public,
        first.clone(),
        once,
        &before,
        &said(0, "payload"),
    );
    assert_eq!(hello, said(0, "ciphertext"));
    let asked = Asked::of(&own, &before, &hello).unwrap();
    assert_eq!(
        (asked.by, asked.said.clone()),
        (first.public, said(0, "payload"))
    );
    let (answer, mut theirs) = asked
        .answered_with(&pair("resp_ephemeral"), &said(1, "payload"))
        .unwrap();
    assert_eq!(answer, said(1, "ciphertext"));
    let (heard, mut mine) = begun.answered(&answer).unwrap();
    assert_eq!(heard, said(1, "payload"));
    assert_eq!(
        (mine.name, theirs.name),
        (key(&of, "handshake_hash"), mine.name)
    );
    for n in 2..6 {
        let (from, to) = if n % 2 == 0 {
            (&mut mine, &mut theirs)
        } else {
            (&mut theirs, &mut mine)
        };
        assert_eq!(
            from.says.seal(&said(n, "payload")).unwrap(),
            said(n, "ciphertext")
        );
        assert_eq!(
            to.hears.open(said(n, "ciphertext")).unwrap(),
            said(n, "payload")
        );
    }
}

#[test]
fn nobody_else_answers_and_nothing_is_changed_repeated_left_out_or_swapped() {
    let (own, other, browser) = (
        Pair::create().unwrap(),
        Pair::create().unwrap(),
        Pair::create().unwrap(),
    );
    let (hello, _) = Begun::to(&own.public, browser, b"here", b"");
    assert!(
        Asked::of(&other, b"here", &hello).is_none(),
        "made for another machine"
    );
    assert!(
        Asked::of(&own, b"there", &hello).is_none(),
        "carried to another place"
    );
    for at in 0..hello.len() {
        let mut changed = hello.clone();
        changed[at] ^= 1;
        assert!(Asked::of(&own, b"here", &changed).is_none(), "byte {at}");
        assert!(
            Asked::of(&own, b"here", &hello[..at]).is_none(),
            "cut at {at}"
        );
    }

    let said = |mine: &mut Line| [b"one", b"two"].map(|text| mine.says.seal(text).unwrap());
    let (mut mine, mut theirs) = both();
    let [one, two] = said(&mut mine);
    assert!(theirs.hears.open(two).is_none(), "left out");
    assert!(
        theirs.hears.open(one).is_none(),
        "and nothing goes on after it"
    );
    let (mut mine, mut theirs) = both();
    let [one, _] = said(&mut mine);
    assert_eq!(theirs.hears.open(one.clone()).unwrap(), b"one");
    assert!(theirs.hears.open(one).is_none(), "repeated");
    let (mut mine, _) = both();
    let [one, _] = said(&mut mine);
    assert!(mine.hears.open(one).is_none(), "sent back to who said it");
    assert!(mine.says.seal(&vec![0; ROOM + 1]).is_none(), "too long");
}
