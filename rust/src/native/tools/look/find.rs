//! Search: the lines that match a pattern, and what they are part of.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ignore::WalkState;
use regex::bytes::{Regex, RegexBuilder};

use super::ops::FindOp;
use super::read::push_line;
use super::{Cx, FOUND_MAX, Seen, plain, shown_path, walk};
use crate::native::code::{Lines, NAMES, Part, Question, ending};
use crate::session::block::Block;

/// So many files of a call get names: whoever finds more narrows the search first.
const NAMED_FILES: usize = 40;
/// What the way to the daemon and back takes at most.
const ON_THE_WAY: Duration = Duration::from_millis(100);

/// One file's matches, as lines.
struct Found {
    path: PathBuf,
    name: String,
    lines: Vec<(u64, bool, String)>,
    matches: usize,
    /// What its matching lines are part of, as far as a language server says so.
    parts: HashMap<u64, String>,
}

impl Found {
    /// What `pattern` finds in a file, with `around` lines beside each match.
    fn of(
        path: &Path,
        name: String,
        pattern: &Regex,
        around: u64,
    ) -> std::io::Result<Option<Self>> {
        let shown = |matches: Vec<u64>| {
            let mut reader = BufReader::new(File::open(path)?);
            Ok(Self {
                path: path.to_owned(),
                name,
                lines: with_lines_around(&mut reader, &matches, around)?,
                matches: matches.len(),
                parts: HashMap::new(),
            })
        };
        let matches = matching(&mut File::open(path)?, pattern, FOUND_MAX)?;
        let matches = Some(matches).filter(|all| !all.is_empty());
        matches.map(shown).transpose()
    }

    /// What `line` is part of, unless that is `said` already. A line beside a match has no part.
    fn heading<'a>(&'a self, line: u64, said: &mut Option<&'a str>) -> String {
        let its = self.parts.get(&line).map(String::as_str);
        let new = its.filter(|its| *said != Some(its));
        *said = its.or(*said);
        new.map_or_else(String::new, |name| format!("[in {name}]\n"))
    }
}

/// What a search found, before it is said.
pub(super) struct Hits {
    note: &'static str,
    files: Vec<Found>,
    /// So many matches are shown.
    max: usize,
}

/// How much of a file is searched at once; a longer line is searched whole.
const PIECE: usize = 1024 * 1024;

/// The numbers of the lines that match, at most `max`, up to the first zero byte.
fn matching(reader: &mut impl Read, pattern: &Regex, max: usize) -> std::io::Result<Vec<u64>> {
    let mut found = Vec::new();
    let mut piece = Vec::new();
    let mut before = 0;
    loop {
        let kept = piece.len();
        let read = reader.by_ref().take(PIECE as u64).read_to_end(&mut piece)?;
        let new = piece.get(kept..).unwrap_or_default();
        let is_last = read < PIECE || new.contains(&0);
        // Whole lines only; what is after the last of them is searched with what follows it.
        let whole = if is_last {
            piece.iter().position(|b| *b == 0).unwrap_or(piece.len())
        } else {
            new.iter()
                .rposition(|b| *b == b'\n')
                .map_or(0, |at| kept + at + 1)
        };
        let text = piece.get(..whole).unwrap_or_default();
        let count = |part: Option<&[u8]>| {
            let newlines = part.unwrap_or_default().iter().filter(|b| **b == b'\n');
            newlines.count() as u64
        };
        let (mut at, mut line) = (0, before + 1);
        while let Some(hit) = pattern.find_at(text, at) {
            line += count(text.get(at..hit.start()));
            let start = text
                .get(..hit.start())
                .and_then(|t| t.iter().rposition(|b| *b == b'\n'))
                .map_or(0, |n| n + 1);
            let rest = text.get(start..).unwrap_or_default();
            let end = rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len());
            // A match can start here and end lines later: it counts when the line has one alone.
            if start < text.len() && pattern.is_match(rest.get(..end).unwrap_or_default()) {
                found.push(line);
                if found.len() == max {
                    return Ok(found);
                }
            }
            at = start + end + 1;
            line += 1;
            if at >= text.len() {
                break;
            }
        }
        if is_last {
            return Ok(found);
        }
        before += count(Some(text));
        piece.drain(..whole);
    }
}

