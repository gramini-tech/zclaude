//! A command line as what it will run: heredocs that only feed data are left out, what a shell is
//! given as a string is opened, and `cd` is followed. Text that only mentions a command is no run.

use std::path::{Path, PathBuf};

use super::handed::{given, script_of};
use super::heredoc::without_data;
use super::words;
use crate::native::command::parts;
use crate::native::tools::resolve;

/// Programs that run the text they are given.
pub(super) const SHELLS: [&str; 6] = ["sh", "bash", "zsh", "dash", "ksh", "eval"];
/// Words of the shell's grammar, and programs that only run the next one.
const BEFORE: [&str; 12] = [
    "then", "do", "else", "elif", "if", "while", "until", "!", "{", "command", "builtin", "xargs",
];
/// How far scripts that run scripts are followed.
const DEPTH: usize = 3;

/// One program a line runs.
#[derive(Debug, Clone, Default)]
pub(super) struct Run {
    /// The program without its folder, and its arguments.
    pub words: Vec<String>,
    /// The command as written, without quotes: assignments and redirects are still in it.
    pub text: String,
    /// The folder it runs in.
    pub at: PathBuf,
    /// It runs on another machine.
    pub is_remote: bool,
    /// The script it stands in, where it is not on the line itself.
    pub script: Option<PathBuf>,
}

impl Run {
    pub fn program(&self) -> &str {
        self.words.first().map_or("", String::as_str)
    }

    pub fn args(&self) -> &[String] {
        self.words.get(1..).unwrap_or_default()
    }
}

/// What the line runs in `cwd`, and what the shell scripts that it names run.
pub(super) fn read(cwd: &Path, command: &str) -> Vec<Run> {
    let mut all = Vec::new();
    let from = Run {
        at: cwd.to_owned(),
        ..Run::default()
    };
    follow(&mut all, &from, command, 0);
    all
}

/// Add the runs of `text`, which is run as `from` says.
fn follow(all: &mut Vec<Run>, from: &Run, text: &str, depth: usize) {
    let mut at = from.at.clone();
    for part in parts(&without_data(text, &[])) {
        let part = past_grammar(&part);
        let words = words(&part);
        match words.first().map(String::as_str) {
            None => {}
            Some("cd" | "pushd") => at = entered(&at, &words),
            Some(_) => add(all, placed(from, &at, &words), &part, words, depth),
        }
    }
}

fn entered(at: &Path, words: &[String]) -> PathBuf {
    words
        .get(1)
        .map_or_else(|| at.to_owned(), |to| resolve(at, to))
}

/// Where a command of a line runs.
fn placed(from: &Run, at: &Path, words: &[String]) -> Run {
    let is_ssh = words.first().map(String::as_str) == Some("ssh");
    Run {
        at: at.to_owned(),
        is_remote: from.is_remote || is_ssh,
        ..from.clone()
    }
}

/// One command: what it is handed as text takes its place, and a script it runs is read after it.
fn add(all: &mut Vec<Run>, here: Run, part: &str, words: Vec<String>, depth: usize) {
    if let Some(inner) = given(part, &words) {
        return follow(all, &here, &inner, depth);
    }
    let run = Run {
        text: part.replace(['"', '\''], ""),
        words,
        ..here
    };
    all.push(run.clone());
    let script = script_of(&run).filter(|_| depth < DEPTH);
    if let Some((path, text)) = script {
        let inside = Run {
            script: Some(path),
            ..run
        };
        follow(all, &inside, &text, depth + 1);
    }
}

/// The command without the words before its program that only shape how it is run.
fn past_grammar(part: &str) -> String {
    let mut all = part.split_whitespace().peekable();
    while let Some(word) = all.next_if(|word| BEFORE.contains(word)) {
        while let Some(flag) = all.next_if(|w| word == "xargs" && w.starts_with('-')) {
            if matches!(flag, "-n" | "-L" | "-P" | "-I") {
                all.next();
            }
        }
    }
    let skipped = part.split_whitespace().count() - all.count();
    let mut rest = part;
    for _ in 0..skipped {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        rest = rest.get(end..).unwrap_or_default();
    }
    rest.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::super::flags::git;
    use super::*;

    #[test]
    fn a_line_is_read_as_what_it_runs() {
        let ran = |line: &str| -> Vec<String> {
            let all = read(Path::new("/w"), line).into_iter();
            all.map(|run| run.words.join(" ")).collect()
        };
        for (line, expected) in [
            ("bash -c 'cd x; git push -f'", vec!["git push -f"]),
            ("ssh host 'make all'", vec!["make all"]),
            ("ssh -T host make all", vec!["make all"]),
            ("if true; then git push; fi", vec!["true", "git push", "fi"]),
            ("ls | xargs -n 1 rm -r", vec!["ls", "rm -r"]),
            (
                "cat <<'EOF' > a\ngit push -f\nEOF\nls",
                vec!["cat <<EOF > a", "ls"],
            ),
            (
                "bash <<'EOF'\ngit push -f\nEOF",
                vec!["bash <<EOF", "git push -f", "EOF"],
            ),
        ] {
            assert_eq!(ran(line), expected, "{line}");
        }
        let there = read(Path::new("/w"), "cd a && git -C b status");
        let (verb, _, at) = git(&there[0]).unwrap();
        assert_eq!((verb, at), ("status", PathBuf::from("/w/a/b")));
    }
}
