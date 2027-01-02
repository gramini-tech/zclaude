//! Whether a command wants the rights of root: `sudo` where the shell would run it, and not where it
//! is only text.

use super::{parts, words};

/// What may stand before a program without being one.
const BEFORE: [&str; 11] = [
    "!", "{", "do", "elif", "else", "if", "then", "time", "until", "while", "&&",
];
/// Programs that start the one that is named to them.
const STARTERS: [&str; 7] = [
    "command", "env", "exec", "nice", "nohup", "timeout", "xargs",
];
/// The options of `sudo` that take a value.
const VALUED: &str = "CDRTUghprtu";
/// Programs that do what a file of the project says, so a command does not show what they do.
const LED_BY_FILES: [&str; 10] = [
    "bun", "cargo", "just", "make", "ninja", "npm", "npx", "pnpm", "task", "yarn",
];

/// What a command does with `sudo`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sudo {
    /// The program that does what some file says, where it runs one.
    pub led_by_files: String,
}

/// What `command` does with `sudo`, if it runs it in a way that may ask for the password.
#[must_use]
pub fn sudo_in(command: &str) -> Option<Sudo> {
    let as_root: Vec<Vec<String>> = parts(&without_texts(command))
        .iter()
        .filter_map(|part| as_root(&words(part)))
        .collect();
    let programs = as_root.iter().filter_map(|words| words.first());
    let led = programs
        .map(|program| name_of(program))
        .find(|name| LED_BY_FILES.contains(name));
    (!as_root.is_empty()).then(|| Sudo {
        led_by_files: led.unwrap_or_default().to_owned(),
    })
}

fn name_of(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or_default()
}

fn is_setting(word: &str) -> bool {
    let name = word.split_once('=').map(|(name, _)| name);
    name.is_some_and(|name| name.chars().all(|c| c.is_alphanumeric() || c == '_'))
}

/// Whether a word belongs to the program before it that starts another: a flag, a number, a
/// placeholder, a variable.
fn is_of_starter(word: &str) -> bool {
    word.starts_with(|c: char| "-{%".contains(c) || c.is_ascii_digit()) || is_setting(word)
}

/// What `sudo` is given to run, where a command of these words runs it. `None` also for `sudo -n`,
/// which never asks.
fn as_root(words: &[String]) -> Option<Vec<String>> {
    let first = words
        .iter()
        .position(|w| !BEFORE.contains(&w.as_str()) && !is_setting(w))?;
    let (program, rest) = words.get(first..)?.split_first()?;
    let name = name_of(program);
    let given = (name == "sudo").then(|| given_to(rest)).flatten();
    let starts = STARTERS.contains(&name);
    given.or_else(|| as_root(started_by(rest).filter(|_| starts)?))
}

/// The program that one which starts others is given, and what follows it.
fn started_by(words: &[String]) -> Option<&[String]> {
    let next = words.iter().position(|word| !is_of_starter(word))?;
    words.get(next..)
}

/// What follows the options of `sudo`; `None` where one says that it must not ask.
fn given_to(words: &[String]) -> Option<Vec<String>> {
    let mut words = words.iter();
    while let Some(word) = words.as_slice().first().filter(|w| w.starts_with('-')) {
        words.next();
        let flags = word.trim_start_matches('-');
        let is_short = !word.starts_with("--");
        let valued = flags.find(|c| VALUED.contains(c)).filter(|_| is_short);
        let bare = flags.get(..valued.unwrap_or(flags.len()))?;
        if word == "--non-interactive" || (is_short && bare.contains('n')) {
            return None;
        }
        // `-u root`, where `-uroot` has its value with it.
        if valued.is_some_and(|at| at + 1 == flags.len()) {
            words.next();
        }
    }
    Some(words.cloned().collect())
}

/// `command` without the text that here-documents give to its programs.
fn without_texts(command: &str) -> String {
    let mut lines = command.lines();
    let mut kept = Vec::new();
    while let Some(line) = lines.next() {
        kept.push(line);
        for end in ends_in(line) {
            let is_end = |line: &str| line == end || line.trim_start_matches('\t') == end;
            // Without its end it was no here-document.
            let left = lines.clone().position(is_end);
            left.and_then(|left| lines.nth(left));
        }
    }
    kept.join("\n")
}

/// The words that end the here-documents which begin in `line`.
fn ends_in(line: &str) -> impl Iterator<Item = String> {
    let after = line.match_indices("<<").filter_map(move |(at, _)| {
        let is_word = line.get(..at)?.ends_with('<') || line.get(at + 2..)?.starts_with('<');
        (!is_word).then(|| line.get(at + 2..)).flatten()
    });
    after.filter_map(|after| {
        let end = after.trim_start_matches('-').trim_start();
        let end = end.split([';', '|', '&', ')', '>', '<']).next()?;
        words(end).into_iter().next()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_seen_wherever_the_shell_would_run_it() {
        for command in [
            "sudo apt install x",
            "cd a && sudo make install",
            "if true; then sudo a; else b; fi",
            "for f in a b; do sudo rm $f; done",
            "! sudo true",
            "echo \"$(sudo cat /etc/shadow)\"",
            "/usr/bin/sudo -u root -E a",
            "A=1 B=2 sudo a",
            "timeout -k 5 10 sudo a",
            "ls | xargs -I {} sudo rm {}",
            "env A=1 nohup sudo a",
            "{ sudo a; }",
            "a\nsudo b",
            "sudo tee /etc/x <<E\ntext\nE",
            "cat <<'E' > a\ntext\nE\nsudo mv a /etc",
            "echo 'a << b'\nsudo a",
            "sudo -l",
        ] {
            assert!(sudo_in(command).is_some(), "{command}");
        }
    }

    #[test]
    fn it_is_not_seen_where_it_is_only_text_or_never_asks() {
        for command in [
            "",
            "echo sudo a",
            "echo 'run sudo a'",
            "grep -rn 'sudo ' docs",
            "git commit -m \"sudo a\"",
            "cat > guide.md <<'E'\nsudo apt install x\nE",
            "cat <<-E\n\tsudo a\n\tE\necho",
            "sudo -n true",
            "sudo -nE a",
            "sudo -u root -n a",
            "sudo --non-interactive a",
            "which sudo",
            "./sudo.sh",
        ] {
            assert_eq!(sudo_in(command), None, "{command}");
        }
    }

    #[test]
    fn a_program_that_does_what_a_file_says_is_named() {
        let led = |command: &str| sudo_in(command).unwrap().led_by_files;
        assert_eq!(led("sudo -E /usr/bin/make install"), "make");
        assert_eq!(led("sudo apt install make"), "");
        assert_eq!(led("make && sudo cp a /usr/bin"), "");
    }
}