/// These lines of a file, with `around` lines before and after each.
fn with_lines_around(
    reader: &mut impl std::io::BufRead,
    matches: &[u64],
    around: u64,
) -> std::io::Result<Vec<(u64, bool, String)>> {
    let mut lines = Vec::new();
    let mut bytes = Vec::new();
    let mut next = matches.iter().copied().peekable();
    let mut last = None;
    for number in 1.. {
        // The match before this line and the one at or after it say whether it is shown.
        while let Some(at) = next.next_if(|at| *at < number) {
            last = Some(at);
        }
        let follows = last.is_some_and(|at: u64| number <= at + around);
        if next.peek().is_none() && !follows {
            break;
        }
        bytes.clear();
        if reader.read_until(b'\n', &mut bytes)? == 0 {
            break;
        }
        let is_match = next.peek() == Some(&number);
        if follows || next.peek().is_some_and(|at| *at <= number + around) {
            let mut text = String::new();
            push_line(
                &mut text,
                String::from_utf8_lossy(&bytes).trim_end_matches(['\n', '\r']),
            );
            lines.push((number, is_match, text));
        }
    }
    Ok(lines)
}

/// The pattern, and whether it was taken as text: models often search for code as it is written.
fn pattern_of(words: &str) -> Result<(Regex, bool), String> {
    let build = |words: &str| RegexBuilder::new(words).multi_line(true).crlf(true).build();
    match build(words) {
        Ok(pattern) => Ok((pattern, false)),
        Err(_) => build(&regex::escape(words))
            .map(|pattern| (pattern, true))
            .map_err(|e| format!("the pattern: {e}")),
    }
}

pub(super) fn search(
    op: &FindOp,
    words: &str,
    root: &Path,
    is_pile: bool,
    max: usize,
    cx: &Cx,
) -> Result<Seen, String> {
    let (pattern, as_text) = pattern_of(words)?;
    let around = op.around.unwrap_or(0).min(20) as u64;
    let total = AtomicUsize::new(0);
    let all: Mutex<Vec<Found>> = Mutex::new(Vec::new());
    let in_file = |path: &Path| -> std::io::Result<()> {
        let name = match &op.within {
            Some(name) if is_pile => name.clone(),
            _ => shown_path(&cx.cwd, path),
        };
        if let Some(found) = Found::of(path, name, &pattern, around)? {
            total.fetch_add(found.matches, Ordering::Relaxed);
            let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
            all.push(found);
        }
        Ok(())
    };
    walk(root, op.glob.as_deref(), cx)?.build_parallel().run(|| {
        Box::new(|entry| {
            if total.load(Ordering::Relaxed) >= FOUND_MAX || cx.cancel.is_cancelled() {
                return WalkState::Quit;
            }
            if let Ok(entry) = entry
                && entry.file_type().is_some_and(|t| t.is_file())
                && let Err(error) = in_file(entry.path())
            {
                tracing::debug!(path = %entry.path().display(), %error, "a file is not searched");
            }
            WalkState::Continue
        })
    });
    let mut all = all.into_inner().unwrap_or_else(PoisonError::into_inner);
    let note = if as_text {
        "[not a regular expression, so it was searched as text]\n"
    } else {
        ""
    };
    if all.is_empty() {
        let nothing = format!("{note}Nothing matches {words:?}.");
        return Ok(Seen::Shown(Block::text(nothing)));
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Seen::Found(Hits {
        note,
        files: all,
        max,
    }))
}

impl Hits {
    /// The matches that are shown, by file; `None` where nobody would know what they are part of.
    fn asks(&self, known: &BTreeSet<String>) -> Vec<Lines> {
        let mut left = self.max;
        let mut lines = |found: &Found| {
            let matches = found.lines.iter().filter(|(_, is_match, _)| *is_match);
            let lines: Vec<u64> = matches.map(|(line, ..)| *line).take(left).collect();
            left -= lines.len();
            lines
        };
        let all = self.files.iter().map(|found| (found, lines(found)));
        let is_known = |path: &Path| ending(path).is_some_and(|its| known.contains(&its));
        all.filter(|(found, lines)| !lines.is_empty() && is_known(&found.path))
            .take(NAMED_FILES)
            .map(|(found, lines)| Lines {
                path: found.path.clone(),
                lines,
            })
            .collect()
    }

    fn take(&mut self, parts: &[Part]) {
        for part in parts {
            let file = self.files.iter_mut().find(|found| found.path == part.path);
            if let Some(file) = file {
                file.parts.insert(part.line, part.name.clone());
            }
        }
    }

    pub(super) fn say(&self) -> Block {
        plain(format!("{}{}", self.note, say_found(&self.files, self.max)))
    }
}

