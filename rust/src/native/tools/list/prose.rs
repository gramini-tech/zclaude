//! A check is run as it stands, so a sentence about one is told from a command.

use std::collections::BTreeSet;

use crate::session::list::How;

/// Words that join a sentence and are seldom arguments.
const JOIN: [&str; 21] = [
    "a", "after", "and", "are", "before", "has", "is", "it", "no", "nothing", "only", "over",
    "prints", "returns", "says", "shows", "still", "that", "the", "while", "with",
];
/// So many different ones in a line are no arguments.
const MANY: usize = 3;

/// The words of a line that no quotes hold.
fn bare(line: &str) -> Vec<&str> {
    let outside = line.split(['"', '\'', '`']).step_by(2);
    outside.flat_map(str::split_whitespace).collect()
}

/// Whether `check` says in words what a command would show.
fn is_sentence(check: &str) -> bool {
    let is_one_line = !check.contains('\n');
    let words = bare(check);
    let plain = words
        .iter()
        .map(|word| word.trim_end_matches([',', '.', ';', ':']));
    let joins: BTreeSet<&str> = plain.filter(|word| JOIN.contains(word)).collect();
    // A comma after a word joins too: no shell reads one there.
    let is_joined = words.iter().any(|word| word.ends_with(','));
    is_one_line && joins.len() + usize::from(is_joined) >= MANY
}

/// The check that `text` names.
///
/// # Errors
///
/// It is a sentence: no command is run that nobody has written.
pub fn check_in(text: Option<&str>) -> Result<Option<How>, String> {
    let check = text.and_then(How::parse);
    match check.as_ref().and_then(How::command) {
        Some(words) if is_sentence(words) => Err(format!(
            "`{words}` is a sentence. A check is a command alone, which succeeds when it is done; or `look`."
        )),
        _ => Ok(check),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_is_told_from_a_command() {
        for command in [
            "cargo test dates",
            "test \"$(cat a.txt)\" = 'the one that is after it'",
            "grep -q the a.txt && grep -q and b.txt",
            "for a in 1 2; do test -e $a; done",
            "python3 -c 'import a; assert a.f() is not None and a.g() is None'",
            "sh -c '\n# the check that shows it is after\ntrue'",
        ] {
            let check = check_in(Some(command)).unwrap();
            assert_eq!(check, Some(How::Run(command.to_owned())), "{command}");
        }
        for sentence in [
            "curl -s http://127.0.0.1:80/ returns a word while the server runs",
            "awk sum over b.txt, cross-checked with paste|bc",
            "git diff --stat shows only a.txt, and the diff is one line",
        ] {
            let why = check_in(Some(sentence)).unwrap_err();
            assert!(why.contains("is a sentence"), "{sentence}: {why}");
        }
        assert_eq!(check_in(Some("look")), Ok(Some(How::Look)));
        assert_eq!(check_in(None), Ok(None));
    }
}
