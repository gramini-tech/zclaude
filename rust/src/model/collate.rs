//! Node's `a.localeCompare(b, "en")` for the strings zclaude sorts (profile names,
//! JSON keys): ICU collation, not byte order. `_` sorts before digits before
//! letters, `maxAttempts` before `maxWaitMs`, and `a` before `A` only when the
//! strings are otherwise equal. The order is the CLDR root order for ASCII,
//! checked against Node's own output over every printable ASCII character and
//! 400 random words (sync's goldens). A character outside ASCII sorts after
//! every ASCII one by code point, which Node does not promise: the strings that
//! reach this are field names and profile names, which are ASCII.

use std::cmp::Ordering;

/// ASCII from least to greatest at the first level: whitespace, punctuation,
/// symbols, digits, then letters (case is the third level). Controls are
/// ignorable and absent.
const PRIMARY_ORDER: &str =
    "\t\n\u{b}\u{c}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789abcdefghijklmnopqrstuvwxyz";

fn primary(c: char) -> Option<u32> {
    if c.is_ascii() {
        let lower = c.to_ascii_lowercase();
        return PRIMARY_ORDER
            .find(lower)
            .and_then(|at| u32::try_from(at).ok());
    }
    Some(1000 + u32::from(c))
}

/// `a.localeCompare(b, "en")`.
#[must_use]
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    let keys = |s: &str| -> Vec<(u32, bool)> {
        s.chars()
            .filter_map(|c| primary(c).map(|p| (p, c.is_ascii_uppercase())))
            .collect()
    };
    let (ka, kb) = (keys(a), keys(b));
    let first = ka.iter().map(|k| k.0).cmp(kb.iter().map(|k| k.0));
    first.then_with(|| ka.iter().map(|k| k.1).cmp(kb.iter().map(|k| k.1)))
}
