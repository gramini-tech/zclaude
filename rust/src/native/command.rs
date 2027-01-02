//! What can be told of a command by reading it. Only a plain command of well-known programs is
//! judged; anything else counts as one that may do whatever it likes.

mod sudo;

pub use sudo::{Sudo, sudo_in};

/// Programs that only read, whatever they are given.
const READERS: [&str; 44] = [
    "[",
    "basename",
    "cat",
    "cd",
    "cksum",
    "cmp",
    "cut",
    "date",
    "df",
    "diff",
    "dirname",
    "du",
    "echo",
    "egrep",
    "false",
    "fgrep",
    "file",
    "grep",
    "head",
    "id",
    "jq",
    "ls",
    "md5sum",
    "nl",
    "od",
    "printf",
    "ps",
    "pwd",
    "readlink",
    "realpath",
    "rev",
    "seq",
    "sha256sum",
    "shasum",
    "sleep",
    "stat",
    "tail",
    "test",
    "tr",
    "true",
    "type",
    "uname",
    "wc",
    "which",
];

/// Programs that only read unless one of these is among their arguments (by how it begins).
const READERS_UNLESS: [(&str, &[&str]); 4] = [
    ("find", &["-delete", "-exec", "-ok", "-fprint", "-fls"]),
    ("rg", &["--pre", "--hostname-bin"]),
    ("sort", &["-o", "--o", "--compress-program"]),
    ("tree", &["-o"]),
];

/// What git does without changing anything.
const GIT_READS: [&str; 11] = [
    "blame",
    "cat-file",
    "describe",
    "diff",
    "grep",
    "log",
    "ls-files",
    "ls-tree",
    "rev-parse",
    "show",
    "status",
];

/// What looks for something and ends with 1 when it is not there.
const SEARCHES: [&str; 4] = ["egrep", "fgrep", "grep", "rg"];
/// What only passes on or reshapes what it is given, as those of a search's pipe do.
const FILTERS: [&str; 4] = ["awk", "column", "sed", "uniq"];
/// What only reads, and whose end is the whole of what it says.
const JUDGES: [&str; 5] = ["[", "cmp", "diff", "false", "test"];
/// What puts out what is in the files it is given.
const SHOWS: [&str; 20] = [
    "awk", "base64", "bat", "cat", "cut", "diff", "head", "jq", "less", "more", "nl", "od", "sed",
    "sort", "strings", "tac", "tail", "uniq", "xxd", "hexdump",
];
/// The end of a program that wrote to one that had read enough, as `head` has.
const CLOSED: i32 = 141;

/// The commands that a line is made of, those inside `$(..)` and brackets too.
#[must_use]
pub fn parts(command: &str) -> Vec<String> {
    scan(command).0.concat()
}

/// The parts that a line's end speaks for: those of its last statement, where a pipe fails with any
/// of its programs. After an `||`, or beside something in the background, it speaks for none.
#[must_use]
pub fn decisive(command: &str) -> Vec<String> {
    let bare = command
        .replace("&&", "")
        .replace("2>&1", "")
        .replace("&>", "");
    if bare.contains("||") || bare.contains('&') {
        return vec![];
    }
    scan(command).0.pop().unwrap_or_default()
}

/// Whether a line that ended with `exit` has only answered: the search at its end found nothing, or
/// was read no further. `grep "^not ok" log` ends with 1 when all is well. A search that is told to
/// be quiet is asked for nothing but its end, so there it counts; and so does the end of every other
/// program that this one may be.
#[must_use]
pub fn only_answers(command: &str, exit: i32) -> bool {
    let statements = scan(command).0;
    let word = |part: &String| part.split_whitespace().next().map(str::to_owned);
    let ends_early =
        |part: &String| word(part).is_some_and(|w| ["exit", "set", "trap"].contains(&w.as_str()));
    let Some(last) = statements.last() else {
        return false;
    };
    if statements.iter().flatten().any(ends_early) {
        return false;
    }
    let is_quiet = |a: &str| {
        a == "--quiet"
            || a == "--silent"
            || (a.starts_with('-') && !a.starts_with("--") && a.contains('q'))
    };
    let is_search = |part: &String| word(part).is_some_and(|w| SEARCHES.contains(&w.as_str()));
    let is_harmless = |part: &String| {
        let judges = word(part).is_some_and(|w| JUDGES.contains(&w.as_str()))
            || (is_search(part) && part.split_whitespace().any(is_quiet));
        let filters = word(part).is_some_and(|w| FILTERS.contains(&w.as_str()));
        !judges && (filters || is_search(part) || reads(part))
    };
    last.iter().all(is_harmless)
        && match exit {
            1 => last.iter().any(is_search),
            CLOSED => last.len() > 1,
            _ => false,
        }
}

