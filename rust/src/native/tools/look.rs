//! `look`: many reads, searches and listings in one call, all at the same time.

use std::fs::File;
use std::io::{BufRead as _, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use ignore::overrides::OverrideBuilder;
use ignore::{WalkBuilder, WalkState};
use regex::bytes::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Cx, Done, Tool, Touch, pile_file, resolve, shown_path};
use crate::native::gate::act::{self, Act};
use crate::session::block::{Block, Ref};

/// What one call shows at most.
const SHOWN: usize = 48 * 1024;
/// Past this a file is read by range only.
const WHOLE_MAX: u64 = 10 * 1024 * 1024;
/// Lines longer than this are cut: a minified file would fill the window with one.
const LINE_MAX: usize = 2000;
const FOUND_DEFAULT: usize = 200;
/// Where a search stops collecting, whatever it was asked for.
const FOUND_MAX: usize = 5000;
const LISTED_MAX: usize = 1000;

pub struct Look;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    Read(ReadOp),
    Find(FindOp),
    List(ListOp),
}

#[derive(Debug, Deserialize)]
struct ReadOp {
    path: String,
    from: Option<u64>,
    to: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct FindOp {
    pattern: Option<String>,
    #[serde(rename = "in")]
    within: Option<String>,
    glob: Option<String>,
    around: Option<usize>,
    max: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct ListOp {
    path: Option<String>,
    depth: Option<usize>,
}

impl Tool for Look {
    fn name(&self) -> &'static str {
        "look"
    }

    fn about(&self) -> &'static str {
        "Read files, search them and list folders. Put everything you want to see into one call: the operations run at the same time. Each is one of: `read`, a file, or its lines `from` to `to`; images are shown to you. `find`, a regular expression, in the files under `in`; with `glob` only in those, and `glob` without `find` lists them. `list`, a folder. What git ignores is left out unless you name it."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "ops": { "type": "array", "minItems": 1, "items": {
                "type": "object",
                "description": "One of read, find or list, and what goes with it",
                "properties": {
                    "read": { "type": "string", "description": "A file" },
                    "from": { "type": "integer", "description": "First line to read, from 1" },
                    "to": { "type": "integer", "description": "Last line to read" },
                    "find": { "type": "string", "description": "A regular expression" },
                    "in": { "type": "string", "description": "The file or folder to search" },
                    "glob": { "type": "string", "description": "Such as *.rs or src/**/*.ts" },
                    "around": { "type": "integer", "description": "Lines shown around each match" },
                    "max": { "type": "integer", "description": "Matches shown, 200 unless given" },
                    "list": { "type": "string", "description": "A folder" },
                    "depth": { "type": "integer", "description": "1 unless given" }
                }
            } } },
            "required": ["ops"]
        })
    }

    fn touch(&self, _: &Value) -> Touch {
        Touch::Read
    }

    fn acts(&self, input: &Value, cwd: &Path) -> Vec<Act> {
        act::looks(&operations(input), cwd)
    }

    fn without(&self, input: &Value, parts: &[usize]) -> Option<Value> {
        let ops = operations(input).into_iter().enumerate();
        let left: Vec<Value> = ops
            .filter(|(n, _)| !parts.contains(n))
            .map(|(_, op)| op)
            .collect();
        (!left.is_empty()).then(|| json!({ "ops": left }))
    }

    fn run(&self, input: &Value, cx: &Cx) -> Done {
        let ops = operations(input);
        if ops.is_empty() {
            return Done::failed("`ops` is empty");
        }
        let count = ops.len();
        // One that cannot be read leaves the others their answers.
        let results = crate::model::proc::side_by_side(ops, |op| match op_of(op)? {
            Op::Read(op) => read(&op, cx),
            Op::Find(op) => find(&op, cx),
            Op::List(op) => list(&op, cx),
        });
        let failed = results.iter().filter(|r| r.is_err()).count();
        let mut room = SHOWN;
        let mut shown = Vec::new();
        for result in results {
            let block = result.unwrap_or_else(Block::text);
            shown.push(fit(block, &mut room));
        }
        let mut done = Done::ok(shown);
        if failed == count {
            done.how = crate::session::event::RunEnd::Failed { exit: None };
        }
        done
    }
}

/// Each kind of operation: the word it is about, and what goes with it.
const KINDS: [(&str, &str, &[&str]); 3] = [
    ("read", "path", &["from", "to"]),
    ("find", "pattern", &["in", "glob", "around", "max"]),
    ("list", "path", &["depth"]),
];

