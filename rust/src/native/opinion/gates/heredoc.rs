//! Heredocs that only feed data: their bodies are text, and no command.

use super::line::SHELLS;

/// The text without the bodies of heredocs that neither a shell nor one of `readers` is given.
pub(super) fn without_data(text: &str, readers: &[&str]) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept = String::new();
    let mut next = 0;
    while let Some(line) = lines.get(next) {
        kept.push_str(line);
        kept.push('\n');
        next += 1;
        let Some(end) = data_until(line, readers) else {
            continue;
        };
        let body = lines.get(next..).unwrap_or_default();
        if let Some(length) = body.iter().position(|l| l.trim() == end) {
            next += length + 1;
        }
    }
    kept
}

/// The word that ends the heredoc a line opens, where its body is data.
fn data_until<'a>(line: &'a str, readers: &[&str]) -> Option<&'a str> {
    let (head, rest) = line.split_once("<<")?;
    let mut head_words = head.split(|c: char| c.is_whitespace() || "|&;(".contains(c));
    let is_run = head_words.any(|w| w == "ssh" || SHELLS.contains(&w) || readers.contains(&w));
    if is_run || rest.starts_with('<') {
        return None;
    }
    let rest = rest.trim_start_matches('-').trim_start();
    let rest = rest.trim_start_matches(['"', '\'', '\\']);
    let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_');
    let word = rest.get(..end.unwrap_or(rest.len()))?;
    (!word.is_empty()).then_some(word)
}
