//! What is shown of a command's output: its start says what ran, its end how it went.

use std::io;

use crate::session::block::Block;
use crate::session::ids::PileId;
use crate::session::pile::Piles;

const HEAD: usize = 2 * 1024;
const TAIL: usize = 5 * 1024;
/// What is told of the part between them: its first lines that name a fault.
const FAULTS: usize = 1024;
/// So much of that part is looked through, and so much of a line is shown.
const LOOKED: usize = 4 * 1024 * 1024;
const LINE: usize = 240;
/// Output no longer than this is shown whole.
pub const WHOLE: u64 = (HEAD + FAULTS + TAIL) as u64;

/// The start and the end of a pile, whole lines, with how much is left out between them and which
/// faults are named there: the first one is often the cause of the last.
pub(super) fn excerpt(piles: &Piles, pile: &PileId, len: u64) -> String {
    stretch(piles, pile, 0..len)
}

/// The same of a part of a pile, in bytes.
pub(super) fn stretch(piles: &Piles, pile: &PileId, part: std::ops::Range<u64>) -> String {
    let len = part.end.saturating_sub(part.start);
    let text = |from: u64, max: usize| {
        let bytes = piles.read(pile, part.start + from, max).unwrap_or_default();
        as_read(&String::from_utf8_lossy(&bytes))
    };
    if len <= WHOLE {
        return text(0, usize::try_from(len).unwrap_or(HEAD));
    }
    let (head, tail) = (text(0, HEAD), text(len - TAIL as u64, TAIL));
    let head = head.rsplit_once('\n').map_or(&*head, |(whole, _)| whole);
    let head = head
        .get(..head.floor_char_boundary(HEAD))
        .unwrap_or_default()
        .trim_end_matches('\n');
    let tail = tail.split_once('\n').map_or(&*tail, |(_, whole)| whole);
    let left = len.saturating_sub((head.len() + tail.len()) as u64);
    let middle = usize::try_from(len).map_or(LOOKED, |len| len - HEAD - TAIL);
    let faults = faults(&text(HEAD as u64, middle.min(LOOKED)));
    let named = if faults.is_empty() { "" } else { ". In it" };
    format!("{head}\n[{left} bytes left out; all of it is #{pile}{named}]\n{faults}{tail}")
}

/// What a program drew as it is read by others: clean, and its secrets masked.
#[must_use]
pub fn as_read(drawn: &str) -> String {
    crate::model::logger::redact_shown(&clean(drawn))
}

/// The output of a command that ran elsewhere and ended with `exit`, kept and shown as one of our own.
pub fn kept_output(piles: &Piles, output: &str, exit: i32) -> io::Result<Vec<Block>> {
    let pile = piles.keep(output.as_bytes())?;
    let len = output.len() as u64;
    let text = Block::Code {
        text: excerpt(piles, &pile, len),
        lang: None,
        at: None,
    };
    let output = Block::Output {
        pile,
        from: 0,
        len,
        exit: Some(exit),
    };
    Ok(vec![text, output])
}

/// The first lines of a text that name a fault, each once.
fn faults(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines().map(str::trim).filter(|line| names_fault(line)) {
        let line = line.get(..line.floor_char_boundary(LINE)).unwrap_or(line);
        if out.len() + line.len() >= FAULTS {
            break;
        }
        if !out.lines().any(|had| had == line) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn names_fault(line: &str) -> bool {
    let line = line.to_lowercase();
    let is_named = ["error", "fail", "panicked", "exception", "fatal"]
        .iter()
        .any(|word| line.contains(word));
    let is_none = ["0 error", "0 fail", "no error", "no fail", "without error"];
    is_named && !is_none.iter().any(|word| line.contains(word))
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
    fn a_fault_in_the_part_that_is_left_out_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let piles = Piles::of(dir.path());
        let fill = "a line that says that all is well\n".repeat(400);
        let fault = "test a::b ... FAILED\n";
        let output = format!("begin\n{fill}{fault}{fault}0 errors so far\n{fill}the end\n");
        let pile = piles.keep(output.as_bytes()).unwrap();
        let shown = excerpt(&piles, &pile, output.len() as u64);
        let middle = format!("all of it is #{pile}. In it]\ntest a::b ... FAILED\na line");
        assert!(shown.contains(&middle), "{shown}");
        assert!(shown.starts_with("begin") && shown.ends_with("the end\n"));
        assert!(shown.len() < 8 * 1024 + 200 && !shown.contains("0 errors"));
    }

    #[test]
    fn output_is_shown_as_a_person_would_see_it() {
        assert_eq!(clean("\u{1b}[31mred\u{1b}[0m\r\n"), "red\n");
        assert_eq!(clean("10%\r50%\r100%\ndone"), "100%\ndone");
        assert_eq!(clean("a\u{1b}]8;;http://x\u{7}b\u{1b}]8;;\u{1b}\\c"), "abc");
    }
}