/// The operations of a call, each as `{"read": {"path": ..}}` and its like: what the gate judges is
/// what runs, and whoever reads a call reads it here. Models put an operation's words beside it
/// or inside it, two operations into one entry, a list where one is meant, or one without a list.
#[must_use]
pub fn operations(input: &Value) -> Vec<Value> {
    let ops = match input.get("ops") {
        Some(Value::Array(ops)) => ops.clone(),
        Some(one) => vec![one.clone()],
        None => vec![input.clone()],
    };
    ops.into_iter().flat_map(apart).collect()
}

fn apart(op: Value) -> Vec<Value> {
    let mut ops = Vec::new();
    for (kind, about, with) in KINDS {
        let given = match op.get(kind) {
            None | Some(Value::Null) => continue,
            Some(Value::Array(all)) => all.clone(),
            Some(one) => vec![one.clone()],
        };
        for one in given {
            let mut words = match one {
                Value::Object(words) => words,
                word => Map::from_iter([(about.to_owned(), word)]),
            };
            for key in with {
                if let (false, Some(word)) = (words.contains_key(*key), op.get(key)) {
                    words.insert((*key).to_owned(), word.clone());
                }
            }
            if kind == "find" && !words.contains_key("in") {
                let place = words.get("path").or_else(|| op.get("path")).cloned();
                words.extend(place.map(|place| ("in".to_owned(), place)));
            }
            ops.push(json!({ kind: words }));
        }
    }
    if !ops.is_empty() {
        return ops;
    }
    // One that does not say which it is.
    let has = |key: &str| op.get(key).is_some();
    let kind = match &op {
        Value::String(_) => "read",
        _ if has("pattern") || has("glob") => "find",
        _ if has("path") => "read",
        _ => return vec![op],
    };
    apart(json!({ kind: op }))
}

fn op_of(op: Value) -> Result<Op, String> {
    serde_json::from_value(op).map_err(|error| {
        format!("each entry of `ops` has `read`, `find` or `list`, such as {{\"read\": \"src/main.rs\"}}: {error}")
    })
}

/// Take a block's text out of what is left of the call's room.
fn fit(block: Block, room: &mut usize) -> Block {
    let Block::Code { text, lang, at } = block else {
        return block;
    };
    if text.len() <= *room {
        *room -= text.len();
        return Block::Code { text, lang, at };
    }
    let cut = text.floor_char_boundary(*room);
    let cut = text
        .get(..cut)
        .and_then(|t| t.rfind('\n'))
        .map_or(0, |n| n + 1);
    *room = 0;
    let kept = text.get(..cut).unwrap_or_default();
    let lines = kept.lines().count();
    let left = text.lines().count() - lines;
    Block::Code {
        text: format!("{kept}[{left} more lines: this call is full, ask for them in another]"),
        lang,
        at,
    }
}

fn read(op: &ReadOp, cx: &Cx) -> Result<Block, String> {
    let pile = pile_file(cx, &op.path);
    let is_pile = pile.is_some();
    let path = pile.unwrap_or_else(|| resolve(&cx.cwd, &op.path));
    let name = if is_pile {
        op.path.trim().to_owned()
    } else {
        shown_path(&cx.cwd, &path)
    };
    let meta = std::fs::metadata(&path).map_err(|error| missing(&name, &path, cx, &error))?;
    if meta.is_dir() {
        return list(
            &ListOp {
                path: Some(op.path.clone()),
                depth: None,
            },
            cx,
        );
    }
    if !meta.is_file() {
        return Err(format!(
            "{name} is not an ordinary file, so it is not read."
        ));
    }
    let file = File::open(&path).map_err(|error| format!("{name}: {error}"))?;
    let mut reader = BufReader::new(file);
    let head = reader
        .fill_buf()
        .map_err(|error| format!("{name}: {error}"))?;
    if is_image(head) && meta.len() <= WHOLE_MAX {
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{name}: {error}"))?;
        let pile = cx.piles.keep(&bytes).map_err(|error| error.to_string())?;
        return Ok(Block::Image { pile, alt: name });
    }
    if head.contains(&0) {
        return Err(format!("{name} is binary, {} bytes.", meta.len()));
    }
    if op.from.is_none() && op.to.is_none() && meta.len() > WHOLE_MAX {
        return Err(format!(
            "{name} has {} bytes: read a part with `from` and `to`, or search it.",
            meta.len()
        ));
    }
    let from = op.from.unwrap_or(1).max(1);
    let to = op.to.unwrap_or(u64::MAX);
    let part = lines(&mut reader, from, to).map_err(|error| format!("{name}: {error}"))?;
    if part.shown == 0 {
        return Err(if part.seen == 0 {
            format!("{name} is empty.")
        } else {
            format!("{name} has {} lines.", part.seen)
        });
    }
    if !is_pile {
        cx.files.saw(&path);
    }
    let mut text = part.text;
    if part.more {
        use std::fmt::Write as _;
        let _ = write!(
            text,
            "[lines {from} to {}; the file goes on]",
            from + part.shown - 1
        );
    }
    Ok(Block::Code {
        text,
        lang: path
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .filter(|e| e.len() <= 8),
        at: Some(Ref::File {
            path: name,
            line: (from > 1).then(|| u32::try_from(from).unwrap_or(u32::MAX)),
        }),
    })
}