/// Whether a line is only commands side by side: nothing substituted, nothing written to a file.
/// Then it does what its parts say.
#[must_use]
pub fn plain(command: &str) -> bool {
    scan(command).1
}

#[derive(Clone, Copy, PartialEq)]
enum In {
    Code,
    Double,
}

/// The parts of each statement, without empty ones, and whether the line is plain.
fn scan(command: &str) -> (Vec<Vec<String>>, bool) {
    let mut statements = Vec::new();
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut is_plain = true;
    let mut within = vec![In::Code];
    let mut chars = command.chars().peekable();
    let mut last = ' ';
    while let Some(c) = chars.next() {
        let at = within.last().copied().unwrap_or(In::Code);
        let mut cut = |part: &mut String| parts.push(std::mem::take(part));
        match (c, at) {
            ('\\', _) => {
                part.push(c);
                part.extend(chars.next());
            }
            ('\'', In::Code) => {
                part.push(c);
                for c in chars.by_ref() {
                    part.push(c);
                    if c == '\'' {
                        break;
                    }
                }
            }
            ('"', In::Double) => {
                within.pop();
                part.push(c);
            }
            ('"', In::Code) => {
                within.push(In::Double);
                part.push(c);
            }
            ('$', _) if chars.peek() == Some(&'(') => {
                chars.next();
                is_plain = false;
                within.push(In::Code);
                cut(&mut part);
            }
            // The end of one looks like its beginning, and both only cut.
            ('`', _) => {
                is_plain = false;
                cut(&mut part);
            }
            ('(', In::Code) => {
                is_plain = false;
                within.push(In::Code);
                cut(&mut part);
            }
            (')', In::Code) => {
                if within.len() > 1 {
                    within.pop();
                }
                cut(&mut part);
            }
            // `2>&1` and `&>file` are no separators.
            ('&', In::Code) if last == '>' || chars.peek() == Some(&'>') => part.push(c),
            ('&' | '|', In::Code) => cut(&mut part),
            (';' | '\n', In::Code) => {
                cut(&mut part);
                statements.push(std::mem::take(&mut parts));
            }
            ('>', In::Code) => {
                let rest: String = chars.clone().take(16).collect();
                let rest = rest.trim_start_matches('>').trim_start();
                is_plain &= rest.starts_with(['&', '>']) || is_nowhere(rest);
                part.push(c);
            }
            ('<', In::Code) => {
                is_plain &= chars.peek() != Some(&'<') && last != '<';
                part.push(c);
            }
            _ => part.push(c),
        }
        last = c;
    }
    parts.push(part);
    statements.push(parts);
    for parts in &mut statements {
        parts.retain_mut(|part| {
            *part = part.trim().to_owned();
            !part.is_empty()
        });
    }
    statements.retain(|parts| !parts.is_empty());
    (statements, is_plain)
}

fn is_nowhere(rest: &str) -> bool {
    rest.strip_prefix("/dev/null")
        .is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric() || "/._-".contains(c)))
}

/// The arguments of a single command that may be files whose text it puts out.
#[must_use]
pub fn shown_by(part: &str) -> Vec<String> {
    let mut words = words(part);
    if words.is_empty() {
        return words;
    }
    let program = words.remove(0);
    let program = program.rsplit('/').next().unwrap_or_default();
    let searches = SEARCHES.contains(&program);
    if !searches && !SHOWS.contains(&program) {
        return vec![];
    }
    words.retain(|word| !word.starts_with('-'));
    // The first is what it looks for.
    words.split_off(usize::from(searches).min(words.len()))
}