/// Learn what the matches of a call are part of, from a language server that has the time to say so.
pub(super) async fn name(seen: &mut [Result<Seen, String>], cx: &Cx) {
    let laws = cx.gate.laws();
    if laws.code.is_empty() {
        return;
    }
    let mut hits: Vec<&mut Hits> = seen
        .iter_mut()
        .filter_map(|one| match one {
            Ok(Seen::Found(hits)) => Some(hits),
            _ => None,
        })
        .collect();
    let files: Vec<Lines> = hits.iter().flat_map(|one| one.asks(&laws.code)).collect();
    if files.is_empty() {
        return;
    }
    let (own, asks) = (&cx.journal.opened().id, Question::Names { files });
    let said = cx.team.knows(own, &asks, NAMES + ON_THE_WAY).await;
    let parts: Vec<Part> = said
        .and_then(|said| serde_json::from_value(said).ok())
        .unwrap_or_default();
    for one in &mut hits {
        one.take(&parts);
    }
}

/// File by file; a line of a match is `12:`, one around it `12-`. What matches are part of is said once
/// for those that follow each other.
fn say_found(all: &[Found], max: usize) -> String {
    use std::fmt::Write as _;
    let matches: usize = all.iter().map(|f| f.matches).sum();
    let mut out = String::new();
    let mut shown = 0;
    'files: for found in all {
        let _ = writeln!(out, "{}", found.name);
        let mut last = None;
        let mut part = None;
        for (line, is_match, text) in &found.lines {
            if *is_match {
                if shown == max {
                    break 'files;
                }
                shown += 1;
            }
            if last.is_some_and(|last| *line > last + 1) && found.lines.len() > found.matches {
                out.push_str("--\n");
            }
            last = Some(*line);
            out.push_str(&found.heading(*line, &mut part));
            let _ = write!(out, "{line}{}{text}", if *is_match { ':' } else { '-' });
        }
    }
    if matches > shown {
        let _ = write!(
            out,
            "[{} more matches, {} files in all: narrow the search or raise `max`]",
            matches - shown,
            all.len()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_finds_the_lines_wherever_a_file_is_cut_into_pieces() {
        let pattern = |p: &str| pattern_of(p).unwrap().0;
        let found = |text: &[u8], p: &str| matching(&mut &text[..], &pattern(p), 9).unwrap();
        assert_eq!(found(b"a\nb\n\na", "^a$"), [1, 4]);
        assert_eq!(found(b"a\r\nb a\r\n", "a$"), [1, 2], "written on Windows");
        assert_eq!(
            found(b"x a\nb\na b\n", r"a\s+b"),
            [3],
            "within one line only"
        );
        assert_eq!(found(b"a\nb\n", "$"), [1, 2]);
        assert_eq!(found(b"", "^"), [0u64; 0]);
        assert_eq!(found(b"a\n\0\na\n", "a"), [1], "not past what is no text");
        let mut long = "word\n".repeat(PIECE / 5 * 2);
        long.push_str("the end");
        let lines = PIECE as u64 / 5 * 2;
        assert_eq!(found(long.as_bytes(), "end"), [lines + 1]);
        let one = format!("{}end\nend", "x".repeat(PIECE + 9));
        assert_eq!(
            found(one.as_bytes(), "end$"),
            [1, 2],
            "a line longer than a piece"
        );
        let around = with_lines_around(&mut &b"1\n2\n3\n4\n5\n6\n7\n"[..], &[2, 5], 1).unwrap();
        let shown: Vec<(u64, bool)> = around.iter().map(|(n, is, _)| (*n, *is)).collect();
        assert_eq!(
            shown,
            [
                (1, false),
                (2, true),
                (3, false),
                (4, false),
                (5, true),
                (6, false)
            ]
        );
    }

    #[test]
    fn what_matches_are_part_of_stands_once_before_those_that_follow_each_other() {
        let line = |n: u64| (n, true, format!("x{n}\n"));
        let file = |name: &str, lines: Vec<(u64, bool, String)>| Found {
            path: Path::new("/work").join(name),
            name: name.to_owned(),
            matches: lines.len(),
            lines,
            parts: HashMap::new(),
        };
        let mut hits = Hits {
            note: "",
            files: vec![
                file("a.rs", vec![line(1), line(2), line(3), line(9)]),
                file("b.md", vec![line(4)]),
                file("c.rs", vec![line(5), line(6)]),
            ],
            max: 6,
        };
        let known = BTreeSet::from([".rs".to_owned()]);
        let asks = hits.asks(&known);
        let asked: Vec<&[u64]> = asks.iter().map(|one| &*one.lines).collect();
        assert_eq!(asked, [&[1, 2, 3, 9][..], &[5]], "only what is shown");
        let part = |line: u64, name: &str| Part {
            path: "/work/a.rs".into(),
            line,
            name: name.to_owned(),
        };
        hits.take(&[part(2, "sell"), part(3, "sell"), part(9, "buy")]);
        let said = hits.say().say();
        assert!(
            said.contains("a.rs\n1:x1\n[in sell]\n2:x2\n3:x3\n[in buy]\n9:x9\nb.md\n4:x4"),
            "{said}"
        );
    }
}
