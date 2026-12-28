//! 02.7: a value that means something has a name and one home, and a setting is there because it was
//! asked for.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use super::source::{Line, names};
use super::{Case, File, Found, Sort, cut, pattern, product};

const PLACE: Sort = Sort::firm("02.7", "a machine's place");
const AGAIN: Sort = Sort::doubtful("02.7", "a value again");
const SETTING: Sort = Sort::doubtful("02.35", "a setting unasked");

/// A place on one person's machine.
static HOME: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(?:/Users/[a-z][\w.-]+/|/home/[a-z][\w.-]+/|[A-Z]:\\+Users\\+\w)"));
/// Folders under a home that belong to a container, not to a person.
const NOBODY: [&str; 5] = [
    "/home/user/",
    "/home/node/",
    "/home/app/",
    "/home/me/",
    "/Users/me/",
];

pub fn places(case: &Case<'_>) -> Vec<Found> {
    let all = product(case).flat_map(|file| {
        let lines = file.added().flat_map(|(n, line)| line.values.iter().map(move |v| (n, v)));
        let personal = lines.filter(|(_, value)| {
            HOME.is_match(value) && !NOBODY.iter().any(|start| value.starts_with(start))
        });
        personal.map(|(n, value)| {
            let what = format!(
                "`{}` is a place on one machine: take it from a setting, an argument or the running system",
                cut(value)
            );
            PLACE.at(file.path, n, what)
        })
    });
    all.collect()
}

/// So long, a text that stands there twice is one fact in two places.
const LONG: usize = 24;
/// As often a number may stand in new code before it needs a name.
const OFTEN: usize = 3;

/// Whether a line gives its value a name.
fn is_named(line: &Line) -> bool {
    let code = line.code.trim_start();
    let starts = [
        "const ",
        "static ",
        "final ",
        "pub const ",
        "pub static ",
        "export const ",
        "readonly ",
    ];
    let first = names(code).next().unwrap_or_default();
    let is_loud = first.len() > 1 && !first.chars().any(char::is_lowercase) && code.contains('=');
    starts.iter().any(|start| code.starts_with(start)) || is_loud
}

fn is_taken_in(line: &Line) -> bool {
    let code = line.code.trim_start();
    [
        "import", "from ", "use ", "package ", "export *", "export {", "}", "#[",
    ]
    .iter()
    .any(|start| code.starts_with(start))
        || code.contains("require(")
}

/// What stands behind a field of a Go struct: `json:"id" gorm:"index"`. The language takes only the
/// text itself there, so it cannot have a name, and sharing it would change the type.
static TAG: LazyLock<Regex> = LazyLock::new(|| pattern(r#"^(?:\s*\w+:"[^"]*")+\s*$"#));

/// A power of ten, such as 1000 or 100.0.
fn is_round(number: &str) -> bool {
    let mut digits = number.chars().filter(char::is_ascii_digit);
    digits.next() == Some('1') && digits.all(|c| c == '0')
}

/// Numbers of four digits or more that are written in code.
fn numbers(code: &str) -> impl Iterator<Item = &str> {
    let words = code.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '$'));
    words.filter(|word| {
        let digits = word.chars().filter(char::is_ascii_digit).count();
        let is_number = word.starts_with(|c: char| c.is_ascii_digit())
            && word
                .chars()
                .all(|c| c.is_ascii_digit() || c == '_' || c == '.');
        is_number && !is_round(word) && digits >= 4
    })
}

/// A long text or a number that new code writes again and again.
pub fn twice(case: &Case<'_>) -> Vec<Found> {
    let files = product(case);
    let all = files.flat_map(|file| {
        let again = written(file)
            .into_iter()
            .filter(|(value, at)| is_again(file, value, at));
        again.map(|(value, at)| {
            let what = format!(
                "`{}` is written in {} places here: give it one name and use that",
                cut(value),
                at.len()
            );
            AGAIN.at(file.path, at.first().copied().unwrap_or(1), what)
        })
    });
    all.collect()
}