/// The words of a line as a shell splits it: what is in quotes is one.
#[must_use]
pub fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None | Some('"'), '\\') => word.get_or_insert_default().extend(chars.next()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// Whether a command can be known to change nothing.
#[must_use]
pub fn only_reads(command: &str) -> bool {
    let command = command.replace("2>&1", "").replace("2>/dev/null", "");
    // Redirections, substitutions and escapes: not judged.
    if command.contains(['>', '`', '\\', '(', '{', '\r']) || command.contains("<<") {
        return false;
    }
    // A separator inside quotes gives a piece that begins with no known program.
    let mut pieces = command
        .split(['|', ';', '&', '\n'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .peekable();
    pieces.peek().is_some() && pieces.all(reads)
}

fn reads(piece: &str) -> bool {
    let mut words = piece.split_whitespace();
    let Some(program) = words.next() else {
        return false;
    };
    // As the program gets them, near enough: a quote cannot hide an argument.
    let rest: Vec<String> = words.map(|w| w.replace(['"', '\''], "")).collect();
    if program == "git" {
        return rest
            .first()
            .is_some_and(|sub| GIT_READS.contains(&sub.as_str()))
            && !rest.iter().any(|a| {
                a.starts_with("--output") || a.starts_with("--ext-diff") || a.starts_with("-O")
            });
    }
    if let Some((_, unless)) = READERS_UNLESS.iter().find(|(name, _)| *name == program) {
        return !rest.iter().any(|a| unless.iter().any(|u| a.starts_with(u)));
    }
    READERS.contains(&program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_told_by_its_commands_also_those_inside_others() {
        for (line, expected, is_plain) in [
            (
                "a b && c | d; e & f\ng",
                vec!["a b", "c", "d", "e", "f", "g"],
                true,
            ),
            ("a 'b; c' \"d && e\"", vec!["a 'b; c' \"d && e\""], true),
            ("a 2>&1 >/dev/null", vec!["a 2>&1 >/dev/null"], true),
            ("a > b", vec!["a > b"], false),
            ("a >/dev/nullx", vec!["a >/dev/nullx"], false),
            ("a \"$(b c)\" d", vec!["a \"", "b c", "\" d"], false),
            ("(a; b) `c`", vec!["a", "b", "c"], false),
            ("a \\; b", vec!["a \\; b"], true),
            ("a <<E", vec!["a <<E"], false),
            ("a &> b", vec!["a &> b"], false),
        ] {
            assert_eq!(parts(line), expected, "{line}");
            assert_eq!(plain(line), is_plain, "{line}");
        }
    }

    #[test]
    fn a_search_that_finds_nothing_has_answered_and_no_other_end_is_taken_for_that() {
        let not_ok = "node --test > log 2>&1; echo \"exit $?\"; grep -E \"^not ok|^\\s+not ok\" log | head -20";
        for (line, exit) in [
            (not_ok, 1),
            ("grep -rn foo src", 1),
            ("cd a && rg foo 2>/dev/null | sort | uniq -c\n", 1),
            ("ls -R / | head -3", 141),
            ("git log | grep x | head -1;", 141),
        ] {
            assert!(only_answers(line, exit), "{line}");
        }
        for (line, exit) in [
            ("", 1),
            ("grep foo a", 2),
            ("grep foo a", 141),
            ("ls missing", 1),
            ("node --test | grep 'not ok'", 1),
            ("node --test && grep -c ok log", 1),
            ("grep x a; node --test", 1),
            ("node --test | head -3", 141),
            ("grep -qE '^# fail 0' log", 1),
            ("grep --quiet x log", 1),
            ("grep x a | diff - b", 1),
            ("set -e; node --test; grep x a", 1),
            ("node --test || exit 1; grep x a", 1),
            ("for f in a; do node $f; grep x $f; done", 1),
        ] {
            assert!(!only_answers(line, exit), "{line}");
        }
    }

    #[test]
    fn only_what_is_known_to_read_counts_as_reading() {
        for command in [
            "ls -la",
            "git status && git diff HEAD~1 | head -50",
            "rg -n 'foo' src 2>/dev/null | wc -l",
            "find . -name '*.rs'",
            "cd a; pwd",
        ] {
            assert!(only_reads(command), "{command}");
        }
        for command in [
            "",
            "make",
            "ls > a",
            "cat $(rm a)",
            "git commit -m x",
            "git -c core.pager=x log",
            "git diff --output=a",
            "find . -delete",
            "find . '-delete'",
            "sort -oa b",
            "FOO=1 ls",
            "echo a | tee b",
            "ls\nrm a",
            "grep 'a;rm b' c",
            "cat <<E\nx\nE",
        ] {
            assert!(!only_reads(command), "{command}");
        }
    }
}
