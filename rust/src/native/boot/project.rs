//! `project.toml`: how cdeck and its tools treat a project. In `.cdeck/`, or where cdeck keeps it for
//! a project that has none. One `name = value` a line; what stands in a table is not ours.

use std::io;
use std::path::Path;

use super::Places;

const FILE: &str = "project.toml";

/// The value of a setting, without its comment and quotes.
#[must_use]
pub fn read(folder: &Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(folder.join(FILE)).ok()?;
    let top = text
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with('['));
    top.filter_map(|line| line.split_once('='))
        .find(|(key, _)| key.trim() == name)
        .map(|(_, value)| value.split('#').next().unwrap_or_default().trim())
        .map(|value| value.trim_matches('"').to_owned())
}

/// The project's own word, else what cdeck keeps for it.
#[must_use]
pub fn find(at: &Places, name: &str) -> Option<String> {
    [at.root.join(".cdeck"), at.kept()]
        .iter()
        .find_map(|folder| read(folder, name))
}

/// Set one; every other line stays.
pub fn set(folder: &Path, name: &str, value: &str) -> io::Result<()> {
    let at = folder.join(FILE);
    let old = std::fs::read_to_string(&at).unwrap_or_default();
    let mut in_table = false;
    let rest = old.lines().filter(|line| {
        in_table |= line.trim().starts_with('[');
        let key = line.split_once('=').map(|(key, _)| key.trim());
        in_table || key != Some(name)
    });
    let mut new = format!("{name} = {value}\n");
    for line in rest {
        new.push_str(line);
        new.push('\n');
    }
    crate::model::store::write_text_atomic(&at, &new, 0o644)
}
