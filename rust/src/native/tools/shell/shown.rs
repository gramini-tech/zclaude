//! What is shown of a command's output: its start says what ran, its end how it went.

use crate::session::ids::PileId;
use crate::session::pile::Piles;

const HEAD: usize = 2 * 1024;
const TAIL: usize = 6 * 1024;
/// Output no longer than this is shown whole.
pub const WHOLE: u64 = (HEAD + TAIL) as u64;

/// The start and the end of a pile, whole lines, with how much is left out between them.
pub(super) fn excerpt(piles: &Piles, pile: &PileId, len: u64) -> String {
    stretch(piles, pile, 0..len)
}

/// The same of a part of a pile, in bytes.
pub(super) fn stretch(piles: &Piles, pile: &PileId, part: std::ops::Range<u64>) -> String {
    let len = part.end.saturating_sub(part.start);
    let text = |from: u64, max: usize| {
        let bytes = piles.read(pile, part.start + from, max).unwrap_or_default();
        crate::model::logger::redact_shown(&clean(&String::from_utf8_lossy(&bytes)))
    };
    if len <= WHOLE {
        return text(0, usize::try_from(len).unwrap_or(HEAD + TAIL));
    }
    let head = text(0, HEAD);
    let tail = text(len - TAIL as u64, TAIL);
    let head = head
        .rfind('\n')
        .map_or(head.as_str(), |n| head.get(..=n).unwrap_or(&head));
    let tail = tail
        .find('\n')
        .map_or(tail.as_str(), |n| tail.get(n + 1..).unwrap_or(&tail));
    let head = head
        .get(..head.floor_char_boundary(HEAD))
        .unwrap_or_default()
        .trim_end_matches('\n');
    let left = len.saturating_sub((head.len() + tail.len()) as u64);
    format!("{head}\n[{left} bytes left out; all of it is #{pile}]\n{tail}")
}

/// Output as a reader sees it: without colour codes, and of a line that was redrawn (a progress
/// bar) only its last state.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut line = 0;
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // CSI: up to its final letter.
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                // OSC: up to BEL or ESC \.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' if chars.peek().is_some_and(|c| *c != '\n') => out.truncate(line),
            '\r' => {}
            '\n' => {
                out.push('\n');
                line = out.len();
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_shown_as_a_person_would_see_it() {
        assert_eq!(clean("\u{1b}[31mred\u{1b}[0m\r\n"), "red\n");
        assert_eq!(clean("10%\r50%\r100%\ndone"), "100%\ndone");
        assert_eq!(clean("a\u{1b}]8;;http://x\u{7}b\u{1b}]8;;\u{1b}\\c"), "abc");
    }
}
