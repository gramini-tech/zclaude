//! `edit`: many changes in one call, all of them or none, and a command that checks them.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Cx, Done, Tool, Touch, look, resolve, shell, shown_path};
use crate::model::logger::{MASK, redact_shown};
use crate::native::files::{self, LARGE, Since, Text};
use crate::native::gate::act::{self, Act, real};
use crate::session::block::{Block, Ref};
use crate::session::event::{Touched, Was};

pub struct Edit;

#[derive(Debug, Deserialize)]
struct Input {
    changes: Vec<Change>,
    then: Option<String>,
    seconds: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct Change {
    path: String,
    old: Option<String>,
    new: Option<String>,
    #[serde(default)]
    all: bool,
    create: Option<String>,
    #[serde(default)]
    delete: bool,
    move_to: Option<String>,
}

impl Tool for Edit {
    fn name(&self) -> &'static str {
        "edit"
    }

    fn about(&self) -> &'static str {
        "Change files. All changes of a call are made, in order, or none. A change has a `path` and one of: `old` and `new` (replaces the text `old`, which must be in the file exactly once, or everywhere with `all`), `create` (the whole content of a new file, or of one you have read), `delete`, or `move_to`. `then` is a command that runs after the changes, such as the check for what you changed; its result comes with this one."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "changes": { "type": "array", "minItems": 1, "items": {
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string" },
                        "old": { "type": "string" },
                        "new": { "type": "string" },
                        "all": { "type": "boolean" },
                        "create": { "type": "string" },
                        "delete": { "type": "boolean" },
                        "move_to": { "type": "string" }
                    }
                } },
                "then": { "type": "string", "description": "A command" },
                "seconds": { "type": "number", "description": "How long to wait for `then`, 120 unless given" }
            },
            "required": ["changes"]
        })
    }

    fn touch(&self, input: &Value) -> Touch {
        if input.get("then").is_some_and(Value::is_string) {
            Touch::Run
        } else {
            Touch::Write
        }
    }

    /// A change that names no file is in the one that was read and has its `old`, or in the one of
    /// the project: a command may have shown it. One that holds nothing at all is left out, and so
    /// is one that changes nothing where another does.
    fn whole(&self, input: &Value, cx: &Cx) -> Value {
        let mut input = listed(input);
        let mut changes = input.get_mut("changes").and_then(Value::as_array_mut);
        if let Some(changes) = &mut changes {
            let is_blank = |v: &Value| v.as_str().is_some_and(|text| text.trim().is_empty());
            changes.retain(|c| !c.as_object().is_some_and(|c| c.values().all(is_blank)));
            let is_idle = |c: &Value| c.get("old").is_some_and(|old| Some(old) == c.get("new"));
            if !changes.iter().all(is_idle) {
                changes.retain(|c| !is_idle(c));
            }
        }
        for change in changes
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
        {
            if !change.contains_key("path")
                && let Some(old) = change.get("old").and_then(Value::as_str)
                && let Some(path) = cx.files.only_with(old).or_else(|| look::only_with(old, cx))
            {
                change.insert("path".to_owned(), json!(path.to_string_lossy()));
            }
        }
        input
    }

    fn acts(&self, input: &Value, cwd: &Path) -> Vec<Act> {
        act::edits(&listed(input), cwd)
    }

    fn with_command(&self, input: &Value, command: &str) -> Option<Value> {
        let mut input = listed(input);
        *input.get_mut("then")? = json!(command);
        Some(input)
    }

    fn preview(&self, input: &Value, cx: &Cx) -> Result<Vec<Block>, String> {
        let (changed, _) = drafted(input, cx)?;
        Ok(changed.iter().map(|one| one.kept(cx).0).collect())
    }

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        let changed = changed_then_checked(input.clone(), cx);
        Box::pin(async move { changed.await.unwrap_or_else(Done::failed) })
    }
}

async fn changed_then_checked(input: Value, cx: &Cx) -> Result<Done, String> {
    let (done, check) = cx.blocking(move |cx| changed(&input, cx)).await?;
    match check {
        Some(check) => Ok(done.then(shell::run(&check, cx).await)),
        None => Ok(done),
    }
}

