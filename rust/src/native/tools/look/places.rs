//! The places that a small model named, as lines of files. It names too few rather than too many,
//! so code adds what it leaves out most: the imports of each file, and some lines around a place.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Cx, Look, WHOLE_MAX, resolve, shown_path};
use crate::native::gate::act::real;
use crate::session::block::Block;

/// The lines shown before and after each place: one in six of the places that were missed lay
/// this near to one that was named.
const AROUND: usize = 15;
/// The imports of a file end within so many lines.
const HEAD: usize = 80;

/// What the small model answered.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Found {
    places: Vec<Place>,
    missing: Vec<String>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Place {
    path: String,
    from: usize,
    to: usize,
    #[serde(default)]
    what: String,
}

/// The JSON objects that end where the last one in `text` does: a small model puts words around its own.
pub fn objects_in(text: &str) -> impl Iterator<Item = Value> {
    let end = text.rfind('}').map_or(0, |at| at + 1);
    let text = text.get(..end).unwrap_or_default();
    let starts = text.match_indices('{');
    starts.filter_map(move |(at, _)| serde_json::from_str(text.get(at..)?).ok())
}

impl Found {
    /// Its answer out of its words; small models put a fence around it, a sentence before it, and
    /// noughts before a number.
    pub(super) fn read(text: &str) -> Option<Self> {
        static NOUGHTS: LazyLock<Option<Regex>> =
            LazyLock::new(|| Regex::new(r#"("(?:from|to)"\s*:\s*)0+([1-9])"#).ok());
        let text = NOUGHTS.as_ref().map_or_else(
            || Cow::Borrowed(text),
            |noughts| noughts.replace_all(text, "$1$2"),
        );
        objects_in(&text).find_map(|value| Self::of(&value))
    }

    fn of(all: &Value) -> Option<Self> {
        let places = all.get("places")?.as_array()?.iter();
        let missing = all.get("missing").and_then(Value::as_array);
        let words = |word: &Value| word.as_str().map(str::to_owned);
        Some(Self {
            places: places
                .filter_map(|place| Place::deserialize(place).ok())
                .collect(),
            missing: missing.into_iter().flatten().filter_map(words).collect(),
        })
    }
}

/// A file that is quoted: its text by lines, and which of them.
struct Quoted {
    path: PathBuf,
    name: String,
    lines: Vec<String>,
    shown: BTreeSet<usize>,
}

impl Quoted {
    /// The lines of a file that a call may read; what is behind the fence is as good as not there.
    fn of(path: PathBuf, cx: &Cx) -> Option<Self> {
        let at = real(&path);
        if cx.gate.laws().hidden(&at)(&at) {
            return None;
        }
        let meta = std::fs::metadata(&at).ok()?;
        if !meta.is_file() || meta.len() > WHOLE_MAX {
            return None;
        }
        let text = std::fs::read(&at).ok()?;
        if text.contains(&0) {
            return None;
        }
        let text = String::from_utf8_lossy(&text);
        Some(Self {
            name: shown_path(&cx.cwd, &path),
            path,
            lines: text.lines().map(str::to_owned).collect(),
            shown: BTreeSet::new(),
        })
    }

    /// The lines that `place` adds to those that are shown.
    fn new_lines(&self, place: &Place) -> BTreeSet<usize> {
        let last = self.lines.len();
        let from = place.from.min(place.to).saturating_sub(AROUND).max(1);
        let to = place.from.max(place.to).saturating_add(AROUND).min(last);
        let head = if self.shown.is_empty() {
            head(&self.lines)
        } else {
            0
        };
        let lines = (1..=head).chain(from..=to);
        lines.filter(|line| !self.shown.contains(line)).collect()
    }

    fn size(&self, lines: &BTreeSet<usize>) -> usize {
        let line = |at: &usize| self.lines.get(at - 1).map_or(0, |line| line.len() + 1);
        lines.iter().map(line).sum()
    }

    /// The lines that are shown, as readings of them.
    fn readings(&self) -> Vec<Value> {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for line in &self.shown {
            match runs.last_mut() {
                Some((_, to)) if *to + 1 == *line => *to = *line,
                _ => runs.push((*line, *line)),
            }
        }
        let read = |(from, to)| json!({ "read": { "path": self.name, "from": from, "to": to } });
        runs.into_iter().map(read).collect()
    }
}

/// Up to which line a file says what it takes from others.
fn head(lines: &[String]) -> usize {
    let (mut end, mut is_open) = (0, false);
    for (at, line) in lines.iter().take(HEAD).enumerate() {
        let line = line.trim_end();
        is_open |= line.ends_with(['(', '{']) && is_import(line) && !line.starts_with("mod");
        if is_open || is_import(line) {
            end = at + 1;
        }
        is_open &= !line.trim_start().starts_with([')', '}']);
    }
    end
}

/// Whether a line takes something from another file, in the languages that say so with a word.
fn is_import(line: &str) -> bool {
    const WORDS: [&str; 7] = [
        "import", "from", "use", "package", "require", "mod", "using",
    ];
    let line = line.trim_start();
    let line = line.strip_prefix("pub ").unwrap_or(line);
    let first = line.split(|c: char| !(c.is_alphanumeric() || c == '_'));
    let is_word = first.into_iter().next().is_some_and(|w| WORDS.contains(&w));
    is_word
        || line.starts_with("#include")
        || line.starts_with("} from")
        || (line.starts_with("export ") && line.contains(" from "))
        || (line.starts_with("const ") && line.contains("require("))
}

/// The places with their lines, in the order in which they were named, as far as `room` goes.
fn chosen(found: &Found, room: usize, cx: &Cx) -> (Vec<Value>, String) {
    let mut files: Vec<Quoted> = Vec::new();
    let mut said = String::new();
    let mut left = room;
    for place in &found.places {
        let path = resolve(&cx.cwd, &place.path);
        let at = match files.iter().position(|file| file.path == path) {
            Some(at) => at,
            None => match Quoted::of(path, cx) {
                Some(file) => {
                    files.push(file);
                    files.len() - 1
                }
                // A place that is none: the small model made it up.
                None => continue,
            },
        };
        let Some(file) = files.get_mut(at) else {
            continue;
        };
        let new = file.new_lines(place);
        let size = file.size(&new);
        let note = if size > left {
            " (not shown, for want of room: read it)"
        } else {
            left -= size;
            file.shown.extend(new);
            ""
        };
        let (name, from, to) = (&file.name, place.from, place.to);
        let _ = writeln!(said, "- {name}:{from}-{to} {}{note}", place.what.trim());
    }
    (files.iter().flat_map(Quoted::readings).collect(), said)
}

/// What whoever asked gets: the places in words, then their lines, read as if it had asked for
/// them itself.
pub(super) async fn quoted(found: Found, room: usize, cx: &Cx) -> Vec<Block> {
    let missing = found.missing.join("; ");
    let (readings, places) = cx.blocking(move |cx| chosen(&found, room, cx)).await;
    let mut said = if places.is_empty() {
        "A small model looked for this and found no place.\n".to_owned()
    } else {
        format!(
            "A small model looked for this and named these places. It may have missed one: search for what you do not see here.\n{places}"
        )
    };
    if !missing.is_empty() {
        let _ = writeln!(said, "It did not find: {missing}");
    }
    let mut shown = vec![Block::text(said.trim_end())];
    if !readings.is_empty() {
        let input = json!({ "ops": readings });
        shown.extend(cx.gate.perform(&Look, None, &input, cx).await.shown);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::tools::testkit;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn an_answer_is_read_with_what_small_models_put_around_it() {
        let place = |path: &str, from, to| Place {
            path: path.into(),
            from,
            to,
            what: "it".into(),
        };
        for said in [
            r#"{"places":[{"path":"a.rs","from":79,"to":90,"what":"it"}],"missing":["b"]}"#,
            "Here {it} is:\n```json\n{\"places\":[{\"path\":\"a.rs\",\"from\":079,\"to\":90,\"what\":\"it\"}, {\"path\":3}],\"missing\":[\"b\"]}\n```",
        ] {
            let found = Found::read(said).unwrap();
            assert_eq!(found.places, [place("a.rs", 79, 90)], "{said}");
            assert_eq!(found.missing, ["b"]);
        }
        assert_eq!(Found::read("I found nothing."), None);
        assert_eq!(Found::read(r#"{"files":[]}"#), None);
        assert_eq!(Found::read(r#"{"places":[]}"#), Some(Found::default()));
    }

    #[test]
    fn the_head_of_a_file_ends_with_its_last_import() {
        for (text, end) in [
            (
                "//! It.\n\nuse a::b;\nuse c::{\n    d,\n};\n\nfn main() {}\n",
                6,
            ),
            (
                "package x\n\nimport (\n\t\"fmt\"\n)\n\nfunc main() {\n}\n",
                5,
            ),
            (
                "import {\n  a,\n} from 'a'\nexport { b } from './b'\nconst x = 1\n",
                4,
            ),
            ("mod tests {\n    fn it() {}\n}\n", 1),
            ("fn main() {}\n", 0),
            ("important = 1\n", 0),
        ] {
            assert_eq!(head(&lines(text)), end, "{text}");
        }
        let long = "x\n".repeat(HEAD) + "use a;\n";
        assert_eq!(head(&lines(&long)), 0);
    }

    #[test]
    fn places_are_joined_with_their_imports_as_far_as_there_is_room() {
        let (_dir, cx) = testkit::cx();
        let text = (1..=200).map(|n| match n {
            1 => "use std::io;\n".to_owned(),
            n => format!("line {n}\n"),
        });
        std::fs::write(cx.cwd.join("a.rs"), text.collect::<String>()).unwrap();
        let place = |path: &str, from, to| Place {
            path: path.into(),
            from,
            to,
            what: "it".into(),
        };
        let found = Found {
            places: vec![
                place("a.rs", 60, 62),
                place("gone.rs", 1, 2),
                place("a.rs", 75, 80),
                place("a.rs", 199, 400),
                place("a.rs", 100, 180),
            ],
            missing: vec![],
        };
        let (readings, said) = chosen(&found, 900, &cx);
        let read =
            |from: u64, to: u64| json!({ "read": { "path": "a.rs", "from": from, "to": to } });
        assert_eq!(readings, [read(1, 1), read(45, 95), read(184, 200)]);
        assert_eq!(
            said,
            "- a.rs:60-62 it\n- a.rs:75-80 it\n- a.rs:199-400 it\n- a.rs:100-180 it (not shown, for want of room: read it)\n"
        );
    }
}
