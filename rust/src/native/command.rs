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