/// Change the files. What came of it, and the command that is to run then, as `shell` takes it.
fn changed(input: &Value, cx: &Cx) -> Result<(Done, Option<Value>), String> {
    let (changed, check) = drafted(input, cx)?;
    let done = write(changed, cx).map_err(|why| format!("{why}\nNothing was changed."))?;
    Ok((done, check))
}

/// The files as the call would leave them, and the command that is to run then.
fn drafted(input: &Value, cx: &Cx) -> Result<(Vec<Changed>, Option<Value>), String> {
    let input: Input = serde_json::from_value(listed(input))
        .map_err(|error| format!("Nothing was changed: {error}"))?;
    let mut draft = Draft::default();
    for (n, change) in input.changes.iter().enumerate() {
        draft.make(change, cx).map_err(|why| {
            let which = if input.changes.len() > 1 {
                format!("Change {} of {}: ", n + 1, input.changes.len())
            } else {
                String::new()
            };
            format!("{which}{why}\nNothing was changed.")
        })?;
    }
    let changed: Vec<Changed> = draft
        .files
        .into_iter()
        .map(|(path, file)| Changed {
            name: shown_path(&cx.cwd, &path),
            path,
            was: file.was,
            now: file.now.map(|t| t.bytes()),
            news: file.news,
        })
        .filter(|one| one.was != one.now)
        .collect();
    // A command that was to follow is still wanted.
    let then = input.then.filter(|then| !then.trim().is_empty());
    let check = then.map(|then| json!({ "run": then, "seconds": input.seconds }));
    if changed.is_empty() && check.is_none() {
        return Err("The file already is as you want it.\nNothing was changed.".to_owned());
    }
    Ok((changed, check))
}

/// The input with its changes in a list, also when the model sent just one, and each with its path:
/// one without it is in the file of the change before it.
fn listed(input: &Value) -> Value {
    let mut input = input.clone();
    if input.get("changes").is_none() && input.get("path").is_some() {
        let of_call = |key: &str| input.get(key).cloned().unwrap_or_default();
        return json!({ "then": of_call("then"), "seconds": of_call("seconds"), "changes": [input] });
    }
    match input.get_mut("changes") {
        Some(changes) if changes.is_object() => *changes = json!([changes.take()]),
        _ => {}
    }
    let mut last: Option<Value> = None;
    let changes = input.get_mut("changes").and_then(Value::as_array_mut);
    for change in changes.into_iter().flatten() {
        if let Some(path) = change.get("path") {
            last = Some(path.clone());
        } else if let (Some(path), Some(change)) = (&last, change.as_object_mut()) {
            change.insert("path".to_owned(), path.clone());
        }
    }
    input
}

/// A file as this call will leave it.
#[derive(Debug)]
struct Draft1 {
    /// `None`: it was not there.
    was: Option<Vec<u8>>,
    /// `None`: it will not be there.
    now: Option<Text>,
    /// What this call wrote into it so far.
    written: Vec<Range<usize>>,
    /// Lines that somebody else had changed.
    news: Option<String>,
}

#[derive(Debug, Default)]
struct Draft {
    files: BTreeMap<PathBuf, Draft1>,
}

impl Draft {
    fn open(&mut self, path: &Path, name: &str, cx: &Cx) -> Result<&mut Draft1, String> {
        if !self.files.contains_key(path) {
            let was = read(path, name)?;
            let now = match &was {
                None => None,
                Some(bytes) => Some(Text::of(bytes).ok_or_else(|| {
                    format!("{name} is not UTF-8 text: change it with a command.")
                })?),
            };
            let news = match cx.files.since(path) {
                Since::Changed(lines) => Some(lines.unwrap_or_default()),
                Since::NeverSeen | Since::Same => None,
            };
            self.files.insert(
                path.to_owned(),
                Draft1 {
                    was,
                    now,
                    written: vec![],
                    news,
                },
            );
        }
        self.files
            .get_mut(path)
            .ok_or_else(|| format!("{name} is gone."))
    }

