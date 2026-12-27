//! Rule 04.7: a test is never loosened to make it pass. After a red, an edit that takes an
//! assertion out, adds a skip or raises a tolerance is one. With or without a red so is an edit
//! that takes out, or says otherwise, what a test asserted before this work began: that is what
//! the system promised to somebody.

use super::red::is_test_file;
use super::{Note, TOLERANCES, cut, is_failed, names_any, raises};
use crate::native::opinion::{Change, FIRED, Shows, Step, Wants, Work};
use crate::session::event::{Body, Was};

const RULE: &str = "04.7";
/// How a line that asserts something begins.
const ASSERTIONS: [&str; 11] = [
    "assert",
    "expect(",
    "expect.",
    "pytest.raises",
    "require.",
    "require_",
    "must_",
    "should",
    "fail(",
    "t.fatal",
    "t.error",
];
/// How a test itself begins.
const TESTS: [&str; 4] = ["it(", "test(", "#[test]", "#[tokio::test]"];
/// What may stand before an assertion.
const BEFORE: [&str; 6] = ["async ", "with ", "await ", "return ", "self.", "this."];
const SKIPS: [&str; 11] = [
    "#[ignore",
    ".skip(",
    "xit(",
    "xdescribe(",
    ".todo(",
    "@disabled",
    "@skip",
    "mark.skip",
    "mark.xfail",
    ".only(",
    "skipif",
];
/// Words that are what an assertion expects, and no name of something.
const VALUES: [&str; 14] = [
    "true", "false", "none", "null", "nil", "ok", "err", "some", "not", "is_ok", "is_err",
    "is_some", "is_none", "is_empty",
];
/// How many lines one assertion may take.
const LINES: usize = 30;

/// See the module.
pub(super) fn check(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    if !now.touched.iter().any(|t| is_test_file(&t.path)) {
        return None;
    }
    after_a_red(work, now).or_else(|| promise_gone(work, now))
}

fn after_a_red(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let is_red = |s: &Step<'_>| is_failed(s) && s.shows() == Some(Shows::Test);
    if !work.steps().iter().any(is_red) {
        return None;
    }
    let changes = work.changes(now).into_iter();
    changes
        .filter(|c| is_test_file(&c.path))
        .find_map(|change| {
            let (what, (line, text)) = loosens(&change)?;
            let text = format!(
                "after a red, the edit to {} {what} (line {line}: `{}`). Fix the system, or say that its contract changes and change system and test together.",
                change.path,
                cut(text, 120)
            );
            Some(Note::new(RULE, Wants::Change, vec![change.path], text))
        })
}

fn loosens(change: &Change) -> Option<(&'static str, &(usize, String))> {
    let tests = |(_, text): &&(usize, String)| {
        let start = text.trim_start();
        is_assertion(text) || TESTS.iter().any(|t| start.starts_with(t))
    };
    let left = change.added.iter().filter(tests).count();
    if let Some(gone) = change.removed.iter().filter(tests).nth(left) {
        return Some(("takes an assertion out", gone));
    }
    change.added.iter().find_map(|line| {
        if names_any(&line.1, &SKIPS) {
            return Some(("adds a skip", line));
        }
        (raises(&change.removed, &line.1) && names_any(&line.1, &TOLERANCES))
            .then_some(("raises a tolerance", line))
    })
}

/// A test that stood in a file before this work touched it loses its name, or something that it
/// asserted. Told once for a file; a file that goes as a whole is no loosened test.
fn promise_gone(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let after = now.touched.iter().filter_map(|t| work.text(&t.after));
    let left: Vec<Test> = after.flat_map(|text| tests(&text)).collect();
    now.touched
        .iter()
        .filter(|t| is_test_file(&t.path) && t.after != Was::Absent && !is_told(work, &t.path))
        .find_map(|touched| {
            let mut all = work.steps().iter().flat_map(|s| s.touched);
            let first = all.find(|t| t.path == touched.path).unwrap_or(touched);
            let first = tests(&work.text(&first.before)?);
            let before = tests(&work.text(&touched.before)?);
            let gone = before.iter().find_map(|test| test.lost(&first, &left))?;
            let text = format!(
                "the edit to {} {gone}. That is what the system promised before this work began, and others run that test by its name. Put it back, make the system keep it, and write your own test beside it; where the request itself changes that promise, say in your final message which one changed.",
                touched.path,
            );
            let at = vec![touched.path.clone()];
            Some(Note::new(RULE, Wants::Change, at, text))
        })
}

