//! What a playbook reads in Markdown: sections, tables and the files that a text names.

const fn level(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut at = 0;
    while at < bytes.len() && matches!(bytes.split_at(at).1.first(), Some(b'#')) {
        at += 1;
    }
    if at > 0 && matches!(bytes.split_at(at).1.first(), Some(b' ')) {
        Some(at)
    } else {
        None
    }
}

/// The lines, by number, from the heading that starts with `name` to the next of its level.
pub(super) fn span(text: &str, name: &str) -> Option<std::ops::Range<usize>> {
    let title = |line: &str| line.trim_start_matches('#').trim_start().starts_with(name);
    let mut lines = text.lines().enumerate();
    let (start, depth) = lines.find_map(|(n, l)| Some((n, level(l).filter(|_| title(l))?)))?;
    let end = lines.find(|(_, l)| level(l).is_some_and(|of| of <= depth));
    Some(start..end.map_or(text.lines().count(), |(n, _)| n))
}

pub(super) fn section(text: &str, name: &str) -> Option<String> {
    let span = span(text, name)?;
    let lines: Vec<&str> = text.lines().skip(span.start).take(span.len()).collect();
    Some(lines.join("\n").trim_end().to_owned())
}

/// The rows of the first table in `text`: its header first, without the rule row.
pub(super) fn table(text: &str) -> Vec<Vec<String>> {
    let is_rule = |row: &Vec<String>| {
        let mut cells = row.iter();
        cells.all(|c| c.chars().all(|c| matches!(c, '-' | ':')))
    };
    text.lines()
        .map(str::trim)
        .skip_while(|l| !l.starts_with('|'))
        .take_while(|l| l.starts_with('|'))
        .map(|l| {
            let inner = l.strip_prefix('|').unwrap_or(l);
            let inner = inner.strip_suffix('|').unwrap_or(inner);
            let cells = inner.split('|').map(|c| c.trim().to_owned());
            cells.collect::<Vec<_>>()
        })
        .filter(|row| !is_rule(row))
        .collect()
}

/// The words of a text that name a file: with a `/`, or ending like one.
pub(super) fn paths_in(text: &str) -> Vec<String> {
    let is_mark = |c: char| "`\"'()[]".contains(c);
    let mut found: Vec<String> = text
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '|'))
        .map(|t| t.trim_start_matches(is_mark))
        .map(|t| t.trim_end_matches(|c| is_mark(c) || matches!(c, '.' | ':')))
        .filter(|t| !t.is_empty() && !t.starts_with('-') && !t.contains("://"))
        .filter(|t| !t.contains(['*', '{', '}', '<', '>', '$']))
        .filter(|t| t.contains('/') || has_ending(t))
        .map(str::to_owned)
        .collect();
    found.sort();
    found.dedup();
    found
}

pub(super) fn has_ending(word: &str) -> bool {
    let name = word.rsplit('/').next().unwrap_or(word);
    let parts = name.rsplit_once('.');
    parts.is_some_and(|(stem, end)| {
        stem.len() > 1 && (1..=8).contains(&end.len()) && end.chars().all(char::is_alphabetic)
    })
}