    fn make(&mut self, change: &Change, cx: &Cx) -> Result<(), String> {
        let path = real(&resolve(&cx.cwd, &change.path));
        let name = shown_path(&cx.cwd, &path);
        let kinds = [
            change.old.is_some() || change.new.is_some(),
            change.create.is_some(),
            change.delete,
            change.move_to.is_some(),
        ];
        if kinds.iter().filter(|k| **k).count() != 1 {
            return Err(format!(
                "{name}: a change has `old` and `new`, or `create`, or `delete`, or `move_to`."
            ));
        }
        let seen = cx.files.since(&path);
        let file = self.open(&path, &name, cx)?;
        let written = change.create.iter().chain(&change.old).chain(&change.new);
        if let Some(there) = &file.now
            && written.into_iter().any(|text| text.contains(MASK))
            && !there.text.contains(MASK)
            && redact_shown(&there.text) != there.text
        {
            return Err(format!(
                "{name}: `{MASK}` stands for a secret in it that is not shown, and would be written as stars. Change the lines around it alone, or change it with a command."
            ));
        }
        if let Some(text) = &change.create {
            if let Some(there) = &mut file.now {
                match (&file.news, seen) {
                    (Some(lines), _) => {
                        return Err(format!(
                            "{name} was changed since you read it:\n{lines}Read it again before you replace it."
                        ));
                    }
                    (None, Since::NeverSeen) if file.written.is_empty() => {
                        return Err(format!("{name} exists: read it before you replace it."));
                    }
                    _ => {}
                }
                there.text.clone_from(text);
            } else {
                file.now = Text::of(text.as_bytes());
            }
            file.written = std::iter::once(0..text.len()).collect();
            return Ok(());
        }
        let Some(there) = &mut file.now else {
            return Err(format!("{name} does not exist."));
        };
        if change.delete {
            file.now = None;
            return Ok(());
        }
        if let Some(to) = &change.move_to {
            let text = file.now.take();
            let to = real(&resolve(&cx.cwd, to));
            let to_name = shown_path(&cx.cwd, &to);
            let target = self.open(&to, &to_name, cx)?;
            if target.now.is_some() {
                return Err(format!("{to_name} exists already."));
            }
            target.now = text;
            return Ok(());
        }
        let (Some(old), Some(new)) = (&change.old, &change.new) else {
            return Err(format!("{name}: `old` and `new` go together."));
        };
        replace(&mut there.text, &mut file.written, old, new, change.all)
            .map_err(|why| cx.files.missed(&path, &name, &why))
    }
}

/// A file that a call changes.
struct Changed {
    path: PathBuf,
    name: String,
    was: Option<Vec<u8>>,
    now: Option<Vec<u8>>,
    news: Option<String>,
}

impl Changed {
    fn texts(&self) -> (String, String) {
        let text = |bytes: Option<&Vec<u8>>| {
            String::from_utf8_lossy(bytes.map_or(&[], Vec::as_slice)).into_owned()
        };
        (text(self.was.as_ref()), text(self.now.as_ref()))
    }

    /// The change as it is shown, with both states kept.
    fn kept(&self, cx: &Cx) -> (Block, Touched) {
        let keep = |bytes: Option<&Vec<u8>>| match bytes {
            None => Was::Absent,
            Some(bytes) => cx.piles.keep(bytes).map_or(Was::Lost, Was::Kept),
        };
        let (before, after) = (keep(self.was.as_ref()), keep(self.now.as_ref()));
        let pile = |was: &Was| match was {
            Was::Kept(pile) => Some(pile.clone()),
            _ => None,
        };
        let (old, new) = self.texts();
        let (added, removed) = files::counts(&old, &new);
        let block = Block::Diff {
            file: Ref::File {
                path: self.name.clone(),
                line: None,
            },
            before: pile(&before),
            after: pile(&after),
            added,
            removed,
        };
        let touched = Touched {
            path: self.name.clone(),
            before,
            after,
        };
        (block, touched)
    }
}

