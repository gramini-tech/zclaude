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
    let header = name.map_or_else(String::new, |name| format!("[{name}]"));
    let mut all = sections(text).into_iter();
    all.find(|(at, _)| *at == header)
        .map(|(_, entries)| entries)
}

/// The tables of the array `name`, each as [`table`] gives one.
#[must_use]
pub fn rows(text: &str, name: &str) -> Vec<Vec<(String, String)>> {
    let header = format!("[[{name}]]");
    let all = sections(text).into_iter();
    all.filter(|(at, _)| *at == header)
        .map(|(_, entries)| entries)
        .collect()
}

/// Every table under its heading; what stands before the first one has none.
fn sections(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut lines = text.lines().map(|line| without_comment(line).trim());
    let mut all = vec![(String::new(), Vec::new())];
    while let Some(line) = lines.next() {
        if line.starts_with('[') {
            all.push((line.to_owned(), Vec::new()));
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let mut value = value.trim().to_owned();
        while value.starts_with('[') && !value.ends_with(']') {
            let Some(more) = lines.next() else { break };
            value.push_str(more);
        }
        if let Some((_, entries)) = all.last_mut() {
            entries.push((key.trim().to_owned(), value));
        }
    }
    all
}

fn without_comment(line: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    for (at, c) in line.char_indices() {
        match quote {
            Some(open) if c == open && !escaped => quote = None,
            Some(open) => escaped = open == '"' && c == '\\' && !escaped,
            None if c == '#' => return line.get(..at).unwrap_or(line),
            None if c == '"' || c == '\'' => quote = Some(c),
            None => {}
        }
    }
    line
}

/// The texts in a value: `"a"` with its escapes, `'a'` as written.
#[must_use]
pub fn words(array: &str) -> Vec<String> {
    let mut all = Vec::new();
    let mut chars = array.chars();
    while let Some(quote) = chars.by_ref().find(|c| *c == '"' || *c == '\'') {
        let mut text = String::new();
        while let Some(c) = chars.next().filter(|c| *c != quote) {
            match c {
                '\\' if quote == '"' => text.extend(chars.next().map(escaped)),
                c => text.push(c),
            }
        }
        all.push(text);
    }
    all
}

const fn escaped(c: char) -> char {
    match c {
        'n' => '\n',
        't' => '\t',
        other => other,
    }
}

/// The text a value stands for, or the value itself where it is no text.
#[must_use]
pub fn text(value: &str) -> String {
    let first = words(value).into_iter().next();
    first.unwrap_or_else(|| value.to_owned())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_and_their_arrays_are_read_as_written() {
        let toml = "a = 1 # one\nb = [\"x\",\n 'y#z']\n[[ban]]\nid = \"p\"\npattern = 'a\\s+b'\n[t]\nc = \"q\\\"#\" # no\n[[ban]]\nid = \"r\"\n";
        let top = table(toml, None).unwrap();
        assert_eq!(top[0], ("a".to_owned(), "1".to_owned()));
        assert_eq!(words(&top[1].1), ["x", "y#z"]);
        let bans = rows(toml, "ban");
        assert_eq!(bans.len(), 2);
        assert_eq!(text(&bans[0][1].1), r"a\s+b");
        assert_eq!(text(&table(toml, Some("t")).unwrap()[0].1), "q\"#");
        assert_eq!(table(toml, Some("none")), None);
    }
}