struct Part {
    text: String,
    shown: u64,
    seen: u64,
    more: bool,
}

/// Lines `from` to `to`, at most what a call can show.
fn lines(reader: &mut impl std::io::BufRead, from: u64, to: u64) -> std::io::Result<Part> {
    let mut part = Part {
        text: String::new(),
        shown: 0,
        seen: 0,
        more: false,
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(part);
        }
        part.seen += 1;
        if part.seen < from {
            continue;
        }
        if part.seen > to {
            return Ok(part);
        }
        if part.text.len() >= SHOWN {
            part.more = true;
            return Ok(part);
        }
        let text = String::from_utf8_lossy(&line);
        push_line(&mut part.text, text.trim_end_matches('\n'));
        part.shown += 1;
    }
}

fn push_line(out: &mut String, line: &str) {
    if line.len() > LINE_MAX {
        use std::fmt::Write as _;
        let cut = line.floor_char_boundary(LINE_MAX);
        let _ = write!(
            out,
            "{}[{} more bytes on this line]",
            line.get(..cut).unwrap_or_default(),
            line.len() - cut
        );
    } else {
        out.push_str(line);
    }
    out.push('\n');
}

fn is_image(head: &[u8]) -> bool {
    media_type(head).is_some()
}

/// The kinds of image a model takes, by their first bytes.
#[must_use]
pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// Why a path could not be opened, with files of that name elsewhere when there are any.
fn missing(name: &str, path: &Path, cx: &Cx, error: &std::io::Error) -> String {
    if error.kind() != std::io::ErrorKind::NotFound {
        return format!("{name}: {error}");
    }
    let near: Vec<String> = path
        .file_name()
        .map(|file| {
            WalkBuilder::new(&cx.cwd)
                .max_depth(Some(8))
                .build()
                .flatten()
                .filter(|e| e.file_name() == file)
                .take(3)
                .map(|e| shown_path(&cx.cwd, e.path()))
                .collect()
        })
        .unwrap_or_default();
    if near.is_empty() {
        format!("{name} does not exist.")
    } else {
        format!("{name} does not exist. There is {}.", near.join(", "))
    }
}

/// A walk that leaves out what git ignores and git's own folder, but not other hidden files.
fn walk(root: &Path, glob: Option<&str>, cx: &Cx) -> Result<WalkBuilder, String> {
    let mut walk = WalkBuilder::new(root);
    let (laws, base, at) = (cx.gate.laws(), root.to_owned(), act::real(root));
    walk.hidden(false)
        .require_git(false)
        .filter_entry(move |entry| {
            let within = entry.path().strip_prefix(&base).unwrap_or(entry.path());
            entry.file_name() != ".git" && !laws.fence.hides(&at.join(within))
        });
    if let Some(glob) = glob {
        let mut only = OverrideBuilder::new(root);
        only.add(glob).map_err(|e| format!("the glob: {e}"))?;
        walk.overrides(only.build().map_err(|e| format!("the glob: {e}"))?);
    }
    Ok(walk)
}

/// The one file of the project that has `text` in it, when that is long enough to be of one place.
pub(super) fn only_with(text: &str, cx: &Cx) -> Option<PathBuf> {
    const TELLING: usize = 20;
    const LARGEST: u64 = 256 * 1024;
    const FILES: usize = 20_000;
    if text.trim().len() < TELLING {
        return None;
    }
    let has = |path: &PathBuf| {
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= LARGEST)
            && std::fs::read_to_string(path).is_ok_and(|all| all.contains(text))
    };
    let all = walk(&cx.cwd, None, cx).ok()?.build().flatten();
    let mut with = all.take(FILES).map(ignore::DirEntry::into_path).filter(has);
    with.next().filter(|_| with.next().is_none())
}

