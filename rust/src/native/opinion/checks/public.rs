//! 02.33: a name that others can import, and that the request does not mention, stays. What a
//! file gave before this session is compared with what it gives now, by a reading of its lines:
//! no parser and no command, so it costs nothing and may miss a name; it never makes one up.

use std::collections::{BTreeMap, BTreeSet};

use super::red::is_test_file;
use super::{Note, SHOWN};
use crate::native::opinion::{Step, Wants, Work, is_scratch};
use crate::session::block::say_all;
use crate::session::event::{Author, Body, Touched, Was};

const RULE: &str = "02.33";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Python,
    Script,
    Go,
    Rust,
}

impl Lang {
    /// Of a file that others may import from.
    fn of(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next().unwrap_or(path);
        if is_test_file(path)
            || is_scratch(path)
            || (name.starts_with('_') && name != "__init__.py")
        {
            return None;
        }
        match name.rsplit_once('.')?.1 {
            "py" => Some(Self::Python),
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" => Some(Self::Script),
            "go" => Some(Self::Go),
            "rs" => Some(Self::Rust),
            _ => None,
        }
    }

    /// Whether a line at the edge of the file is one that gives everything another file has.
    fn gives_all(self, line: &str) -> bool {
        match self {
            Self::Python => line.starts_with("from ") && line.trim_end().ends_with("import *"),
            Self::Script => line.starts_with("export *"),
            Self::Rust => line.starts_with("pub use ") && line.contains("::*"),
            Self::Go => false,
        }
    }

    /// What a line passes on from elsewhere.
    fn passes_on(self, line: &str) -> bool {
        match self {
            Self::Python => line.starts_with("from ") || line.starts_with("import "),
            Self::Script => line.starts_with("export {") || line.starts_with("export type {"),
            Self::Rust => line.starts_with("pub use "),
            Self::Go => false,
        }
    }

    /// The name that a line defines for others.
    fn defines(self, line: &str) -> Option<&str> {
        let name = match self {
            Self::Python => python(line),
            Self::Script => after(line, &["export "], &SCRIPT),
            Self::Go => go(line).filter(|name| name.starts_with(char::is_uppercase)),
            Self::Rust => after(line, &["pub "], &RUST),
        };
        name.filter(|name| name.len() > 1 && !name.starts_with('_'))
    }
}

/// Words between what makes a name public and the name.
const SCRIPT: [&str; 13] = [
    "default",
    "declare",
    "abstract",
    "async",
    "function",
    "function*",
    "class",
    "const",
    "let",
    "var",
    "type",
    "interface",
    "enum",
];
const RUST: [&str; 13] = [
    "async", "unsafe", "extern", "\"C\"", "const", "static", "mut", "fn", "struct", "enum",
    "trait", "type", "mod",
];

/// The name at the start of `text`.
fn name(text: &str) -> Option<&str> {
    let end = text.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'));
    let name = text.get(..end.unwrap_or(text.len()))?;
    name.starts_with(|c: char| !c.is_ascii_digit())
        .then_some(name)
}

/// The name after one of `starts` and at least one of `kinds`.
fn after<'a>(line: &'a str, starts: &[&str], kinds: &[&str]) -> Option<&'a str> {
    let mut rest = starts.iter().find_map(|start| line.strip_prefix(start))?;
    let mut has_kind = false;
    while let Some((word, more)) = rest.trim_start().split_once(' ') {
        if !kinds.contains(&word) {
            break;
        }
        (rest, has_kind) = (more, true);
    }
    name(rest.trim_start()).filter(|name| has_kind && !name.is_empty())
}

fn python(line: &str) -> Option<&str> {
    let starts = ["def ", "async def ", "class "];
    if let Some(rest) = starts.iter().find_map(|start| line.strip_prefix(start)) {
        return name(rest.trim_start());
    }
    let name = name(line).filter(|name| !name.is_empty())?;
    let rest = line.get(name.len()..)?.trim_start();
    let value = match rest.strip_prefix(':') {
        Some(kind) => kind.split_once('=')?.1,
        None => rest.strip_prefix('=')?,
    };
    (!value.starts_with('=')).then_some(name)
}

fn go(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix("func ") {
        let rest = match rest.strip_prefix('(') {
            Some(of) => of.split_once(')')?.1,
            None => rest,
        };
        return name(rest.trim_start());
    }
    let starts = ["type ", "var ", "const "];
    name(starts.iter().find_map(|start| line.strip_prefix(start))?)
}

/// The names that a file gives to others.
fn given(lang: Lang, text: &str) -> BTreeSet<&str> {
    let is_nested = |line: &str| line.starts_with([' ', '\t']);
    let lines = text.lines().map(|line| match lang {
        // A method is as public as what it belongs to.
        Lang::Rust => line.trim_start(),
        _ if is_nested(line) => "",
        _ => line,
    });
    lines.filter_map(|line| lang.defines(line)).collect()
}

/// Whether a file still gives `wanted`: it defines it, at whatever depth, or passes it on.
fn still_gives(lang: Lang, text: &str, wanted: &str) -> bool {
    // How many brackets of a statement that passes names on are open.
    let mut open = 0_i32;
    text.lines().map(str::trim_start).any(|line| {
        let is_passing = open > 0 || lang.passes_on(line);
        if is_passing {
            let count = |of: [char; 2]| line.matches(of).count();
            let (opens, closes) = (count(['(', '{']), count([')', '}']));
            open += i32::try_from(opens).unwrap_or(0) - i32::try_from(closes).unwrap_or(0);
        }
        lang.gives_all(line)
            || lang.defines(line) == Some(wanted)
            || (is_passing && has_word(line, wanted))
    })
}

