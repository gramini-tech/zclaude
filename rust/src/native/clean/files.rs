//! What may never come in, whatever it is for: 05.11 and 11.1.

use std::sync::LazyLock;

use regex::Regex;

use super::{Case, File, Found, Sort, is_prose, pattern};

const UNASKED: Sort = Sort::doubtful("02.35", "document unasked");
const LEFTOVER: Sort = Sort::firm("05.11", "leftover");
const DRAFT: Sort = Sort::firm("05.11", "draft");
const MERGE: Sort = Sort::firm("05.11", "merge mark");
const SECRET: Sort = Sort::firm("11.1", "secret");

/// A document that tells of the work. What the work did stands in the answer and in the commit.
static REPORT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)(?:^|/)(?:[\w-]*(?:summary|implementation|walkthrough|findings|checklist|fix(?:es)?|refactor(?:ing)?|quick_?-?start|changes_?(?:made|summary)?|status|report|verification)[\w-]*)\.(?:md|txt)$",
    )
});
const LEFTOVERS: [&str; 7] = [".bak", ".orig", ".rej", ".swp", "~", ".DS_Store", ".log"];

pub fn unasked(case: &Case<'_>) -> Vec<Found> {
    let new = case
        .files
        .iter()
        .filter(|file| file.is_created && REPORT.is_match(file.path));
    let unasked = new.filter(|file| {
        let name = file.path.rsplit('/').next().unwrap_or_default();
        let stem = name.split('.').next().unwrap_or_default();
        !case.is_asked_for(stem) && !case.asked.contains("document") && !case.asked.contains("docs")
    });
    unasked
        .map(|file| {
            let what = "a document that nobody asked for: what was done belongs in your answer, what a reader needs in the document that is there";
            UNASKED.at(file.path, 1, what)
        })
        .collect()
}

/// Keys as their makers print them: anything else that looks random may be a sum or an id.
static KEYS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"-----BEGIN (?:RSA |EC |OPENSSH |DSA |PGP )?PRIVATE KEY|\b(?:AKIA|ASIA)[0-9A-Z]{16}\b|\bgh[pousr]_[A-Za-z0-9]{36,}\b|\bxox[abposr]-[A-Za-z0-9-]{10,}\b|\bAIza[0-9A-Za-z_\-]{35}\b|\bsk-ant-[A-Za-z0-9_\-]{20,}\b|\bsk-(?:proj-)?[A-Za-z0-9]{32,}\b|\b[rs]k_live_[0-9A-Za-z]{20,}\b",
    )
});
static CONFLICT: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(?:<{7} |={7}$|>{7} )"));

/// What a file is or holds that never goes in.
pub fn never(case: &Case<'_>) -> Vec<Found> {
    let mut all = vec![];
    for file in &case.files {
        if file.is_created && LEFTOVERS.iter().any(|end| file.path.ends_with(end)) {
            let what = "a program left this file behind: take it out";
            all.push(LEFTOVER.at(file.path, 1, what));
        }
        if file.is_created && file.path.starts_with("tmp/") {
            let what = "a draft never reaches git: move it to where it belongs, or leave it out";
            all.push(DRAFT.at(file.path, 1, what));
        }
        for (n, line) in file.written() {
            all.extend(of_a_line(file, n, line.trim_end()));
        }
    }
    all
}

fn of_a_line(file: &File<'_>, n: usize, line: &str) -> Option<Found> {
    let is_title = is_prose(file.path) && line.starts_with('=');
    if CONFLICT.is_match(line) && !is_title {
        let what = "the mark of a merge that was not finished: settle it";
        return Some(MERGE.at(file.path, n, what));
    }
    (KEYS.is_match(line) && !file.is_test).then(|| {
        let what = "this looks like a key: take it out, and have it replaced if it was real";
        SECRET.at(file.path, n, what)
    })
}
