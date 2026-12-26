//! The two keys the host keeps for itself, picked out of what the person types
//! before it reaches the child: the menu key (Ctrl-] or Alt-Z) and the suspend
//! key (Ctrl-Z). Each arrives in more than one shape, depending on the terminal
//! and on whether the child has turned on the kitty keyboard protocol (Claude
//! Code does, in kitty, Ghostty, `WezTerm` and recent `iTerm2`):
//!
//! - Ctrl-]: the byte 0x1d, or `CSI 93 ; 5 u` (with an event type, `CSI 93 ; 5 : 1 u`);
//! - Alt-Z: `ESC z` (Option as Meta), `CSI 122 ; 3 u` (with or without an event type),
//!   or `Ω` (macOS Option producing a character);
//! - Ctrl-Z: the byte 0x1a, or `CSI 122 ; 5 u` (with an event type). The child runs in a
//!   session of its own, so a stop of its own would be discarded by the kernel; the host
//!   stops it and itself instead.
//!
//! A recognised key is never passed on to the child. A key release (`:3`) of one is
//! consumed without acting, since the child never saw its press.

/// Which key was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Menu,
    Suspend,
}

/// What a key's shape came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub key: Key,
    /// Where it starts: the bytes before go to the child.
    pub at: usize,
    pub len: usize,
    /// A key release: consumed, and nothing happens.
    pub release: bool,
}

/// The shapes that are the same bytes every time.
const MENU_PLAIN: [&[u8]; 3] = [b"\x1d", b"\x1bz", "Ω".as_bytes()];
const SUSPEND_PLAIN: [&[u8]; 1] = [b"\x1a"];

/// The Ctrl and Alt bits of a CSI-u modifier field (the field is 1 plus the bits).
const ALT: u32 = 2;
const CTRL: u32 = 4;
/// Caps lock and num lock ride along in the modifier field and change nothing here.
const LOCKS: u32 = 64 | 128;

/// The longest `CSI ... u` sequence the host looks at (a longer one is the child's).
const CSI_CAP: usize = 32;

/// `CSI code[:alt] ; mods[:event] [; text] u` at the start of `rest`: (length, code, modifier bits, event).
fn csi_u(rest: &[u8]) -> Option<(usize, u32, u32, u32)> {
    let body = rest.strip_prefix(b"\x1b[")?;
    let end = body.iter().take(CSI_CAP).position(|b| *b == b'u')?;
    let params = std::str::from_utf8(body.get(..end)?).ok()?;
    if !params
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b';' || b == b':')
    {
        return None;
    }
    let mut fields = params.split(';');
    let code = fields.next()?.split(':').next()?.parse().ok()?;
    let mut modifier = fields.next().unwrap_or("1").split(':');
    let bits: u32 = modifier
        .next()
        .filter(|m| !m.is_empty())
        .map_or(Some(1), |m| m.parse().ok())?;
    let event: u32 = modifier.next().map_or(Some(1), |e| e.parse().ok())?;
    Some((end + 3, code, bits.checked_sub(1)? & !LOCKS, event))
}

/// The key at the start of `rest`, if one starts there.
fn at_start(rest: &[u8]) -> Option<Found> {
    let plain = |key: Key, shapes: &[&[u8]]| {
        shapes
            .iter()
            .find(|shape| rest.starts_with(shape))
            .map(|shape| Found {
                key,
                at: 0,
                len: shape.len(),
                release: false,
            })
    };
    if let Some(found) = plain(Key::Menu, &MENU_PLAIN) {
        return Some(found);
    }
    if let Some(found) = plain(Key::Suspend, &SUSPEND_PLAIN) {
        return Some(found);
    }
    let (len, code, bits, event) = csi_u(rest)?;
    let key = match (code, bits) {
        (93, CTRL) | (122, ALT) => Key::Menu,
        (122, CTRL) => Key::Suspend,
        _ => return None,
    };
    Some(Found {
        key,
        at: 0,
        len,
        release: event == 3,
    })
}

/// Where the first key (of either kind) is in `input`.
#[cfg(test)]
#[must_use]
pub fn find(input: &[u8]) -> Option<Found> {
    (0..input.len()).find_map(|at| at_start(input.get(at..)?).map(|found| Found { at, ..found }))
}

