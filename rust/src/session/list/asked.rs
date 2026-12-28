//! What a text asks for, point by point: the entries of its lists and the sentences beside them.

use super::blocks::blocks;
use super::limits::words;

/// What a request asks for, in order: each entry of its lists, and each sentence beside them.
#[must_use]
pub fn points(request: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for block in blocks(request) {
        match entry(block) {
            Some(entry) => found.push(entry),
            None if block.starts_with('#') => {}
            None => found.extend(sentences(block).into_iter().filter(|one| asks(one))),
        }
    }
    found
}

/// A greeting asks for nothing, nor does what leads to a list.
fn asks(sentence: &str) -> bool {
    !sentence.ends_with(':') && words(sentence).len() >= 3
}

/// The text of a line that is an entry of a list.
pub(super) fn entry(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix(['-', '*', '•']) {
        return rest.starts_with(' ').then(|| rest.trim());
    }
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let is_numbered = rest.len() < line.len();
    let rest = rest.strip_prefix(['.', ')'])?;
    (is_numbered && rest.starts_with(' ')).then(|| rest.trim())
}

/// A paragraph cut after each full stop, question mark or the like that a space follows, and never
/// within `code`.
fn sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    // A sign without its second one quotes nothing.
    let mut signs = line.matches('`').count() / 2 * 2;
    let mut is_code = false;
    let mut marks = line.char_indices().peekable();
    while let Some((at, c)) = marks.next() {
        if c == '`' && signs > 0 {
            signs -= 1;
            is_code = !is_code;
        }
        let is_wide = matches!(c, '。' | '？' | '！');
        let is_end =
            matches!(c, '.' | '?' | '!' | ';') && marks.peek().is_some_and(|n| n.1.is_whitespace());
        if !is_code && (is_wide || is_end) {
            let end = at + c.len_utf8();
            out.push(line.get(from..end).unwrap_or_default().trim());
            from = end;
        }
    }
    out.push(line.get(from..).unwrap_or_default().trim());
    out.retain(|one| !one.is_empty());
    out
}