fn has_word(text: &str, wanted: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .any(|word| word == wanted)
}

/// Whether the person or the parent, whose word the request is, spoke of it.
fn is_asked_for(work: &Work<'_>, wanted: &str) -> bool {
    work.events.iter().any(|event| match &event.body {
        Body::Said {
            by: Author::Owner { .. } | Author::Session { .. },
            content,
            ..
        } => has_word(&say_all(content), wanted),
        _ => false,
    })
}

/// What a file gave when the session came to it and does not give after `now`, a change to it.
fn gone(work: &Work<'_>, now: &Touched) -> Vec<String> {
    let Some(lang) = Lang::of(&now.path).filter(|_| now.after != Was::Absent) else {
        return vec![];
    };
    let mut touched = work.steps().iter().flat_map(|step| step.touched);
    let first = touched.find(|t| t.path == now.path).unwrap_or(now);
    let (Some(first), Some(after)) = (work.text(&first.before), work.text(&now.after)) else {
        return vec![];
    };
    let names = given(lang, &first).into_iter();
    names
        .filter(|name| !still_gives(lang, &after, name) && !is_asked_for(work, name))
        .map(str::to_owned)
        .collect()
}

fn note(gone: &[(&str, Vec<String>)], advice: &str) -> Option<Note> {
    let said = gone.iter().map(|(path, names)| {
        let shown: Vec<&str> = names.iter().take(SHOWN).map(String::as_str).collect();
        let more = match names.len().saturating_sub(SHOWN) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        format!("{path} no longer gives `{}`{more}", shown.join("`, `"))
    });
    let said = said.collect::<Vec<_>>().join("; ");
    (!gone.is_empty()).then(|| {
        let paths = gone.iter().map(|(path, _)| (*path).to_owned()).collect();
        let text =
            format!("{said}: others can import that, and the request does not name it. {advice}");
        Note::new(RULE, Wants::Change, paths, text)
    })
}

/// An edit takes away a name that was public before the session.
pub(super) fn check(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let taken = now.touched.iter().map(|touched| {
        let mut names = gone(work, touched);
        // Said of the edit that did it, and not of every later one.
        let before = Lang::of(&touched.path).zip(work.text(&touched.before));
        names.retain(|name| {
            before
                .as_ref()
                .is_some_and(|(lang, text)| still_gives(*lang, text, name))
        });
        (touched.path.as_str(), names)
    });
    let taken: Vec<_> = taken.filter(|(_, names)| !names.is_empty()).collect();
    note(
        &taken,
        "Keep it as it was beside what you add (an alias, a re-export). Where the request cannot be met with it there, say in your reply that it goes and why.",
    )
}

/// What is gone at the end of a turn without a word about it in the final message.
#[must_use]
pub fn left_out(work: &Work<'_>, message: &str) -> Option<Note> {
    let mut last: BTreeMap<&str, &Touched> = BTreeMap::new();
    last.extend(
        work.now()
            .flat_map(|step| step.touched)
            .map(|t| (t.path.as_str(), t)),
    );
    let taken = last.into_iter().map(|(path, touched)| {
        let mut names = gone(work, touched);
        names.retain(|name| !has_word(message, name));
        (path, names)
    });
    let taken: Vec<_> = taken.filter(|(_, names)| !names.is_empty()).collect();
    note(
        &taken,
        "Give it back, or say in your reply that it goes and why.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lost(path: &str, before: &str, after: &str) -> Vec<String> {
        let lang = Lang::of(path).unwrap();
        let names = given(lang, before).into_iter();
        names
            .filter(|name| !still_gives(lang, after, name))
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_public_name_that_is_neither_defined_nor_passed_on_is_gone() {
        let python = "import os\nconfigs = {'a': 1}\nLIMIT: int = 3\n_own = 2\nif x == 1:\n    inner = 2\nclass Shop:\n    def open(self): ...\nasync def fetch(): ...\n";
        assert_eq!(
            lost("shop/config.py", python, "def get(): ...\n"),
            ["LIMIT", "Shop", "configs", "fetch"]
        );
        for kept in [
            "from .base import (\n    configs,\n    LIMIT,\n    Shop as Shop,\n)\nasync def fetch(): ...",
            "from .base import *",
            "try:\n    from .a import Shop, fetch\nexcept ImportError:\n    Shop = fetch = None\nconfigs = {}\nLIMIT = 4",
        ] {
            assert_eq!(
                lost("shop/config.py", python, kept),
                Vec::<String>::new(),
                "{kept}"
            );
        }
        let script = "export const LIMIT = 3;\nexport default function open() {}\nexport interface Shop {}\nconst own = 1;\n";
        assert_eq!(
            lost("a.ts", script, "const LIMIT = 3;"),
            ["LIMIT", "Shop", "open"]
        );
        assert_eq!(
            lost("a.ts", script, "export {\n  LIMIT,\n  open,\n} from './b';"),
            ["Shop"]
        );
        let go =
            "func Open(a int) {}\nfunc (s *Shop) Close() {}\ntype Shop struct{}\nfunc own() {}\n";
        assert_eq!(lost("a.go", go, "type Shop struct{}\n"), ["Close", "Open"]);
        let rust = "pub fn open() {}\npub(crate) fn own() {}\nimpl A {\n    pub const fn len(&self) {}\n}\npub struct Shop;\n";
        assert_eq!(lost("a.rs", rust, "pub use b::{Shop};"), ["len", "open"]);
        for none in ["tests/a.py", "a.md", "tmp/a.py", "_own.py", "a.test.ts"] {
            assert_eq!(Lang::of(none), None, "{none}");
        }
    }
}
