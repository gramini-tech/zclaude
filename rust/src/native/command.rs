//! What can be told of a command by reading it. Only a plain command of well-known programs is
//! judged; anything else counts as one that may do whatever it likes.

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

/// The commands that a line is made of, those inside `$(..)` and brackets too.
#[must_use]
pub fn parts(command: &str) -> Vec<String> {
    scan(command).0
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

fn scan(command: &str) -> (Vec<String>, bool) {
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
            ('&' | '|' | ';' | '\n', In::Code) => cut(&mut part),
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
    let parts = parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty());
    (parts.map(str::to_owned).collect(), is_plain)
}

fn is_nowhere(rest: &str) -> bool {
    rest.strip_prefix("/dev/null")
        .is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric() || "/._-".contains(c)))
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
