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
#[must_use]
pub fn find(input: &[u8]) -> Option<Found> {
    (0..input.len()).find_map(|at| at_start(input.get(at..)?).map(|found| Found { at, ..found }))
}

/// How many bytes at the end of `input` may be the start of a key the host keeps: an
/// escape sequence without its last letter yet, or the first byte of a two-byte character.
/// They are held back from the child until the next read completes them or rules them out.
#[must_use]
pub fn partial(input: &[u8]) -> usize {
    for len in 1..=input.len().min(CSI_CAP) {
        let tail = input.get(input.len() - len..).unwrap_or_default();
        let rest = tail.get(1..).unwrap_or_default();
        let held = match tail.first() {
            Some(0x1b) => {
                // `ESC`, `ESC [`, or `ESC [ parameters` without the final letter.
                rest.is_empty()
                    || (rest.first() == Some(&b'[')
                        && rest
                            .get(1..)
                            .unwrap_or_default()
                            .iter()
                            .all(|b| b.is_ascii_digit() || *b == b';' || *b == b':'))
            }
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
            partial(b"\x1b[1234567890123456789012345678901234567890"),
            0,
            "too long to be a key: the child's"
        );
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
