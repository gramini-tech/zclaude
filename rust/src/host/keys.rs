//! The menu key, picked out of what the person types before it reaches the child.
//!
//! The menu key is Ctrl-] or Alt-Z. Each arrives in more than one shape, depending
//! on the terminal and on whether the child has turned on the kitty keyboard
//! protocol (Claude Code does, in kitty, Ghostty, `WezTerm` and recent `iTerm2`):
//!
//! - Ctrl-]: the byte 0x1d, or `CSI 93 ; 5 u` (with an event type, `CSI 93 ; 5 : 1 u`);
//! - Alt-Z: `ESC z` (Option as Meta), `CSI 122 ; 3 u` (with or without an event type),
//!   or `Ω` (macOS Option producing a character).
//!
//! A recognised menu key is never passed on to the child. A key release (`:3`) of
//! one is consumed without opening anything, since the child never saw its press.

/// What the menu key's shape came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    /// Where it starts: the bytes before go to the child.
    pub at: usize,
    pub len: usize,
    /// A key release: consumed, and nothing opens.
    pub release: bool,
}

/// The shapes that are the same bytes every time.
const PLAIN: [&[u8]; 3] = [b"\x1d", b"\x1bz", "Ω".as_bytes()];

/// The Ctrl and Alt bits of a CSI-u modifier field (the field is 1 plus the bits).
const ALT: u32 = 2;
const CTRL: u32 = 4;
/// Caps lock and num lock ride along in the modifier field and change nothing here.
const LOCKS: u32 = 64 | 128;

/// `CSI code[:alt] ; mods[:event] [; text] u` at the start of `rest`: (length, code, modifier bits, event).
fn csi_u(rest: &[u8]) -> Option<(usize, u32, u32, u32)> {
    let body = rest.strip_prefix(b"\x1b[")?;
    let end = body.iter().position(|b| *b == b'u')?;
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

/// Where the first menu key is in `input`.
#[must_use]
pub fn find_menu_key(input: &[u8]) -> Option<Found> {
    (0..input.len()).find_map(|at| {
        let rest = input.get(at..)?;
        if let Some(key) = PLAIN.iter().find(|key| rest.starts_with(key)) {
            return Some(Found {
                at,
                len: key.len(),
                release: false,
            });
        }
        let (len, code, bits, event) = csi_u(rest)?;
        let menu = matches!((code, bits), (93, CTRL) | (122, ALT));
        menu.then_some(Found {
            at,
            len,
            release: event == 3,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(input: &[u8]) -> Option<(usize, usize, bool)> {
        find_menu_key(input).map(|f| (f.at, f.len, f.release))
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
