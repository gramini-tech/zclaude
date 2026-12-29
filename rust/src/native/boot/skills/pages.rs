//! Where the pages of skills and commands are in a folder, and what each is called.

use std::path::{Path, PathBuf};

use crate::native::boot::markdown_in;

fn name_of(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// The skill that the folder is, or those in it.
#[must_use]
pub fn skills_in(folder: &Path) -> Vec<(String, PathBuf)> {
    let page = folder.join("SKILL.md");
    if page.is_file() {
        return vec![(name_of(folder), page)];
    }
    let inner = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let pages = inner.map(|entry| (name_of(&entry.path()), entry.path().join("SKILL.md")));
    pages.filter(|(_, page)| page.is_file()).collect()
}

/// The command that the file is, or those in the folder and below it, as `folder:name`.
#[must_use]
pub fn commands_in(at: &Path) -> Vec<(String, PathBuf)> {
    if at.is_file() {
        return vec![(name_of(&at.with_extension("")), at.to_owned())];
    }
    let named = |path: PathBuf| {
        let inside = path.strip_prefix(at).unwrap_or(&path).with_extension("");
        let names: Vec<_> = inside.iter().map(|p| p.to_string_lossy()).collect();
        (names.join(":"), path)
    };
    markdown_in(at).into_iter().map(named).collect()
}