/// Put it on the disk: every file, or, when one cannot be written, none.
fn write(changed: Vec<Changed>, cx: &Cx) -> Result<Done, String> {
    // A path was looked up again since the gate saw it: a link may be in its place now.
    if let Some(one) = changed.iter().find(|one| !cx.cleared.holds(&one.path)) {
        return Err(format!("{} leads somewhere else than before.", one.name));
    }
    let put = |path: &Path, bytes: Option<&Vec<u8>>| match bytes {
        Some(bytes) => files::write(path, bytes),
        None => files::remove(path),
    };
    for (n, one) in changed.iter().enumerate() {
        if let Err(error) = put(&one.path, one.now.as_ref()) {
            for before in changed.iter().take(n) {
                let _ = put(&before.path, before.was.as_ref());
            }
            return Err(format!("{}: {error}", one.name));
        }
    }
    let mut done = Done::ok(vec![]);
    for one in changed {
        cx.files.saw(&one.path);
        let (block, touched) = one.kept(cx);
        done.shown.push(block);
        done.touched.push(touched);
        if let Some(lines) = &one.news {
            done.shown.push(Block::text(format!(
                "{} had been changed since you read it:\n{lines}",
                one.name
            )));
        }
        let (old, new) = one.texts();
        if let Some(why) = broken(&one.path, &old, &new) {
            done.shown.push(Block::text(format!("{}: {why}", one.name)));
        }
    }
    Ok(done)
}

/// A file's bytes, or `None` when there is none.
fn read(path: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{name}: {error}")),
    };
    if !meta.is_file() {
        return Err(format!("{name} is not an ordinary file."));
    }
    if meta.len() > LARGE {
        return Err(format!("{name} is over 10 MB: change it with a command."));
    }
    std::fs::read(path)
        .map(Some)
        .map_err(|error| format!("{name}: {error}"))
}

/// Why `old` could not be replaced.
#[derive(Debug, PartialEq, Eq)]
enum Miss {
    /// Not there; the lines most like it.
    None(String),
    Many(Vec<usize>),
    Said(String),
}

fn line_of(text: &str, at: usize) -> usize {
    text.get(..at).unwrap_or_default().matches('\n').count() + 1
}

fn replace(
    text: &mut String,
    written: &mut Vec<Range<usize>>,
    old: &str,
    new: &str,
    all: bool,
) -> Result<(), Miss> {
    // The file's own line ends are put back when it is written.
    let (old, new) = if text.contains("\r\n") {
        (old.to_owned(), new.to_owned())
    } else {
        (old.replace("\r\n", "\n"), new.replace("\r\n", "\n"))
    };
    if old.is_empty() {
        return Err(Miss::Said(
            "`old` is empty: `create` makes a file.".to_owned(),
        ));
    }
    if old == new {
        return Err(Miss::Said("`old` and `new` are the same.".to_owned()));
    }
    let found: Vec<usize> = text.match_indices(&old).map(|(at, _)| at).collect();
    match found.as_slice() {
        [] => return Err(Miss::None(nearest(text, &old))),
        [_] => {}
        _ if all => {}
        many => {
            return Err(Miss::Many(
                many.iter().map(|at| line_of(text, *at)).collect(),
            ));
        }
    }
    for at in found.into_iter().rev() {
        let range = at..at + old.len();
        if !all
            && written
                .iter()
                .any(|w| w.start < range.end && range.start < w.end)
        {
            return Err(Miss::Said(
                "it changes text that an earlier change of this call wrote: make them one change."
                    .to_owned(),
            ));
        }
        text.replace_range(range.clone(), &new);
        let shift = |n: usize| {
            if n >= range.end {
                n - range.end + range.start + new.len()
            } else {
                n
            }
        };
        for w in written.iter_mut() {
            *w = shift(w.start)..shift(w.end);
        }
        written.push(at..at + new.len());
    }
    Ok(())
}

/// The part of `text` that begins with the line `old` begins with, or has its longest line.
fn nearest(text: &str, old: &str) -> String {
    let wanted: Vec<&str> = old
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let lines: Vec<&str> = text.lines().collect();
    let first = wanted.first().copied().unwrap_or_default();
    let longest = wanted
        .iter()
        .copied()
        .max_by_key(|l| l.len())
        .unwrap_or_default();
    let place = [first, longest].iter().find_map(|w| {
        let is_same = |l: &&str| l.trim() == *w;
        let is_like = |l: &&str| w.len() > 8 && l.contains(*w);
        let at = lines.iter().position(|l| is_same(l) || is_like(l))?;
        let before = wanted.iter().position(|l| l == w).unwrap_or(0);
        Some(at.saturating_sub(before))
    });
    let Some(at) = place.filter(|_| !first.is_empty()) else {
        return String::new();
    };
    let shown: Vec<&str> = lines
        .iter()
        .skip(at)
        .take(old.lines().count().clamp(1, 40))
        .copied()
        .collect();
    format!(
        "Lines {} to {}:\n{}",
        at + 1,
        at + shown.len(),
        shown.join("\n")
    )
}