/// What the person typed, cut into the parts the host treats differently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// Typing: for the child, or for the menu's lines when the menu is open.
    Text(Vec<u8>),
    /// One whole escape sequence that is not a key of the host's (an arrow, Home, a mouse
    /// report): for the child, and never read as a menu line when the menu is open.
    Sequence(Vec<u8>),
    /// Pasted text, markers included (bracketed paste): for the child, never scanned for
    /// keys and never read as a menu line.
    Paste(Vec<u8>),
    /// A key the host keeps.
    Key(Found),
}

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

/// How many bytes of `rest` open a whole `CSI ... final` or `SS3 final` sequence, if one is there.
fn sequence_len(rest: &[u8]) -> Option<usize> {
    if rest.first() != Some(&0x1b) {
        return None;
    }
    match rest.get(1) {
        Some(b'[') => {
            for (at, byte) in rest.iter().enumerate().skip(2).take(CSI_CAP * 2) {
                match byte {
                    // Parameters and intermediates.
                    0x20..=0x3f => {}
                    0x40..=0x7e => return Some(at + 1),
                    _ => return None,
                }
            }
            None
        }
        Some(b'O') => rest
            .get(2)
            .filter(|byte| (0x40..=0x7e).contains(*byte))
            .map(|_| 3),
        _ => None,
    }
}

/// The longest suffix of `data` that is a proper prefix of `marker`.
fn marker_prefix(data: &[u8], marker: &[u8]) -> usize {
    (1..marker.len())
        .rev()
        .find(|len| data.ends_with(marker.get(..*len).unwrap_or_default()))
        .unwrap_or(0)
}

/// Cut what was typed into pieces, in order. `paste` carries whether a bracketed paste is
/// open from one read to the next. The returned tail is what may be the start of a key or a
/// sequence whose end has not arrived: it is held from the child until the next read, or for
/// a moment, and then it is the child's.
#[must_use]
pub fn scan(data: &[u8], paste: &mut bool) -> (Vec<Piece>, Vec<u8>) {
    let mut pieces = Vec::new();
    let mut run = 0;
    let mut at = 0;
    macro_rules! text_up_to {
        ($end:expr) => {
            if run < $end {
                pieces.push(Piece::Text(
                    data.get(run..$end).unwrap_or_default().to_vec(),
                ));
            }
        };
    }
    while at < data.len() {
        let rest = data.get(at..).unwrap_or_default();
        if *paste {
            if let Some(end) = rest.windows(PASTE_END.len()).position(|w| w == PASTE_END) {
                let stop = at + end + PASTE_END.len();
                pieces.push(Piece::Paste(
                    data.get(at..stop).unwrap_or_default().to_vec(),
                ));
                *paste = false;
                at = stop;
                run = at;
                continue;
            }
            let held = marker_prefix(rest, PASTE_END);
            let stop = data.len() - held;
            if at < stop {
                pieces.push(Piece::Paste(
                    data.get(at..stop).unwrap_or_default().to_vec(),
                ));
            }
            return (pieces, data.get(stop..).unwrap_or_default().to_vec());
        }
        if rest.starts_with(PASTE_START) {
            text_up_to!(at);
            pieces.push(Piece::Paste(PASTE_START.to_vec()));
            *paste = true;
            at += PASTE_START.len();
            run = at;
            continue;
        }
        if let Some(found) = at_start(rest) {
            text_up_to!(at);
            pieces.push(Piece::Key(Found { at, ..found }));
            at += found.len;
            run = at;
            continue;
        }
        if let Some(len) = sequence_len(rest) {
            text_up_to!(at);
            pieces.push(Piece::Sequence(
                rest.get(..len).unwrap_or_default().to_vec(),
            ));
            at += len;
            run = at;
            continue;
        }
        at += 1;
    }
    let held = partial(data.get(run..).unwrap_or_default());
    text_up_to!(data.len() - held);
    (
        pieces,
        data.get(data.len() - held..).unwrap_or_default().to_vec(),
    )
}

