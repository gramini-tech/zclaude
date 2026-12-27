//! 04.26: cases that differ only in their values are one test with a table.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use super::source::{Line, is_rust};
use super::{Case, File, Found, Sort, pattern};

const SAME: Sort = Sort::doubtful("04.26", "tests alike");

/// The first line of a test.
static TEST: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^\s*(?:(?:async )?def test_?\w*\(|(?:pub )?(?:async )?fn \w+\(\s*\)|func Test\w+\(|(?:it|test)\()",
    )
});
static NUMBER: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b\d[\d_.]*\b"));
/// As many as may be alike before they are one.
const ALIKE: usize = 3;

fn indent(line: &Line) -> usize {
    line.code.len() - line.code.trim_start().len()
}

/// What a test does without its name and its values; nothing for one of a single line.
fn body(file: &File<'_>, n: usize) -> Option<String> {
    let first = file.lines.get(n - 1)?;
    let rest = file.lines.iter().skip(n);
    let inside =
        rest.take_while(|line| line.code.trim().is_empty() || indent(line) > indent(first));
    let code: Vec<&str> = inside
        .map(|l| l.code.trim())
        .filter(|c| !c.is_empty())
        .collect();
    let same = NUMBER
        .replace_all(&code.join("\n"), "0")
        .replace('\'', "\"");
    (code.len() > 1).then_some(same)
}

pub fn same_but_for_values(case: &Case<'_>) -> Vec<Found> {
    let mut found = vec![];
    for file in case
        .files
        .iter()
        .filter(|file| file.is_test || is_rust(file.path))
    {
        let mut alike: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (n, line) in file.added().filter(|(_, line)| TEST.is_match(&line.code)) {
            let above = file
                .lines
                .get(n.wrapping_sub(2))
                .map_or("", |l| l.code.trim());
            if line.code.trim_start().contains("fn ") && !above.starts_with("#[") {
                continue;
            }
            if let Some(body) = body(file, n) {
                alike.entry(body).or_default().push(n);
            }
        }
        let many = alike.into_values().filter(|at| at.len() >= ALIKE);
        found.extend(many.map(|at| {
            let lines: Vec<String> = at.iter().map(usize::to_string).collect();
            let what = format!(
                "{} tests differ only in their values (lines {}): make them one with a table",
                at.len(),
                lines.join(", ")
            );
            SAME.at(file.path, at.first().copied().unwrap_or(1), what)
        }));
    }
    found
}