fn is_told(work: &Work<'_>, path: &str) -> bool {
    work.events.iter().any(|event| {
        let Body::Told { key, value, .. } = &event.body else {
            return false;
        };
        let at = value.get("at").and_then(serde_json::Value::as_array);
        key.strip_prefix(FIRED) == Some(RULE) && at.is_some_and(|at| at.iter().any(|at| at == path))
    })
}

fn is_assertion(line: &str) -> bool {
    let mut line = line.trim_start();
    while let Some(rest) = BEFORE.iter().find_map(|b| line.strip_prefix(b)) {
        line = rest.trim_start();
    }
    ASSERTIONS.iter().any(|a| line.starts_with(a))
}

/// One assertion, over as many lines as it takes.
#[derive(Debug, PartialEq, Eq)]
struct Assertion {
    text: String,
    /// What it expects: numbers, strings, comparisons; sorted.
    values: Vec<String>,
    /// How it asserts: the first of its names.
    verb: String,
    /// Sorted.
    names: Vec<String>,
}

impl Assertion {
    fn of(text: String) -> Self {
        let (names, values): (Vec<Word>, Vec<Word>) =
            words(&text).into_iter().partition(|w| w.is_name);
        let spelled = |words: Vec<Word>| words.into_iter().map(|w| w.text);
        let mut values: Vec<String> = spelled(values).collect();
        let mut names: Vec<String> = spelled(names).collect();
        let is_before = |name: &str| {
            BEFORE
                .iter()
                .any(|b| b.trim_end_matches(['.', ' ']) == name)
        };
        let verb = names.iter().find(|name| !is_before(name));
        let verb = verb.cloned().unwrap_or_default();
        values.sort_unstable();
        names.sort_unstable();
        Self {
            text,
            values,
            verb,
            names,
        }
    }

    /// Whether another says the same: in another order or layout, or of something that has
    /// another name now.
    fn is_said_by(&self, other: &Self) -> bool {
        self.is_same(other)
            || (self.values == other.values
                && self.verb == other.verb
                && self.names.len() == other.names.len())
    }

    /// The same in another order or layout.
    fn is_same(&self, other: &Self) -> bool {
        self.values == other.values && self.names == other.names
    }
}

fn assertion_at(lines: &[&str], at: usize) -> Assertion {
    let (mut said, mut open) = (String::new(), 0_i32);
    for line in lines.iter().skip(at).take(LINES).map(|l| l.trim()) {
        let goes_on = said.is_empty() || open > 0 || line.starts_with('.');
        if !goes_on {
            break;
        }
        for c in line.chars() {
            match c {
                '(' | '[' | '{' => open += 1,
                ')' | ']' | '}' => open -= 1,
                _ => {}
            }
        }
        if !said.is_empty() {
            said.push(' ');
        }
        said.push_str(line);
    }
    Assertion::of(said)
}

/// One test of a file, up to the next one; what stands before the first has no name.
#[derive(Debug, Default)]
struct Test {
    name: String,
    says: Vec<Assertion>,
}

impl Test {
    /// What went of this test, which was there `first`, in what is `left`.
    fn lost(&self, first: &[Self], left: &[Self]) -> Option<String> {
        let mut was = first.iter().filter(|t| t.name == self.name).peekable();
        was.peek()?;
        let mut is = left.iter().filter(|t| t.name == self.name).peekable();
        if is.peek().is_none() && !self.name.is_empty() {
            return Some(format!(
                "takes out the test `{}`, or its name",
                cut(&self.name, 160)
            ));
        }
        let (was, is): (Vec<_>, Vec<_>) = (was.collect(), is.collect());
        let is_gone = |a: &&Assertion| {
            was.iter().any(|t| t.says.contains(a))
                && !is.iter().any(|t| t.says.iter().any(|b| a.is_said_by(b)))
                // It may have moved, into a helper or another test.
                && !left.iter().any(|t| t.says.iter().any(|b| a.is_same(b)))
        };
        let gone = self.says.iter().find(is_gone)?;
        Some(format!(
            "takes out what a test asserted: `{}`",
            cut(&gone.text, 160)
        ))
    }
}

