//! `project.toml`: how cdeck and its tools treat a project. In `.cdeck/`, or where cdeck keeps it for
//! a project that has none. One `name = value` a line; what stands in a table belongs to whoever reads
//! that table.

use std::io;
use std::path::Path;

use super::Places;

pub const FILE: &str = "project.toml";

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

/// What stands in the table `name` of `text`, or before its first table: each name with its value as
/// written, without comments, and an array on one line. `None`: there is no such table.
#[must_use]
pub fn table(text: &str, name: Option<&str>) -> Option<Vec<(String, String)>> {
    let mut lines = text.lines().map(|line| without_comment(line).trim());
    if let Some(name) = name {
        lines.find(|line| *line == format!("[{name}]"))?;
    }
    let mut all = Vec::new();
    while let Some(line) = lines.next().filter(|line| !line.starts_with('[')) {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let mut value = value.trim().to_owned();
        while value.starts_with('[') && !value.ends_with(']') {
            let Some(more) = lines.next() else { break };
            value.push_str(more);
        }
        all.push((key.trim().to_owned(), value));
    }
    Some(all)
}

fn without_comment(line: &str) -> &str {
    let mut quoted = false;
    let end = line.char_indices().find(|(_, c)| {
        quoted ^= *c == '"';
        *c == '#' && !quoted
    });
    end.map_or(line, |(at, _)| line.get(..at).unwrap_or(line))
}

/// The texts of an array.
#[must_use]
pub fn words(array: &str) -> Vec<String> {
    let texts = array.split('"').skip(1).step_by(2);
    texts.map(str::to_owned).collect()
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
