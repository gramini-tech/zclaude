//! Whether a check that passes answers for one that failed: the same tool in the same folder, on no
//! less. Models spell the same check anew each time, with another filter behind it. Where it cannot
//! be told, it does not answer.

use crate::native::command::{decisive, parts};
use crate::native::opinion::{Shows, shows, words};

/// Tools whose first word says what they do.
const MANY: [&str; 13] = [
    "bun", "cargo", "deno", "go", "gradle", "gradlew", "just", "make", "mvn", "npm", "pnpm",
    "ruff", "yarn",
];
/// Flags that change what a test run shows, and not what it runs.
const LOUD: [&str; 8] = ["-q", "-qq", "-v", "-vv", "-s", "-x", "-p", "--quiet"];
/// Words in the flags of a linter that make it say less.
const LESS: [&str; 5] = ["select", "ignore", "exclude", "exit-zero", "rule"];

/// A script by its path: two of the same name in two folders are two checks. A tool is the same one
/// wherever it is installed.
fn script(part: &str, program: &str) -> String {
    if !program.contains('.') {
        return program.to_owned();
    }
    let mut all = part
        .split_whitespace()
        .map(|word| word.replace(['"', '\''], ""));
    let path = all.find(|word| word.rsplit('/').next() == Some(program));
    let path = path.as_deref().unwrap_or(program);
    path.strip_prefix("./").unwrap_or(path).to_owned()
}

/// One check of a line.
#[derive(Debug, Clone, PartialEq)]
struct Check {
    folder: String,
    kind: Shows,
    /// The tool, with what it is told to do.
    name: Vec<String>,
    flags: Vec<String>,
    /// What it is about; `sure` lacks the words that may be the value of a flag.
    about: Vec<String>,
    sure: Vec<String>,
}

impl Check {
    fn of(part: &str, folder: &str) -> Option<Self> {
        let kind = shows(part);
        if !(Shows::Build..=Shows::Test).contains(&kind) {
            return None;
        }
        let mut all = words(part).into_iter().filter(|w| !w.contains(['>', '<']));
        let program = all.next()?;
        let mut name = vec![script(part, &program)];
        let mut rest: Vec<String> = all.collect();
        if program.starts_with("python") && rest.first().is_some_and(|w| w == "-m") {
            name = rest.drain(..2.min(rest.len())).skip(1).collect();
        } else if MANY.contains(&program.as_str()) {
            while let Some(at) = rest.iter().position(|w| !w.starts_with(['-', '+'])) {
                name.push(rest.remove(at));
                if name.last().is_none_or(|w| w != "run") {
                    break;
                }
            }
        }
        let is_flag = |w: &String| w.starts_with('-');
        let takes = |w: &String| w.starts_with("--") && w.len() > 2 && !w.contains('=');
        let sure = rest.iter().enumerate().filter(|(at, w)| {
            let is_value = at
                .checked_sub(1)
                .and_then(|at| rest.get(at))
                .is_some_and(takes);
            !is_flag(w) && !is_value
        });
        Some(Self {
            folder: folder.to_owned(),
            kind,
            name,
            sure: sure.map(|(_, w)| w.clone()).collect(),
            flags: rest.iter().filter(|w| is_flag(w)).cloned().collect(),
            about: rest.into_iter().filter(|w| !w.starts_with('-')).collect(),
        })
    }

    fn all(parts: impl IntoIterator<Item = String>, folder: &mut String) -> Vec<Self> {
        let mut found = vec![];
        for part in parts {
            if let [cd, to] = words(&part).as_slice()
                && cd == "cd"
            {
                folder.clone_from(to);
            }
            found.extend(Self::of(&part, folder));
        }
        found
    }

    /// Whether this one, passed, answers for `red`.
    fn answers(&self, red: &Self) -> bool {
        if self.folder != red.folder || self.name != red.name {
            return false;
        }
        let is_less = |flag: &String| match self.kind {
            Shows::Test => !LOUD.contains(&flag.as_str()),
            _ => LESS.iter().any(|w| flag.contains(w)),
        };
        if self
            .flags
            .iter()
            .any(|f| is_less(f) && !red.flags.contains(f))
        {
            return false;
        }
        if self.about.is_empty() || self.about == red.about {
            return true;
        }
        // A word that is no path may be a filter, which leaves less.
        let is_path = |w: &String| w.contains(['/', '.']) || self.kind != Shows::Test;
        let mut more = self.about.iter().filter(|w| !red.about.contains(w));
        !red.sure.is_empty() && red.sure.iter().all(|w| self.about.contains(w)) && more.all(is_path)
    }
}