/// The long texts and the numbers in new code, each with its lines.
fn written<'a>(file: &'a File<'_>) -> BTreeMap<&'a str, Vec<usize>> {
    let mut seen: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    let lines = file
        .added()
        .filter(|(_, line)| !is_taken_in(line) && !is_named(line));
    for (n, line) in lines {
        let long = line.values.iter().map(String::as_str);
        let long =
            long.filter(|v| v.chars().count() >= LONG && !v.contains('\n') && !TAG.is_match(v));
        for value in long.chain(numbers(&line.code)) {
            let at = seen.entry(value).or_default();
            if at.last() != Some(&n) {
                at.push(n);
            }
        }
    }
    seen
}

fn is_again(file: &File<'_>, value: &str, at: &[usize]) -> bool {
    // A name stands wherever it is used, and is one already.
    let is_name = !value.contains([' ', '/']);
    at.len() >= if is_name { OFTEN } else { 2 } && !is_table(file, at)
}

/// Rows of one table say the same on purpose: lines side by side that begin alike.
fn is_table(file: &File<'_>, at: &[usize]) -> bool {
    let (Some(first), Some(last)) = (at.first(), at.last()) else {
        return false;
    };
    last - first < at.len() * 2
        && at.iter().all(|n| {
            let line = file.lines.get(n - 1).map(|l| l.code.trim());
            line.is_some_and(|l| l.ends_with([',', '(', '[', '{', ']', '}']))
        })
}

/// What reads a setting from outside, up to the name in its first string.
const READS: [&str; 9] = [
    "os.environ",
    "os.getenv(",
    "environ.get(",
    "process.env[",
    "os.Getenv(",
    "os.LookupEnv(",
    "env::var(",
    "env::var_os(",
    "System.getenv(",
];

/// A setting that the request does not name and that nothing else here knows.
pub fn knobs(case: &Case<'_>) -> Vec<Found> {
    let read: Vec<(&File<'_>, usize, &str)> = product(case)
        .flat_map(|file| settings_in(file).map(move |(n, name)| (file, n, name)))
        .collect();
    let alone = case.alone(read.iter().map(|(_, _, name)| *name));
    let unasked = read.into_iter().filter(|(_, _, name)| alone.contains(name));
    unasked
        .map(|(file, n, name)| {
            let what = format!(
                "`{name}` is a setting that nobody asked for and nothing else names: take it out, or use the one there is"
            );
            SETTING.at(file.path, n, what)
        })
        .collect()
}

/// The settings that new lines read and that the file did not name before.
fn settings_in<'a>(file: &'a File<'_>) -> impl Iterator<Item = (usize, &'a str)> {
    let all = file.added().flat_map(|(n, line)| {
        let reads = READS.iter().any(|reads| line.code.contains(reads));
        let quoted = line
            .values
            .iter()
            .map(String::as_str)
            .filter(move |_| reads);
        let dotted = line.code.split("process.env.").skip(1);
        let dotted = dotted.filter_map(|rest| names(rest).next());
        quoted.chain(dotted).map(move |name| (n, name))
    });
    let is_new = |name: &str| !file.was.iter().any(|line| line.code.contains(name));
    all.filter(move |(_, name)| is_setting(name) && is_new(name))
}

/// Settings that the system, a language or its tools define.
const KNOWN: [&str; 20] = [
    "CFLAGS",
    "COLORTERM",
    "COLUMNS",
    "DISPLAY",
    "EDITOR",
    "HOME",
    "HOSTNAME",
    "LANG",
    "LDFLAGS",
    "LOGNAME",
    "NODE_ENV",
    "NO_COLOR",
    "PAGER",
    "PATH",
    "SHELL",
    "TERM",
    "TMPDIR",
    "USER",
    "USERPROFILE",
    "VIRTUAL_ENV",
];
const KNOWN_STARTS: [&str; 6] = ["CARGO_", "GIT_", "GO", "LC_", "PYTHON", "XDG_"];

fn is_setting(name: &str) -> bool {
    name.len() > 3
        && !KNOWN.contains(&name)
        && !KNOWN_STARTS.iter().any(|start| name.starts_with(start))
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}