/// The name of the test that a line begins, where `attribute` says whether the one before it makes
/// a function a test.
fn begins(line: &str, attribute: bool) -> Option<&str> {
    let line = line.trim_start();
    let line = line.strip_prefix("async ").unwrap_or(line);
    let word = |rest: &'static str| line.strip_prefix(rest)?.split(['(', '<', ':']).next();
    let function = word("def ").filter(|name| name.starts_with("test"));
    let function = function.or_else(|| word("func ").filter(|name| name.starts_with("Test")));
    let function = function.or_else(|| word("fn ").filter(|_| attribute));
    function.or_else(|| {
        let rest = ["it(", "test(", "it.", "test."];
        let rest = rest.iter().find_map(|start| line.strip_prefix(start))?;
        let quote = rest.find(['\'', '"', '`'])?;
        let (sign, name) = rest.get(quote..)?.split_at_checked(1)?;
        name.split(sign).next()
    })
}

fn tests(text: &str) -> Vec<Test> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = vec![Test::default()];
    let mut attribute = false;
    for (at, line) in lines.iter().enumerate() {
        if let Some(name) = begins(line, attribute) {
            found.push(Test {
                name: name.to_owned(),
                says: vec![],
            });
        } else if is_assertion(line)
            && let Some(test) = found.last_mut()
        {
            test.says.push(assertion_at(&lines, at));
        }
        let bare = line.trim_start();
        attribute = bare.starts_with("#[") && (attribute || bare.contains("test"));
    }
    found
}

struct Word {
    text: String,
    is_name: bool,
}

/// The names, numbers, strings and comparisons of a line; other signs say nothing here.
fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let after = rest.get(c.len_utf8()..).unwrap_or_default();
        if matches!(c, '"' | '\'' | '`')
            && let Some((said, left)) = after.split_once(c)
        {
            out.push(Word {
                text: said.to_owned(),
                is_name: false,
            });
            rest = left;
            continue;
        }
        let is_part: fn(char) -> bool = match c {
            '=' | '!' | '<' | '>' => |c| "=!<>".contains(c),
            _ if c.is_ascii_digit() => |c| c.is_alphanumeric() || c == '.' || c == '_',
            _ if c.is_alphabetic() || c == '_' => |c| c.is_alphanumeric() || c == '_',
            _ => {
                rest = after;
                continue;
            }
        };
        let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
        let (word, left) = rest.split_at_checked(end).unwrap_or((rest, ""));
        let starts_a_name = c.is_alphabetic() || c == '_';
        let is_macro = word == "!" && left.starts_with(['(', '[', '{']) && !out.is_empty();
        if !is_macro {
            out.push(Word {
                text: word.to_owned(),
                is_name: starts_a_name && !VALUES.contains(&word.to_lowercase().as_str()),
            });
        }
        rest = left;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assertions(text: &str) -> Vec<Assertion> {
        tests(text).into_iter().flat_map(|test| test.says).collect()
    }

    #[test]
    fn a_file_is_read_test_by_test() {
        for (text, names) in [
            (
                "import x\n  test('a (b)', async () => {\n  it.each([1])(\"c\", () => {",
                vec!["", "a (b)", "c"],
            ),
            (
                "class A:\n    async def test_a(self):\n    def helper(self):\n",
                vec!["", "test_a"],
            ),
            (
                "func TestA(t *testing.T) {\nfunc help() {\n",
                vec!["", "TestA"],
            ),
            (
                "#[tokio::test]\n#[cfg(unix)]\nasync fn it_is(){\nfn help() {",
                vec!["", "it_is"],
            ),
        ] {
            let found = tests(text);
            let found: Vec<&str> = found.iter().map(|test| test.name.as_str()).collect();
            assert_eq!(found, names, "{text}");
        }
    }

    fn is_same(one: &str, other: &str) -> bool {
        let of = |text: &str| assertions(text).pop().unwrap();
        of(one).is_said_by(&of(other))
    }

    #[test]
    fn an_assertion_is_known_again_in_other_words_and_told_from_another() {
        for (one, other) in [
            ("assert_eq!(a, b);", "assert_eq!(b, a);"),
            ("assert_eq!(\n    a,\n    1,\n);", "assert_eq!(a, 1);"),
            (
                "self.assertEqual(r.status, 422)",
                "self.assertEqual(reply.code, 422)",
            ),
            ("expect(a)\n  .toBe('x')", "expect(a).toBe(\"x\")"),
        ] {
            assert!(is_same(one, other), "{one} / {other}");
        }
        for (one, other) in [
            (
                "self.assertEqual(r.status, 422)",
                "self.assertEqual(r.status, 200)",
            ),
            ("assert!(r.is_err());", "assert!(r.is_ok());"),
            ("assert!(ok);", "assert!(!ok);"),
            ("assert a == b", "assert a != b"),
            ("assert x is None", "assert x is y"),
            ("expect(a)\n  .toBe(3)", "expect(a)\n  .toBe(4)"),
            (
                "with self.assertRaises(ValidationError):",
                "with self.assertRaisesRegex(ValidationError, \"cannot be both\"):",
            ),
        ] {
            assert!(!is_same(one, other), "{one} / {other}");
        }
        assert_eq!(assertions("let a = 1;\nself.client.get(x)\n"), []);
    }
}