/// How many bytes at the end of `input` may be the start of a key or a whole sequence the
/// host is waiting to see the end of: an escape (on its own, or `ESC [` and parameters
/// without the final byte yet, or `ESC O`), or the first byte of the macOS Option-Z
/// character. They are held back from the child until the next read completes or rules
/// them out.
#[must_use]
pub fn partial(input: &[u8]) -> usize {
    for len in 1..=input.len().min(CSI_CAP * 2) {
        let tail = input.get(input.len() - len..).unwrap_or_default();
        let rest = tail.get(1..).unwrap_or_default();
        let held = match tail.first() {
            Some(0x1b) => match rest.first() {
                None => true,
                Some(b'[') => rest
                    .get(1..)
                    .unwrap_or_default()
                    .iter()
                    .all(|b| (0x20..=0x3f).contains(b)),
                Some(b'O') => rest.len() == 1,
                _ => false,
            },
            Some(0xce) => rest.is_empty(),
            _ => false,
        };
        if held {
            return len;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(input: &[u8]) -> Option<(usize, usize, bool)> {
        find(input)
            .filter(|f| f.key == Key::Menu)
            .map(|f| (f.at, f.len, f.release))
    }

    fn suspend(input: &[u8]) -> Option<(usize, usize, bool)> {
        find(input)
            .filter(|f| f.key == Key::Suspend)
            .map(|f| (f.at, f.len, f.release))
    }

    #[test]
    fn finds_every_shape_of_the_menu_key() {
        assert_eq!(found(b"ab\x1dcd"), Some((2, 1, false)));
        assert_eq!(found(b"\x1bz"), Some((0, 2, false)));
        assert_eq!(found("Ω".as_bytes()), Some((0, 2, false)));
        assert_eq!(found(b"x\x1b[122;3u"), Some((1, 8, false)));
    }

    #[test]
    fn finds_the_kitty_forms_of_ctrl_close_bracket_and_alt_z() {
        assert_eq!(found(b"\x1b[93;5u"), Some((0, 7, false)), "Ctrl-]");
        assert_eq!(found(b"\x1b[93;5:1u"), Some((0, 9, false)), "press");
        assert_eq!(found(b"\x1b[93;5:2u"), Some((0, 9, false)), "repeat");
        assert_eq!(
            found(b"a\x1b[122;3:1uz"),
            Some((1, 10, false)),
            "Alt-Z with an event type"
        );
        assert_eq!(
            found(b"\x1b[93:93;5u"),
            Some((0, 10, false)),
            "with the alternate-key field"
        );
        assert_eq!(found(b"\x1b[93;69u"), Some((0, 8, false)), "caps lock held");
        assert_eq!(
            found(b"\x1b[122;131u"),
            Some((0, 10, false)),
            "alt with num lock held"
        );
    }

    #[test]
    fn a_release_is_consumed_and_opens_nothing() {
        assert_eq!(found(b"\x1b[93;5:3u"), Some((0, 9, true)));
        assert_eq!(found(b"\x1b[122;3:3u"), Some((0, 10, true)));
    }

    #[test]
    fn the_suspend_key_in_each_of_its_shapes() {
        assert_eq!(suspend(b"hi\x1athere"), Some((2, 1, false)));
        assert_eq!(
            suspend(b"\x1b[122;5u"),
            Some((0, 8, false)),
            "Ctrl-Z, kitty"
        );
        assert_eq!(suspend(b"\x1b[122;5:1u"), Some((0, 10, false)), "its press");
        assert_eq!(
            suspend(b"\x1b[122;5:2u"),
            Some((0, 10, false)),
            "its repeat"
        );
        assert_eq!(
            suspend(b"\x1b[122;133u"),
            Some((0, 10, false)),
            "num lock held"
        );
        assert_eq!(
            suspend(b"\x1b[122;5:3u"),
            Some((0, 10, true)),
            "its release is swallowed"
        );
        assert_eq!(suspend(b"\x1b[122;3u"), None, "Alt-Z is the menu key");
        assert_eq!(suspend(b"\x1b[122;7u"), None, "Ctrl-Alt-Z");
        assert_eq!(
            suspend(b"\x1b[26;5u"),
            None,
            "Ctrl-Z is the letter's code, 122"
        );
    }

    #[test]
    fn either_key_is_found_whichever_comes_first() {
        let first = find(b"ab\x1a\x1d").unwrap();
        assert_eq!((first.key, first.at, first.len), (Key::Suspend, 2, 1));
        let first = find(b"\x1b[93;5u\x1a").unwrap();
        assert_eq!((first.key, first.at, first.len), (Key::Menu, 0, 7));
        assert_eq!(find(b"\x1b[122u"), None);
    }

    #[test]
    fn a_tail_that_may_start_a_key_is_held_until_the_next_read() {
        assert_eq!(partial(b"try\x1b[93;5"), 6);
        assert_eq!(partial(b"try\x1b["), 2);
        assert_eq!(
            partial(b"\x1b"),
            1,
            "an escape on its own may be followed by [ ..."
        );
        assert_eq!(partial(b"try"), 0);
        assert_eq!(partial(b"\x1b[A"), 0, "complete: an arrow key");
        assert_eq!(partial(b"\x1b[93;5u"), 0, "complete");
        assert_eq!(partial(b"\xce"), 1, "the first byte of a character");
        assert_eq!(partial(b"\xce\xa9"), 0, "the whole character");
        assert_eq!(
            partial(&[b"\x1b[".as_slice(), &[b'1'; 80]].concat()),
            0,
            "too long to be a key: the child's"
        );
        assert_eq!(partial(b"x\x1bO"), 2, "SS3 without its letter");
    }

    #[test]
    fn leaves_everything_else_to_the_child() {
        assert_eq!(found(b"hello"), None);
        assert_eq!(
            found(b"\x1b[A\x1b[122u"),
            None,
            "plain z in kitty encoding is typing"
        );
        assert_eq!(found(b"\x1bx"), None);
        assert_eq!(found(b"\x1b[93u"), None, "a plain ] is typing");
        assert_eq!(found(b"\x1b[93;3u"), None, "Alt-] is not the menu");
        assert_eq!(
            found(b"\x1b[122;5u"),
            None,
            "Ctrl-Z is the job-control key, not the menu"
        );
        assert_eq!(found(b"\x1b[122;6u"), None, "Ctrl-Shift-Z");
        assert_eq!(found(b"\x1b[93;5"), None, "an unfinished sequence");
        assert_eq!(found(b"\x1b[97;5u"), None, "Ctrl-A");
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;

    fn pieces(data: &[u8]) -> (Vec<Piece>, Vec<u8>) {
        scan(data, &mut false)
    }

    fn text(bytes: &[u8]) -> Piece {
        Piece::Text(bytes.to_vec())
    }

    /// Text pasted into the child is never scanned for keys: a pasted `5 kΩ`, `ESC z`, 0x1d or
    /// 0x1a is the paste's, not the menu's or the suspend key's (the terminal brackets a paste
    /// when the child has asked for it). Typed, the same bytes are keys.
    #[test]
    fn pasted_text_with_an_omega_is_not_the_menu_key() {
        let pasted = [
            b"\x1b[200~".as_slice(),
            "a 5 kΩ resistor".as_bytes(),
            b"\x1bz\x1d\x1a",
            b"\x1b[201~",
        ]
        .concat();
        let mut paste = false;
        let (got, held) = scan(&pasted, &mut paste);
        assert!(held.is_empty() && !paste);
        assert!(
            got.iter().all(|p| matches!(p, Piece::Paste(_))),
            "no key inside a paste: {got:?}"
        );
        let typed = pieces("a 5 kΩ resistor".as_bytes()).0;
        assert!(
            typed
                .iter()
                .any(|p| matches!(p, Piece::Key(f) if f.key == Key::Menu)),
            "typed, the Option-Z character is the menu key: {typed:?}"
        );
    }

    /// A paste that spans reads stays unscanned across them, and its end marker may be split.
    #[test]
    fn a_paste_spanning_reads_stays_unscanned() {
        let mut paste = false;
        let (first, held) = scan(b"x\x1b[200~ab\x1d", &mut paste);
        assert!(paste && held.is_empty());
        assert_eq!(
            first,
            vec![
                text(b"x"),
                Piece::Paste(b"\x1b[200~".to_vec()),
                Piece::Paste(b"ab\x1d".to_vec())
            ]
        );
        let (second, held) = scan(b"\x1a\x1b[20", &mut paste);
        assert!(paste, "the end marker is not complete");
        assert_eq!(held, b"\x1b[20".to_vec(), "its start waits");
        assert_eq!(second, vec![Piece::Paste(b"\x1a".to_vec())]);
        let (third, held) = scan(&[held.as_slice(), b"1~z\x1d"].concat(), &mut paste);
        assert!(!paste && held.is_empty());
        assert_eq!(third[0], Piece::Paste(b"\x1b[201~".to_vec()));
        assert!(
            matches!(&third[2], Piece::Key(f) if f.key == Key::Menu),
            "{third:?}"
        );
    }

    /// An arrow, Home, a mouse report: one whole sequence, never typing.
    #[test]
    fn an_escape_sequence_is_one_piece() {
        for sequence in [
            b"\x1b[A".as_slice(),
            b"\x1b[1;5C",
            b"\x1b[3~",
            b"\x1bOH",
            b"\x1b[<64;10;5M",
            b"\x1b[?62;c",
        ] {
            assert_eq!(
                pieces(&[b"a".as_slice(), sequence, b"b"].concat()).0,
                vec![text(b"a"), Piece::Sequence(sequence.to_vec()), text(b"b")],
                "{sequence:?}"
            );
        }
    }

    #[test]
    fn keys_in_a_row_are_each_found_with_the_typing_between() {
        let (got, held) = pieces(b"qx\x1d\x1a\x1b[93;5u\x1b[A");
        assert_eq!(held, Vec::<u8>::new());
        let kinds: Vec<&str> = got
            .iter()
            .map(|p| match p {
                Piece::Text(_) => "text",
                Piece::Key(f) if f.key == Key::Menu => "menu",
                Piece::Key(_) => "suspend",
                Piece::Sequence(_) => "sequence",
                Piece::Paste(_) => "paste",
            })
            .collect();
        assert_eq!(kinds, ["text", "menu", "suspend", "menu", "sequence"]);
    }

    #[test]
    fn what_may_be_a_key_is_held_back() {
        assert_eq!(pieces(b"ab\x1b"), (vec![text(b"ab")], b"\x1b".to_vec()));
        assert_eq!(pieces(b"\x1b[93;5"), (vec![], b"\x1b[93;5".to_vec()));
        assert_eq!(pieces(b"x\xce"), (vec![text(b"x")], b"\xce".to_vec()));
    }

    /// Every input of up to five of the bytes that mean something here, with a paste open or not:
    /// what comes out is what was typed, in order, with nothing lost and nothing added.
    #[test]
    fn nothing_typed_is_lost_whatever_it_is() {
        const MEANT: [u8; 9] = *b"\x1b[O;u~2\x1dz";
        for len in 0..=5u32 {
            for nth in 0..MEANT.len().pow(len) {
                let digit = |at| MEANT[nth / MEANT.len().pow(at) % MEANT.len()];
                let typed: Vec<u8> = (0..len).map(digit).collect();
                for open in [false, true] {
                    let (pieces, held) = scan(&typed, &mut open.clone());
                    let mut out = Vec::new();
                    for piece in &pieces {
                        match piece {
                            Piece::Text(b) | Piece::Sequence(b) | Piece::Paste(b) => out.extend(b),
                            Piece::Key(f) => out.extend(&typed[f.at..f.at + f.len]),
                        }
                    }
                    out.extend(held);
                    assert_eq!(out, typed, "open: {open}");
                }
            }
        }
    }
}

/// What holds for every input (`sh scripts/proofs.sh`).
#[cfg(kani)]
mod proofs {
    use super::{partial, sequence_len};

    /// Whatever arrives on the keyboard, a sequence never reaches past what was read and always
    /// takes something (or the reader would stand still).
    #[kani::proof]
    #[kani::unwind(12)]
    fn a_sequence_lies_within_what_was_typed() {
        let bytes: [u8; 10] = kani::any();
        let len: usize = kani::any_where(|len| *len <= bytes.len());
        if let Some(taken) = sequence_len(&bytes[..len]) {
            assert!(taken > 0 && taken <= len);
        }
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn what_is_held_back_was_typed() {
        let bytes: [u8; 6] = kani::any();
        let len: usize = kani::any_where(|len| *len <= bytes.len());
        assert!(partial(&bytes[..len]) <= len);
    }
}