/// What is left of the checks of a line, such as one that failed.
#[derive(Clone)]
pub(super) struct Red(Vec<Check>);

impl Red {
    pub fn of(command: &str) -> Self {
        Self(Check::all(parts(command), &mut String::new()))
    }

    /// Its checks one by one.
    pub fn each(self) -> impl Iterator<Item = Self> {
        self.0.into_iter().map(|check| Self(vec![check]))
    }

    /// Where the first of them runs, from the session's folder.
    pub fn folder(&self) -> &str {
        self.0.first().map_or("", |check| check.folder.as_str())
    }

    /// What a note calls them.
    pub fn name(&self) -> String {
        let named = self.0.iter().map(|check| match check.folder.as_str() {
            "" => format!("`{}`", check.name.join(" ")),
            folder => format!("`{}` in {folder}", check.name.join(" ")),
        });
        named.collect::<Vec<_>>().join(", ")
    }

    /// Take away what a line that passed answers for; whether nothing is left. Only the end of a
    /// line says that it passed, so what stands before a `;` answers for nothing.
    pub fn is_over(&mut self, passed: &str) -> bool {
        let last = decisive(passed);
        let all = parts(passed);
        let mut folder = String::new();
        let before = all.len().saturating_sub(last.len());
        Check::all(all.into_iter().take(before), &mut folder);
        let green = Check::all(last, &mut folder);
        let had = !self.0.is_empty();
        self.0.retain(|red| !green.iter().any(|g| g.answers(red)));
        had && self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_answers_for_the_same_tool_on_no_less() {
        for (red, passed, want) in [
            (
                "ruff check src tests 2>&1 | tail -30",
                "ruff check src tests --output-format concise | tail -5",
                true,
            ),
            (
                "ruff check src --output-format concise",
                ".venv/bin/ruff check src tests",
                true,
            ),
            ("ruff check src", "ruff check", true),
            (
                "npm run lint | tail -60",
                "npm run lint 2>&1 | grep -v notice | tail -40",
                true,
            ),
            (
                "uv run mypy",
                "echo ok && mypy | tail -1 && basedpyright | tail -1",
                true,
            ),
            (
                "cd a && ruff check src; mypy",
                "cd a && ruff check src && mypy",
                true,
            ),
            ("cargo test one", "cargo test", true),
            (
                "pytest tests/a.py",
                "python -m pytest -q tests/a.py tests/b.py",
                true,
            ),
            ("ruff check src tests", "ruff check src", false),
            ("ruff check src", "ruff format --check src", false),
            ("ruff check src", "ruff check --select E src", false),
            ("cd a && npm run lint", "cd b && npm run lint", false),
            ("./a/test.sh", "a/test.sh", true),
            ("a/test.sh", "b/test.sh", false),
            ("pytest", "pytest tests/a.py", false),
            ("pytest tests", "pytest tests -k one", false),
            ("cargo test", "cargo test --lib", false),
            ("ruff check src; mypy", "ruff check src", false),
            // Its end says nothing of what came before.
            ("ruff check src", "ruff check src; echo done", false),
            ("ruff check src", "ruff check src || true", false),
        ] {
            assert_eq!(Red::of(red).is_over(passed), want, "{red} / {passed}");
        }
    }

    #[test]
    fn a_line_as_models_write_it_is_answered_by_the_next_one() {
        let red = "cd /w/api && B=.venv/bin && $B/ruff check src tests 2>&1 | tail -30; echo \"--- mypy ---\"; $B/mypy 2>&1 | tail -15; echo \"--- pyright ---\"; $B/basedpyright 2>&1 | tail -15";
        let green = "cd /w/api && B=.venv/bin && echo \"--- ruff ---\" && $B/ruff check src tests && echo \"--- mypy ---\" && $B/mypy 2>&1 | tail -1 && $B/basedpyright 2>&1 | tail -1 && $B/python -m pytest -q tests/a.py 2>&1 | grep -E \"passed|failed\" | tail -1";
        assert!(Red::of(red).is_over(green));
        assert!(!Red::of(red).is_over(red), "its middle says nothing");
    }

    #[test]
    fn several_that_pass_one_by_one_answer_for_a_line_of_them() {
        let mut red = Red::of("cd a && ruff check src; mypy | tail");
        assert!(!red.is_over("cd a && ruff check src"));
        assert!(red.is_over("cd a; mypy"));
    }
}
