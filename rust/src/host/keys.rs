//! The menu key, picked out of what the person types before it reaches the child.
//!
//! ⌥Z arrives in one of three shapes, depending on the terminal and on whether
//! the child has turned on the kitty keyboard protocol: `ESC z` (Option as
//! Meta), `CSI 122 ; 3 u` (kitty, alt), or `Ω` (macOS Option producing a
//! character). Ctrl-] (0x1d) is the fallback that every terminal sends the same.

/// The shapes the menu key arrives in.
const MENU_KEYS: [&[u8]; 4] = [b"\x1d", b"\x1bz", b"\x1b[122;3u", "Ω".as_bytes()];

/// Where the first menu key is in `input`: the bytes before it go to the child.
#[must_use]
pub fn find_menu_key(input: &[u8]) -> Option<(usize, usize)> {
    (0..input.len()).find_map(|at| {
        MENU_KEYS.iter().find_map(|key| {
            input
                .get(at..)
                .is_some_and(|rest| rest.starts_with(key))
                .then_some((at, key.len()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_shape_of_the_menu_key() {
        assert_eq!(find_menu_key(b"ab\x1dcd"), Some((2, 1)));
        assert_eq!(find_menu_key(b"\x1bz"), Some((0, 2)));
        assert_eq!(find_menu_key(b"x\x1b[122;3u"), Some((1, 8)));
        assert_eq!(find_menu_key("Ω".as_bytes()), Some((0, 2)));
    }

    #[test]
    fn leaves_everything_else_to_the_child() {
        assert_eq!(find_menu_key(b"hello"), None);
        assert_eq!(
            find_menu_key(b"\x1b[A\x1b[122u"),
            None,
            "plain z in kitty encoding is typing"
        );
        assert_eq!(find_menu_key(b"\x1bx"), None);
    }
}
