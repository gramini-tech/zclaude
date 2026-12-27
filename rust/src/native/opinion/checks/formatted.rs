//! 02.25: a formatter that writes files which this work has not touched.

use super::{Note, SHOWN};
use crate::native::command::parts;
use crate::native::opinion::{Step, Wants, Work, words};

/// Whether a part of a command lays files out anew.
pub fn formats(part: &str) -> bool {
    let all = words(part);
    let has = |word: &str| all.iter().any(|w| w == word);
    let mut all = all.iter().map(String::as_str);
    let mut program = all.next();
    if matches!(program, Some("npx" | "bunx" | "uvx" | "uv" | "pnpm")) {
        program = all.find(|w| !w.starts_with('-') && !matches!(*w, "run" | "exec"));
    }
    match program {
        Some("cargo" | "dart" | "go" | "deno") => (has("fmt") || has("format")) && !has("--check"),
        Some("rustfmt" | "black" | "isort") => !has("--check"),
        Some("ruff") => (has("format") && !has("--check")) || has("--fix"),
        Some("prettier" | "biome") => has("--write") || has("-w"),
        Some("eslint") => has("--fix"),
        Some("gofmt" | "goimports" | "shfmt") => has("-w"),
        Some("clang-format") => has("-i"),
        _ => false,
    }
}

/// A formatter wrote files that this work had not changed.
pub fn others(work: &Work<'_>, now: &Step<'_>) -> Option<Note> {
    let command = now.command()?;
    if !parts(command).iter().any(|part| formats(part)) {
        return None;
    }
    let ours = |path: &str| {
        let mut touched = work.steps().iter().flat_map(|s| s.touched);
        touched.any(|t| t.path == path)
    };
    let others = now.touched.iter().filter(|t| !ours(&t.path));
    let others: Vec<String> = others.map(|t| t.path.clone()).collect();
    let count = match others.len() {
        0 => return None,
        1 => "a file".to_owned(),
        n => format!("{n} files"),
    };
    let shown: Vec<&str> = others.iter().take(SHOWN).map(String::as_str).collect();
    let text = format!(
        "the formatter changed {count} that this work had not touched ({}): take that back, and name your own files to it.",
        shown.join(", ")
    );
    Some(Note::new("02.25", Wants::Change, others, text))
}
