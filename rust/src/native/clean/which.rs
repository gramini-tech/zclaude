//! What sort of file it is, by its place and its first lines.

use std::sync::LazyLock;

use regex::Regex;

use super::{File, pattern};

/// Whether a file holds tests, or what they need.
#[must_use]
pub fn is_test(path: &str) -> bool {
    const FOLDERS: [&str; 10] = [
        "/tests/",
        "/test/",
        "/testdata/",
        "/__tests__/",
        "/spec/",
        "/_test/",
        "/fixtures/",
        "/testkit/",
        "/benches/",
        "/examples/",
    ];
    const NAMES: [&str; 6] = [
        "_test.",
        "_tests.",
        ".test.",
        ".spec.",
        "testkit.",
        "conftest.",
    ];
    let path = format!("/{}", path.to_lowercase());
    let name = path.rsplit('/').next().unwrap_or_default();
    FOLDERS.iter().any(|folder| path.contains(folder))
        || NAMES.iter().any(|part| name.contains(part))
        || name.starts_with("test_")
        || name.starts_with("tests.")
        || name.starts_with("test.")
}

/// Whether a file is a text for people.
#[must_use]
pub fn is_prose(path: &str) -> bool {
    let end = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'));
    end.is_some_and(|(_, end)| ["md", "txt", "rst", "adoc"].contains(&end.to_lowercase().as_str()))
}

/// Written by a program, or somebody else's: by its place, or by its own words.
pub(super) fn is_made(file: &File<'_>) -> bool {
    const PARTS: [&str; 10] = [
        ".generated.",
        "_generated.",
        "_pb2.",
        ".pb.",
        "/generated/",
        "/vendor/",
        "/node_modules/",
        "/dist/",
        ".min.",
        "/third_party/",
    ];
    /// Such words stand above the code.
    const HEAD: usize = 10;
    static MARK: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"Code generated .*DO NOT EDIT|@generated\b"));
    let path = format!("/{}", file.path);
    PARTS.iter().any(|part| path.contains(part))
        || file.text.iter().take(HEAD).any(|line| MARK.is_match(line))
}