fn find(op: &FindOp, cx: &Cx) -> Result<Block, String> {
    let within = op.within.as_deref().unwrap_or(".");
    let pile = pile_file(cx, within);
    let root = pile.clone().unwrap_or_else(|| resolve(&cx.cwd, within));
    if !root.exists() {
        return Err(format!("{} does not exist.", shown_path(&cx.cwd, &root)));
    }
    let max = op.max.unwrap_or(FOUND_DEFAULT).clamp(1, FOUND_MAX);
    match op.pattern.as_deref().filter(|p| !p.is_empty()) {
        Some(pattern) => search(op, pattern, &root, pile.is_some(), max, cx),
        None => match op.glob.as_deref() {
            Some(glob) => files(glob, &root, max, cx),
            None => Err("`find` needs a `pattern` or a `glob`.".to_owned()),
        },
    }
}

fn plain(text: String) -> Block {
    Block::Code {
        text,
        lang: None,
        at: None,
    }
}

/// Files by name, the ones changed last first.
fn files(glob: &str, root: &Path, max: usize, cx: &Cx) -> Result<Block, String> {
    let mut found: Vec<(std::time::SystemTime, String)> = walk(root, Some(glob), cx)?
        .build()
        .flatten()
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .take(FOUND_MAX)
        .map(|e| {
            let changed = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(std::time::UNIX_EPOCH);
            (changed, shown_path(&cx.cwd, e.path()))
        })
        .collect();
    if found.is_empty() {
        return Ok(Block::text(format!("No file matches {glob}.")));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let count = found.len();
    let mut text: String = found
        .into_iter()
        .take(max)
        .map(|(_, name)| name + "\n")
        .collect();
    if count > max {
        use std::fmt::Write as _;
        let _ = write!(text, "[{} more files]", count - max);
    }
    Ok(plain(text))
}

/// One file's matches, as lines.
struct Found {
    name: String,
    lines: Vec<(u64, bool, String)>,
    matches: usize,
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

fn search(
    op: &FindOp,
    words: &str,
    root: &Path,
    is_pile: bool,
    max: usize,
    cx: &Cx,
) -> Result<Block, String> {
    let (pattern, as_text) = pattern_of(words)?;
    let around = op.around.unwrap_or(0).min(20) as u64;
    let total = AtomicUsize::new(0);
    let all: Mutex<Vec<Found>> = Mutex::new(Vec::new());
    let in_file = |path: &Path| -> std::io::Result<()> {
        let matches = matching(&mut File::open(path)?, &pattern, FOUND_MAX)?;
        if matches.is_empty() {
            return Ok(());
        }
        total.fetch_add(matches.len(), Ordering::Relaxed);
        let mut reader = BufReader::new(File::open(path)?);
        let found = Found {
            name: match &op.within {
                Some(name) if is_pile => name.clone(),
                _ => shown_path(&cx.cwd, path),
            },
            lines: with_lines_around(&mut reader, &matches, around)?,
            matches: matches.len(),
        };
        all.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(found);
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
    let mut all = all
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let note = if as_text {
        "[not a regular expression, so it was searched as text]\n"
    } else {
        ""
    };
    if all.is_empty() {
        return Ok(Block::text(format!("{note}Nothing matches {words:?}.")));
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(plain(format!("{note}{}", say_found(&all, max))))
}

/// File by file; a line of a match is `12:`, one around it `12-`.
fn say_found(all: &[Found], max: usize) -> String {
    use std::fmt::Write as _;
    let matches: usize = all.iter().map(|f| f.matches).sum();
    let mut out = String::new();
    let mut shown = 0;
    'files: for found in all {
        let _ = writeln!(out, "{}", found.name);
        let mut last = None;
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

fn list(op: &ListOp, cx: &Cx) -> Result<Block, String> {
    let root = resolve(&cx.cwd, op.path.as_deref().unwrap_or("."));
    let name = shown_path(&cx.cwd, &root);
    if !root.is_dir() {
        return Err(if root.exists() {
            format!("{name} is a file: use read.")
        } else {
            format!("{name} does not exist.")
        });
    }
    let mut entries: Vec<String> = walk(&root, None, cx)?
        .max_depth(Some(op.depth.unwrap_or(1).clamp(1, 12)))
        .build()
        .flatten()
        .filter(|e| e.depth() > 0)
        .take(LISTED_MAX + 1)
        .map(|e| {
            let slash = e.file_type().is_some_and(|t| t.is_dir());
            shown_path(&root, e.path()) + if slash { "/" } else { "" }
        })
        .collect();
    entries.sort();
    let more = entries.len() > LISTED_MAX;
    entries.truncate(LISTED_MAX);
    let mut text = entries.join("\n");
    if text.is_empty() {
        return Ok(Block::text(format!("{name} is empty.")));
    }
    text.push('\n');
    if more {
        text.push_str("[and more: list a folder inside it]");
    }
    Ok(Block::Code {
        text,
        lang: None,
        at: Some(Ref::File {
            path: name,
            line: None,
        }),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::super::testkit::cx;
    use super::*;
    use crate::session::block::say_all;
    use crate::session::event::RunEnd;

    fn look(cx: &Cx, ops: &Value) -> (RunEnd, String) {
        let done = Look.run(&json!({ "ops": ops }), cx);
        (done.how, say_all(&done.shown))
    }

    #[test]
    fn an_entry_with_two_operations_or_a_key_too_many_is_understood() {
        let (_dir, cx) = cx();
        fs::write(cx.cwd.join("a"), "alpha\n").unwrap();
        fs::write(cx.cwd.join("b"), "beta\n").unwrap();
        let ops = json!([
            { "read": { "path": "a" }, "find": { "pattern": "bet", "in": "b" } },
            { "read": { "path": "b" }, "around": 0 },
            { "open": { "path": "a" } },
        ]);
        let (how, out) = look(&cx, &ops);
        assert_eq!(how, RunEnd::Ok, "{out}");
        assert!(out.contains("alpha") && out.contains("beta"), "{out}");
        assert!(out.contains("each entry of `ops` has"), "{out}");
        // The gate sees each of them, and can take one out.
        let input = json!({ "ops": ops });
        let acts = Look.acts(&input, &cx.cwd);
        assert_eq!(acts.len(), 4);
        let left = Look.without(&input, &[0, 1, 3]).unwrap();
        assert_eq!(left, json!({ "ops": [{ "read": { "path": "b" } }] }));
    }

    #[test]
    fn an_operation_is_understood_with_its_words_beside_it_or_inside_it() {
        let read = json!({ "read": { "path": "a", "from": 2, "to": 3 } });
        let find = json!({ "find": { "pattern": "x", "in": "src", "max": 5 } });
        for (said, meant) in [
            (json!([{ "read": "a", "from": 2, "to": 3 }]), vec![&read]),
            (
                json!([{ "read": { "path": "a" }, "from": 2, "to": 3 }]),
                vec![&read],
            ),
            (json!([{ "path": "a", "from": 2, "to": 3 }]), vec![&read]),
            (json!([{ "find": "x", "in": "src", "max": 5 }]), vec![&find]),
            (
                json!([{ "find": { "pattern": "x", "path": "src" }, "max": 5 }]),
                vec![],
            ),
            (
                json!([{ "pattern": "x", "in": "src", "max": 5 }]),
                vec![&find],
            ),
            (
                json!([{ "read": "a", "from": 2, "to": 3, "find": "x", "in": "src", "max": 5 }]),
                vec![&read, &find],
            ),
            (json!({ "read": "a", "from": 2, "to": 3 }), vec![&read]),
        ] {
            let ops = operations(&json!({ "ops": said }));
            if meant.is_empty() {
                assert_eq!(ops[0].pointer("/find/in"), Some(&json!("src")), "{said}");
            } else {
                assert_eq!(ops.iter().collect::<Vec<_>>(), meant, "{said}");
            }
        }
        let paths = |said: Value| -> Vec<Value> {
            let ops = operations(&json!({ "ops": said })).into_iter();
            ops.map(|op| op.pointer("/read/path").cloned().unwrap_or_default())
                .collect()
        };
        assert_eq!(paths(json!(["a", "b"])), ["a", "b"]);
        assert_eq!(paths(json!([{ "read": ["a", "b"] }])), ["a", "b"]);
        let listed =
            operations(&json!({ "ops": [{ "list": "src", "depth": 2 }, { "glob": "*.md" }] }));
        assert_eq!(listed[0], json!({ "list": { "path": "src", "depth": 2 } }));
        assert_eq!(listed[1], json!({ "find": { "glob": "*.md" } }));
    }

    #[test]
    fn one_call_reads_searches_and_lists() {
        let (_dir, cx) = cx();
        fs::create_dir_all(cx.cwd.join("src")).unwrap();
        fs::write(cx.cwd.join("src/a.rs"), "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
        fs::write(cx.cwd.join("notes.md"), "b is here\n").unwrap();
        fs::write(cx.cwd.join(".gitignore"), "target\n").unwrap();
        fs::create_dir_all(cx.cwd.join("target")).unwrap();
        fs::write(cx.cwd.join("target/x.rs"), "fn b() {}\n").unwrap();
        let (how, text) = look(
            &cx,
            &json!([
                { "read": { "path": "src/a.rs", "from": 2, "to": 2 } },
                { "find": { "pattern": "fn b", "glob": "*.rs" } },
                { "list": {} },
                { "find": { "glob": "*.md" } },
                { "read": { "path": "nowhere/a.rs" } }
            ]),
        );
        assert_eq!(how, RunEnd::Ok, "one bad operation does not fail the rest");
        assert!(text.contains("src/a.rs:2\n```rs\nfn b() {}\n"), "{text}");
        assert!(!text.contains("fn a()") && !text.contains("fn c()"));
        assert!(text.contains("src/a.rs\n2:fn b() {}"), "{text}");
        assert!(!text.contains("target"), "what git ignores: {text}");
        assert!(text.contains(".gitignore\nnotes.md\nsrc/\n"), "{text}");
        assert!(
            text.contains("nowhere/a.rs does not exist. There is src/a.rs."),
            "{text}"
        );
    }

    #[test]
    fn what_git_ignores_can_be_named() {
        let (_dir, cx) = cx();
        fs::write(cx.cwd.join(".gitignore"), "out\n").unwrap();
        fs::create_dir_all(cx.cwd.join("out")).unwrap();
        fs::write(cx.cwd.join("out/log"), "failed here\n").unwrap();
        let (_, text) = look(
            &cx,
            &json!([{ "find": { "pattern": "failed", "in": "out" } }, { "read": { "path": "out/log" } }]),
        );
        assert!(text.contains("out/log\n1:failed here"), "{text}");
    }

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
    fn a_long_result_is_cut_and_says_how_to_go_on() {
        let (_dir, cx) = cx();
        let long = (1..=9000)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(cx.cwd.join("long"), &long).unwrap();
        let (_, text) = look(&cx, &json!([{ "read": { "path": "long" } }]));
        assert!(text.len() < SHOWN + 200, "{}", text.len());
        assert!(text.contains("more lines") || text.contains("the file goes on"));
        let (_, text) = look(
            &cx,
            &json!([{ "find": { "pattern": "line 1", "in": "long", "max": 2 } }]),
        );
        assert!(text.contains("more matches"), "{text}");
        assert!(!text.contains("line 11"), "{text}");
    }

    #[test]
    fn what_is_no_text_is_not_poured_into_the_window() {
        let (_dir, cx) = cx();
        fs::write(cx.cwd.join("bin"), [1u8, 0, 2]).unwrap();
        fs::write(cx.cwd.join("min.js"), "x".repeat(500_000)).unwrap();
        fs::write(cx.cwd.join("a.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
        let (how, text) = look(&cx, &json!([{ "read": { "path": "bin" } }]));
        assert_eq!(how, RunEnd::Failed { exit: None });
        assert_eq!(text, "bin is binary, 3 bytes.");
        let (_, text) = look(&cx, &json!([{ "read": { "path": "min.js" } }]));
        assert!(text.len() < 2200, "{}", text.len());
        let done = Look.run(&json!({"ops":[{"read":{"path":"a.png"}}]}), &cx);
        assert!(matches!(&done.shown[..], [Block::Image { alt, .. }] if alt == "a.png"));
    }

    #[test]
    fn a_call_shaped_a_little_wrong_still_works() {
        let (_dir, cx) = cx();
        fs::write(cx.cwd.join("a"), "text (here\n").unwrap();
        for input in [
            json!({"ops": {"read": {"path": "a"}}}),
            json!({"read": {"path": "a", "encoding": "utf8"}}),
            json!({"ops": [{"find": {"pattern": "text (here"}}]}),
        ] {
            let done = Look.run(&input, &cx);
            assert_eq!(done.how, RunEnd::Ok, "{input}");
            assert!(say_all(&done.shown).contains("text (here"), "{input}");
        }
        assert_eq!(
            Look.run(&json!({"ops": []}), &cx).how,
            RunEnd::Failed { exit: None }
        );
    }
}