/// What is wrong with a file that could be read as data before this change, and now cannot.
fn broken(path: &Path, old: &str, new: &str) -> Option<String> {
    if path.extension()? != "json" || new.trim().is_empty() {
        return None;
    }
    let reads = |text: &str| crate::model::jsonc::parse(text).is_some();
    if reads(new) || !(old.is_empty() || reads(old)) {
        return None;
    }
    let error = serde_json::from_str::<serde::de::IgnoredAny>(new).err()?;
    Some(format!("this is no JSON any more: {error}"))
}

impl files::Files {
    /// The words for a replacement that found nothing, or too much.
    fn missed(&self, path: &Path, name: &str, why: &Miss) -> String {
        match why {
            Miss::Said(why) => format!("{name}: {why}"),
            Miss::Many(lines) => {
                let shown: Vec<String> = lines.iter().take(10).map(usize::to_string).collect();
                format!(
                    "{name}: `old` is there {} times, at lines {}. Give more of the text around it, or set `all`.",
                    lines.len(),
                    shown.join(", ")
                )
            }
            Miss::None(near) => {
                let mut said = format!("{name}: `old` is not in the file as you wrote it.");
                if let Since::Changed(Some(lines)) = self.since(path) {
                    said.push_str(" It was changed since you read it:\n");
                    said.push_str(&lines);
                } else if near.is_empty() {
                    said.push_str(" Read it again.");
                }
                if !near.is_empty() {
                    said.push('\n');
                    said.push_str(near);
                }
                // What it says next would be no better: the whole content always fits.
                if self.missed_before(path) {
                    said.push_str(
                        "\nThis is the second time: read the file and give it whole with `create`.",
                    );
                }
                said
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{cx, held};
    use super::*;
    use crate::session::block::say_all;
    use crate::session::event::RunEnd;

    fn edit(cx: &Cx, input: &Value) -> (RunEnd, String) {
        let done = held(Edit.run(input, cx));
        (done.how, say_all(&done.shown))
    }

    fn text(cx: &Cx, name: &str) -> String {
        std::fs::read_to_string(cx.cwd.join(name)).unwrap_or_else(|_| "-".into())
    }

    #[test]
    fn many_changes_are_made_together_or_not_at_all() {
        let (_dir, cx) = cx();
        std::fs::write(cx.cwd.join("a"), "one\ntwo\n").unwrap();
        std::fs::write(cx.cwd.join("b"), "\u{feff}x\r\ny\r\n").unwrap();
        let bad = json!({"changes": [
            {"path": "a", "old": "one", "new": "1"},
            {"path": "new/c", "create": "c"},
            {"path": "b", "old": "nothing", "new": "z"},
        ]});
        let (how, said) = edit(&cx, &bad);
        assert_eq!(how, RunEnd::Failed { exit: None });
        assert!(said.starts_with("Change 3 of 3") && said.ends_with("Nothing was changed."));
        assert_eq!(
            (text(&cx, "a").as_str(), text(&cx, "new/c").as_str()),
            ("one\ntwo\n", "-")
        );
        let good = json!({"changes": [
            {"path": "a", "old": "one", "new": "1"},
            {"path": "a", "old": "two", "new": "2"},
            {"path": "new/c", "create": "c"},
            {"path": "b", "old": "x\ny", "new": "x\nz\ny"},
        ], "then": "cat a; exit 3", "whatever": 1});
        let done = held(Edit.run(&good, &cx));
        let said = say_all(&done.shown);
        assert_eq!(done.how, RunEnd::Failed { exit: Some(3) }, "{said}");
        assert!(
            said.contains("a: +2 -2") && said.contains("1\n2\n"),
            "{said}"
        );
        assert_eq!(text(&cx, "b"), "\u{feff}x\r\nz\r\ny\r\n");
        assert_eq!(done.touched.len(), 3);
        let slow = json!({"path": "b", "create": "", "then": "sleep 3", "seconds": 1});
        let (_, said) = edit(&cx, &slow);
        assert!(said.contains("Still running as #"), "{said}");
        let (how, _) = edit(&cx, &json!({"path": "a", "move_to": "d"}));
        assert_eq!(how, RunEnd::Ok);
        assert_eq!(
            (text(&cx, "a").as_str(), text(&cx, "d").as_str()),
            ("-", "1\n2\n")
        );
    }

    #[test]
    fn a_change_without_a_path_is_in_the_file_before_it_and_a_check_runs_without_a_change() {
        let (_dir, cx) = cx();
        std::fs::write(cx.cwd.join("a"), "one two\n").unwrap();
        cx.files.saw(&cx.cwd.join("a"));
        let input = json!({ "changes": [
            { "path": "a", "old": "one", "new": "1" }, { "old": "two", "new": "2" },
        ] });
        assert_eq!(Edit.acts(&input, &cx.cwd).len(), 2, "the gate sees both");
        let (how, out) = edit(&cx, &input);
        assert_eq!(how, RunEnd::Ok, "{out}");
        assert_eq!(text(&cx, "a"), "1 2\n");
        let (how, out) = edit(&cx, &json!({ "changes": [], "then": "echo checked" }));
        assert_eq!(how, RunEnd::Ok, "{out}");
        assert!(out.contains("checked"), "{out}");
    }

    #[test]
    fn a_change_that_names_no_file_is_in_the_one_that_was_read_and_has_it() {
        let (_dir, cx) = cx();
        for (name, all) in [("a", "one two\n"), ("b", "two three\n"), ("c", "four\n")] {
            std::fs::write(cx.cwd.join(name), all).unwrap();
        }
        cx.files.saw(&cx.cwd.join("a"));
        cx.files.saw(&cx.cwd.join("b"));
        let change = |old: &str| {
            let input = json!({ "changes": [{ "old": old, "new": "1" }] });
            let whole = Edit.whole(&input, &cx);
            let acts = Edit.acts(&whole, &cx.cwd).len();
            (acts, edit(&cx, &whole).0)
        };
        assert_eq!(change("one"), (1, RunEnd::Ok), "the gate sees it too");
        assert_eq!(text(&cx, "a"), "1 two\n");
        let refused = (0, RunEnd::Failed { exit: None });
        assert_eq!(change("two"), refused, "it is in both");
        assert_eq!(change("four"), refused, "this one was never read");
        let line = "a line that a command has shown\n";
        std::fs::write(cx.cwd.join("c"), line).unwrap();
        assert_eq!(change(line.trim()), (1, RunEnd::Ok), "it is in no other");
        let line = "a line of two files that nobody read\n";
        for name in ["d", "e"] {
            std::fs::write(cx.cwd.join(name), line).unwrap();
        }
        assert_eq!(change(line.trim()), refused, "it is in two");
        let with_a_blank =
            json!({ "changes": [{ "new": " " }, { "path": "a", "old": "two", "new": "2" }] });
        let (how, said) = edit(&cx, &Edit.whole(&with_a_blank, &cx));
        assert_eq!(how, RunEnd::Ok, "{said}");
    }

    #[test]
    fn a_change_that_changes_nothing_does_not_hold_up_the_others() {
        let (_dir, cx) = cx();
        std::fs::write(cx.cwd.join("a"), "one two\n").unwrap();
        cx.files.saw(&cx.cwd.join("a"));
        let idle = json!({ "path": "a", "old": "two", "new": "two" });
        let real = json!({ "path": "a", "old": "one", "new": "1" });
        let give = |changes: Value| edit(&cx, &Edit.whole(&json!({ "changes": changes }), &cx));
        let (how, said) = give(json!([idle, real]));
        assert_eq!(how, RunEnd::Ok, "{said}");
        assert_eq!(text(&cx, "a"), "1 two\n");
        let (how, said) = give(json!([idle]));
        assert_eq!(how, RunEnd::Failed { exit: None });
        assert!(said.contains("are the same"), "{said}");
    }

    #[test]
    fn stars_that_stand_for_a_secret_are_not_written_into_its_file() {
        let (_dir, cx) = cx();
        let all = "key: Bearer aB3dE5gH7jK9mN1pQ3\nport: 1\n";
        for (name, all) in [("a", all), ("b", "pin: ****\n")] {
            std::fs::write(cx.cwd.join(name), all).unwrap();
            cx.files.saw(&cx.cwd.join(name));
        }
        let shown = "key: Bearer ****\nport: 1";
        for change in [
            json!({ "path": "a", "old": shown, "new": "port: 2" }),
            json!({ "path": "a", "old": "port: 1", "new": "port: 1\nold: Bearer ****" }),
            json!({ "path": "a", "create": shown }),
        ] {
            let (how, said) = edit(&cx, &json!({ "changes": [change] }));
            assert_eq!(how, RunEnd::Failed { exit: None });
            assert!(said.contains("stands for a secret"), "{said}");
        }
        assert_eq!(text(&cx, "a"), all);
        for change in [
            json!({ "path": "a", "old": "port: 1", "new": "port: 2" }),
            json!({ "path": "b", "old": "pin: ****", "new": "pin: *****" }),
        ] {
            assert_eq!(edit(&cx, &json!({ "changes": [change] })).0, RunEnd::Ok);
        }
    }

    #[test]
    fn what_cannot_be_meant_is_refused_with_what_is_there() {
        let (_dir, cx) = cx();
        std::fs::write(cx.cwd.join("a"), "fn one() {\n    go();\n}\n\ngo();\n").unwrap();
        let why = |changes: Value| {
            let (how, said) = edit(&cx, &json!({ "changes": changes }));
            assert_eq!(how, RunEnd::Failed { exit: None }, "{said}");
            said
        };
        assert!(why(json!([{"path":"a","old":"go();","new":"x"}])).contains("at lines 2, 5"));
        let near = why(json!([{"path":"a","old":"fn one() {\n  go();","new":"x"}]));
        assert!(
            near.contains("Lines 1 to 2:\nfn one() {\n    go();"),
            "{near}"
        );
        let twice = why(json!([{"path":"a","old":"absent","new":"x"}]));
        assert!(twice.contains("whole with `create`"), "{twice}");
        let over = why(json!([
            {"path":"a","old":"fn one","new":"fn two"},
            {"path":"a","old":"two()","new":"three()"},
        ]));
        assert!(over.contains("an earlier change"), "{over}");
        assert!(why(json!([{"path":"a","create":"x"}])).contains("read it before"));
        assert!(why(json!([{"path":"b","delete":true}])).contains("does not exist"));
        assert!(why(json!([{"path":"a","delete":true,"create":""}])).contains("a change has"));
        assert_eq!(text(&cx, "a").lines().count(), 5);
    }

    #[test]
    fn a_file_somebody_changed_is_edited_where_it_still_fits_and_never_replaced_whole() {
        let (_dir, cx) = cx();
        let path = cx.cwd.join("a");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        cx.files.saw(&path);
        std::fs::write(&path, "one\n2\nmore\n").unwrap();
        let (how, said) = edit(&cx, &json!({"path":"a","create":"x"}));
        assert_eq!(how, RunEnd::Failed { exit: None });
        assert!(said.contains("2- two\n2+ 2\n3+ more"), "{said}");
        let (how, said) = edit(&cx, &json!({"path":"a","old":"one","new":"1"}));
        assert_eq!(how, RunEnd::Ok);
        assert!(said.contains("changed since you read it"), "{said}");
        assert_eq!(text(&cx, "a"), "1\n2\nmore\n");
        let (_, said) = edit(&cx, &json!({"path":"b.json","create":"{\"a\":1,}"}));
        assert!(
            !said.contains("no JSON"),
            "a comment or a last comma is fine: {said}"
        );
        let (_, said) = edit(&cx, &json!({"path":"b.json","old":"1,}","new":"1"}));
        assert!(said.contains("no JSON any more"), "{said}");
    }
}
