//! `list`: what the person asked for and what is open. A question stays open until it is answered;
//! a piece of work is closed with the call that shows it works, and only as far as that call shows;
//! an ask is dropped with the person's own words.

use std::path::Path;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::input::one_or_many;
use super::{Cx, Done, Tool, Touch};
use crate::native::gate::act::Act;
use crate::native::opinion::{Shows, Step, Work, is_prose, is_scratch};
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Event, Level, ListChange, RunEnd};
use crate::session::ids::{CallId, ItemId};
use crate::session::reading::{Item, ItemEnd};

pub struct List;

#[derive(Debug, Default, Deserialize)]
struct Input {
    #[serde(default, deserialize_with = "one_or_many")]
    add: Vec<Add>,
    #[serde(default, deserialize_with = "one_or_many")]
    close: Vec<Close>,
    #[serde(rename = "drop")]
    dropped: Option<Drop1>,
    note: Option<Note>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Add {
    Text(String),
    Whole {
        text: String,
        #[serde(default)]
        question: Option<bool>,
    },
}

#[derive(Debug, Deserialize)]
struct Close {
    item: String,
    evidence: Option<String>,
    level: Option<Level>,
}

#[derive(Debug, Deserialize)]
struct Drop1 {
    item: String,
    owner_words: String,
}

#[derive(Debug, Deserialize)]
struct Note {
    text: String,
    when: Option<String>,
}

impl Tool for List {
    fn name(&self) -> &'static str {
        "list"
    }

    fn about(&self) -> &'static str {
        "The list of what was asked and is open. `add` every ask of a message as it arrives, a question with `question: true`: only an answer closes it. `close` items, all in one call, each with `evidence`, the command that showed it works, as you ran it (or the word `answer` for a question, in the reply that answers it); it must have succeeded after the last change to the files, and the item gets the level that it shows: compiles, checked, ran, observed, released. `drop` needs `owner_words`, what the user wrote that drops it. `note` keeps something to remember, with `when` it matters."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "add": { "type": "array", "items": {
                    "type": "object", "required": ["text"],
                    "properties": { "text": { "type": "string" }, "question": { "type": "boolean" } }
                } },
                "close": { "type": "array", "items": { "type": "object", "required": ["item", "evidence"], "properties": {
                    "item": { "type": "string" },
                    "evidence": { "type": "string", "description": "The command as it was run, the number of its output (#12), or `answer`" },
                    "level": { "type": "string", "enum": ["compiles", "checked", "ran", "observed", "released"] }
                } } },
                "drop": { "type": "object", "required": ["item", "owner_words"], "properties": {
                    "item": { "type": "string" }, "owner_words": { "type": "string" }
                } },
                "note": { "type": "object", "required": ["text"], "properties": {
                    "text": { "type": "string" }, "when": { "type": "string" }
                } }
            }
        })
    }

    fn touch(&self, _: &Value) -> Touch {
        // In its place among the calls: it may close with what ran just before.
        Touch::Write
    }

    fn acts(&self, input: &Value, _: &Path) -> Vec<Act> {
        vec![Act::harmless("TodoWrite", input.clone())]
    }

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        cx.whole(input, listed)
    }
}

fn listed(input: &Value, cx: &Cx) -> Done {
    let input: Input = match serde_json::from_value(input.clone()) {
        Ok(input) => input,
        Err(error) => return Done::failed(format!("Nothing was listed: {error}")),
    };
    if input.add.is_empty()
        && input.close.is_empty()
        && input.dropped.is_none()
        && input.note.is_none()
    {
        return Done::failed("Give one of `add`, `close`, `drop` or `note`.");
    }
    let mut said = Vec::new();
    if let Err(why) = change(&input, cx, &mut said) {
        said.push(why);
        return Done::failed(said.join("\n"));
    }
    said.push(open_items(cx));
    Done::ok(vec![Block::text(said.join("\n"))])
}

fn change(input: &Input, cx: &Cx, said: &mut Vec<String>) -> Result<(), String> {
    for add in &input.add {
        said.push(added(add, cx)?);
    }
    // One that stays open says why and holds up none of the others.
    let mut open = Vec::new();
    for close in &input.close {
        match closed(close, cx) {
            Ok(done) => said.push(done),
            Err(why) => open.push(why),
        }
    }
    if !open.is_empty() {
        return Err(open.join("\n"));
    }
    if let Some(dropped) = &input.dropped {
        said.push(drop_item(dropped, cx)?);
    }
    if let Some(note) = &input.note {
        let text = note.text.trim();
        if text.is_empty() {
            return Err("A note needs `text`.".to_owned());
        }
        write(
            cx,
            Body::Noted {
                id: ItemId::fresh(),
                text: text.to_owned(),
                when: note.when.clone().filter(|w| !w.trim().is_empty()),
            },
        )?;
        said.push("Noted.".to_owned());
    }
    Ok(())
}

fn write(cx: &Cx, body: Body) -> Result<(), String> {
    cx.journal
        .append(body)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Judge by what the session has done.
fn judged<T>(cx: &Cx, look: impl FnOnce(&Work<'_>) -> Result<T, String>) -> Result<T, String> {
    let told = cx.past.with(cx, look);
    told.unwrap_or_else(|error| Err(error.to_string()))
}

fn added(add: &Add, cx: &Cx) -> Result<String, String> {
    let (text, question) = match add {
        Add::Text(text) => (text, None),
        Add::Whole { text, question } => (text, *question),
    };
    let text = text.trim().to_owned();
    if text.is_empty() {
        return Err("An item needs a text.".to_owned());
    }
    let question = question.unwrap_or_else(|| text.ends_with('?'));
    let list = cx.journal.list();
    if let Some((id, _)) = list.iter().find(|(_, i)| i.end.is_none() && i.text == text) {
        return Ok(format!("Already open as {id}."));
    }
    let id = ItemId(format!("i{}", list.len() + 1));
    let body = Body::Listed {
        item: id.clone(),
        change: ListChange::Add { text, question },
    };
    write(cx, body)?;
    let kind = if question { " (a question)" } else { "" };
    Ok(format!("Added {id}{kind}."))
}

/// The open item that is named by its id or by its text.
fn item_of(cx: &Cx, name: &str) -> Result<(ItemId, Item), String> {
    let name = name.trim();
    let list = cx.journal.list();
    let exact = list
        .iter()
        .find(|(id, item)| id.0 == name || item.text == name);
    // By a part of its words too, when only one that is open has them.
    let part = || {
        let mut with = list
            .iter()
            .filter(|(_, item)| item.end.is_none() && item.text.contains(name));
        with.next().filter(|_| with.next().is_none())
    };
    let Some((id, item)) = exact.or_else(part) else {
        return Err(format!(
            "There is no item {name:?} on the list. {}",
            open_items(cx)
        ));
    };
    match &item.end {
        None => Ok((id.clone(), item.clone())),
        Some(ItemEnd::Closed { .. }) => Err(format!("{id} is closed already.")),
        Some(ItemEnd::Dropped { .. }) => Err(format!("{id} was dropped.")),
    }
}

fn closed(close: &Close, cx: &Cx) -> Result<String, String> {
    let (id, item) = item_of(cx, &close.item)?;
    let evidence = close.evidence.as_deref().map(str::trim).unwrap_or_default();
    if evidence.is_empty() {
        return Err(format!(
            "{id} stays open: give `evidence`, the command that showed it works."
        ));
    }
    let is_answered = evidence == "answer" || item.text.contains('?');
    let (evidence, shown) = if item.question && is_answered {
        judged(cx, |work| answered(work, &id))?
    } else {
        judged(cx, |work| shown_by(work, evidence))?
    };
    // A lower claim is taken, a higher one is not.
    let level = close.level.map_or(shown, |claimed| claimed.min(shown));
    let body = Body::Listed {
        item: id.clone(),
        change: ListChange::Close { evidence, level },
    };
    write(cx, body)?;
    let higher = close.level.filter(|claimed| *claimed > shown);
    let higher =
        higher.map(|claimed| format!(" That shows no more than this, not `{}`.", word(claimed)));
    Ok(format!(
        "Closed {id} as {}.{}",
        word(level),
        higher.unwrap_or_default()
    ))
}

const fn word(level: Level) -> &'static str {
    match level {
        Level::Compiles => "compiles",
        Level::Checked => "checked",
        Level::Ran => "ran",
        Level::Observed => "observed",
        Level::Released => "released",
    }
}

/// A question is answered once the reply that holds the answer was written after it was asked.
fn answered(work: &Work<'_>, id: &ItemId) -> Result<(CallId, Level), String> {
    let added = work
        .events
        .iter()
        .position(|e| matches!(&e.body, Body::Listed { item, change: ListChange::Add { .. } } if item == id))
        .unwrap_or_default();
    // The reply that closes it holds its own call too, so its words count.
    let has_words = work.events.iter().skip(added).any(|e| match &e.body {
        Body::Replied { parts, .. } => parts.iter().any(
            |p| matches!(p, crate::session::event::Part::Text { text } if !text.trim().is_empty()),
        ),
        Body::Answered {
            by: Author::Owner { .. },
            ..
        } => true,
        _ => false,
    });
    if has_words {
        Ok((CallId("answer".to_owned()), Level::Observed))
    } else {
        Err(format!(
            "{id} is a question and stays open: only an answer closes it. Close it in the reply that has your answer."
        ))
    }
}

/// The level that a call shows.
fn level_of(step: &Step<'_>, after_release_or_run: bool) -> Option<Level> {
    if let Some(shows) = step.shows() {
        return Some(match shows {
            // A look at what it did, after it ran: its effect was read back.
            Shows::Read if after_release_or_run => Level::Observed,
            Shows::Read => return None,
            Shows::Build => Level::Compiles,
            Shows::Lint | Shows::Test => Level::Checked,
            Shows::Run => Level::Ran,
            Shows::Release => Level::Released,
        });
    }
    match step.name {
        "look" | "web" if after_release_or_run => Some(Level::Observed),
        "more" => Some(Level::Ran),
        _ => None,
    }
}

/// Whether a step changed something that a program is made of.
fn changes_code<'a>(step: &Step<'a>) -> Vec<&'a str> {
    step.touched
        .iter()
        .map(|t| t.path.as_str())
        .filter(|p| !is_prose(p) && !is_scratch(p))
        .collect()
}

/// The call `evidence` names, and the level it shows. The error says what is missing.
fn shown_by(work: &Work<'_>, evidence: &str) -> Result<(CallId, Level), String> {
    let steps = work.steps();
    // `#21: the tests, exit 0; red before in #4` names two outputs, and the newest is what shows it.
    let numbered = || {
        let named = evidence.split('#').skip(1).filter_map(|rest| {
            let end = rest.find(|c: char| !c.is_ascii_digit());
            let digits = rest.get(..end.unwrap_or(rest.len()))?;
            work.find(&format!("#{digits}"))
        });
        named.max()
    };
    let Some(at) = work.find(evidence).or_else(numbered) else {
        let last: Vec<String> = steps
            .iter()
            .rev()
            .filter_map(|s| {
                let command = s.command()?;
                let end = command.floor_char_boundary(100);
                let number = s.shown.iter().find_map(|b| match b {
                    Block::Output { pile, .. } => Some(format!("#{} ", pile.as_str())),
                    _ => None,
                });
                let command = command.get(..end).unwrap_or_default();
                Some(format!("{}`{command}`", number.unwrap_or_default()))
            })
            .take(5)
            .collect();
        return Err(format!(
            "No command `{}` has ended. Name one as it was run, or by its number. The last ones: {}.",
            evidence.chars().take(80).collect::<String>(),
            last.join(", ")
        ));
    };
    let Some(step) = steps.get(at) else {
        return Err(format!("There is no call {evidence:?}."));
    };
    if *step.how != RunEnd::Ok {
        return Err(format!(
            "{evidence} did not succeed, so it shows nothing: fix what it found and run it again."
        ));
    }
    if work.still_runs(step).is_some() {
        return Err(format!(
            "{evidence} still runs: wait for it (`shell` with `job` and `wait`) and close with that."
        ));
    }
    let changed: Vec<&str> = steps.iter().skip(at + 1).flat_map(changes_code).collect();
    if !changed.is_empty() {
        return Err(format!(
            "{evidence} is older than the last change to {}: run the check again and close with that.",
            changed.join(", ")
        ));
    }
    let ran_before = steps
        .iter()
        .take(at)
        .any(|s| *s.how == RunEnd::Ok && s.shows() >= Some(Shows::Run));
    let Some(level) = level_of(step, ran_before) else {
        return Err(format!(
            "{evidence} only reads, and nothing ran before it whose effect it could show: build, test or run it."
        ));
    };
    Ok((step.id.clone(), level))
}

fn drop_item(dropped: &Drop1, cx: &Cx) -> Result<String, String> {
    let (id, _) = item_of(cx, &dropped.item)?;
    let plain = |t: &str| {
        t.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let quoted = plain(&dropped.owner_words);
    if quoted.len() < 2 {
        return Err("`owner_words` are what the user wrote that drops it.".to_owned());
    }
    let is_theirs = |e: &Event| match &e.body {
        Body::Said {
            by: Author::Owner { .. },
            content,
            ..
        } => plain(&say_all(content)).contains(&quoted),
        Body::Answered {
            by: Author::Owner { .. },
            value,
            ..
        } => plain(&value.to_string()).contains(&quoted),
        _ => false,
    };
    if !judged(cx, |work| Ok(work.events.iter().any(|e| is_theirs(e))))? {
        return Err(format!(
            "{id} stays open: the user did not write {:?}. Quote their words, or ask them.",
            dropped.owner_words
        ));
    }
    let body = Body::Listed {
        item: id.clone(),
        change: ListChange::Drop {
            owner_words: dropped.owner_words.trim().to_owned(),
        },
    };
    write(cx, body)?;
    Ok(format!("Dropped {id}."))
}

/// What is still open, a line each.
fn open_items(cx: &Cx) -> String {
    let list = cx.journal.list();
    let open: Vec<String> = list
        .iter()
        .filter(|(_, i)| i.end.is_none())
        .map(|(id, i)| format!("- {id}: {}", i.text))
        .collect();
    if open.is_empty() {
        "Nothing is open.".to_owned()
    } else {
        format!("Open:\n{}", open.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::testkit::{cx, held};
    use super::*;
    use crate::session::event::{Call, Part, Stop, Touched, Was};

    fn text(done: &Done) -> String {
        say_all(&done.shown)
    }

    fn list(cx: &Cx, input: &Value) -> (bool, String) {
        let done = held(List.run(input, cx));
        (done.how == RunEnd::Ok, text(&done))
    }

    fn said(cx: &Cx, words: &str) {
        cx.journal
            .append(Body::Said {
                id: ItemId::fresh(),
                by: Author::Owner { at: "deck".into() },
                content: vec![Block::text(words)],
            })
            .unwrap();
    }

    /// A call and its result in the log.
    fn ran(cx: &Cx, id: &str, name: &str, input: Value, ok: bool, touched: &[&str]) {
        ran_with(cx, (id, name, input), ok, touched, None);
    }

    fn ran_with(
        cx: &Cx,
        (id, name, input): (&str, &str, Value),
        ok: bool,
        touched: &[&str],
        output: Option<&str>,
    ) {
        cx.journal
            .append(Body::Replied {
                id: ItemId::fresh(),
                upto: 0,
                parts: vec![Part::Call(Call {
                    id: id.into(),
                    name: name.into(),
                    input,
                })],
                stop: Stop::Calls,
                request: None,
                kept: None,
            })
            .unwrap();
        let touched = touched
            .iter()
            .map(|p| Touched {
                path: (*p).into(),
                before: Was::Absent,
                after: Was::Lost,
            })
            .collect();
        cx.journal
            .append(Body::Ran {
                call: id.into(),
                how: if ok {
                    RunEnd::Ok
                } else {
                    RunEnd::Failed { exit: Some(1) }
                },
                shown: output
                    .map(|number| Block::Output {
                        pile: number.into(),
                        from: 0,
                        len: 1,
                        exit: Some(0),
                    })
                    .into_iter()
                    .collect(),
                full: None,
                touched,
            })
            .unwrap();
    }

    fn command(cx: &Cx, id: &str, run: &str, ok: bool) {
        ran(cx, id, "shell", json!({ "run": run }), ok, &[]);
    }

    fn close(cx: &Cx, item: &str, evidence: &str) -> (bool, String) {
        list(cx, &json!({"close": {"item": item, "evidence": evidence}}))
    }

    #[test]
    fn an_item_is_closed_only_by_a_call_that_shows_it_and_is_newer_than_the_change() {
        let (_dir, cx) = cx();
        let (ok, out) = list(
            &cx,
            &json!({"add": [{"text": "parse dates"}, {"text": "and times"}]}),
        );
        assert!(ok && out.contains("- i1: parse dates"), "{out}");
        ran(&cx, "e1", "edit", json!({}), true, &["src/a.rs"]);
        command(&cx, "red", "cargo test dates", false);
        command(&cx, "green", "cargo test dates", true);
        command(&cx, "read", "cat src/a.rs", true);
        for (evidence, why) in [
            ("nothing", "No command"),
            ("red", "did not succeed"),
            ("e1", "only reads"),
            ("read", "only reads"),
        ] {
            let (ok, out) = close(&cx, "i1", evidence);
            assert!(!ok && out.contains(why), "{evidence}: {out}");
        }
        ran(
            &cx,
            "e2",
            "edit",
            json!({}),
            true,
            &["docs/a.md", "tmp/x.rs"],
        );
        let (ok, out) = close(&cx, "i1", "green");
        assert!(
            ok && out.contains("Closed i1 as checked."),
            "prose changes nothing: {out}"
        );
        list(&cx, &json!({"add": "by its words"}));
        let (ok, out) = close(&cx, "i3", "cargo  test dates");
        assert!(ok && out.contains("Closed i3 as checked."), "{out}");
        ran(&cx, "e3", "edit", json!({}), true, &["src/a.rs"]);
        let (ok, out) = close(&cx, "i2", "green");
        assert!(
            !ok && out.contains("older than the last change to src/a.rs"),
            "{out}"
        );
        assert!(!close(&cx, "i1", "green").0, "closed already");
        for (id, run, number) in [("a", "cargo test dates", "7"), ("b", "ls", "8")] {
            ran_with(
                &cx,
                (id, "shell", json!({ "run": run })),
                true,
                &[],
                Some(number),
            );
        }
        assert!(close(&cx, "i2", "#8").1.contains("only reads"));
        let unknown = close(&cx, "i2", "#9").1;
        assert!(
            unknown.contains("No command") && unknown.contains("#8 `"),
            "the last ones have their numbers: {unknown}"
        );
        let (ok, out) = close(&cx, "i2", "#7");
        assert!(ok && out.contains("Closed i2 as checked."), "{out}");
    }

    #[test]
    fn the_level_is_what_the_call_shows_and_no_higher() {
        let (_dir, cx) = cx();
        for n in 1..=6 {
            list(&cx, &json!({"add": [{"text": format!("item {n}")}]}));
        }
        command(&cx, "build", "cargo build", true);
        let (ok, out) = list(
            &cx,
            &json!({"close": {"item": "i1", "evidence": "build", "level": "ran"}}),
        );
        assert!(
            ok && out.contains("Closed i1 as compiles. That shows no more than this, not `ran`."),
            "{out}"
        );
        command(&cx, "lint", "cargo clippy", true);
        assert!(close(&cx, "i2", "lint").1.contains("as checked"));
        command(&cx, "run", "./target/debug/app --once", true);
        assert!(close(&cx, "i3", "run").1.contains("as ran"));
        command(&cx, "look", "cat out.json", true);
        assert!(close(&cx, "i4", "look").1.contains("as observed"));
        command(&cx, "push", "git push origin main", true);
        assert!(close(&cx, "i5", "push").1.contains("as released"));
        let (ok, out) = list(
            &cx,
            &json!({"close": {"item": "i6", "evidence": "push", "level": "checked"}}),
        );
        assert!(
            ok && out.contains("as checked"),
            "a lower claim is taken: {out}"
        );
    }

    #[test]
    fn an_item_is_found_by_a_part_of_its_words_and_a_call_by_its_output_with_words_after_it() {
        let (_dir, cx) = cx();
        list(
            &cx,
            &json!({"add": [{"text": "keep the reason", "question": true}, "`npm test` fails: make it pass."]}),
        );
        let run = json!({ "run": "npm test" });
        ran_with(&cx, ("t", "shell", run), true, &[], Some("21"));
        let (ok, out) = close(&cx, "e", "#21");
        assert!(
            !ok && out.contains("- i2: `npm test`"),
            "both have it: {out}"
        );
        let (ok, out) = close(&cx, "`npm test` fails", "#21: this command, exit 0");
        assert!(ok && out.contains("Closed i2 as checked."), "{out}");
        let (ok, out) = close(&cx, "i1", "#2: another");
        assert!(!ok && out.contains("No command"), "{out}");
        let (ok, out) = close(&cx, "i1", "#21, and #5 before it");
        assert!(ok && out.contains("Closed i1"), "it asks nothing: {out}");
        list(
            &cx,
            &json!({"add": ["a test that bites", "nothing else moved"]}),
        );
        for (id, ok, number) in [("red", false, "22"), ("green", true, "23")] {
            let run = json!({ "run": "npm test" });
            ran_with(&cx, (id, "shell", run), ok, &[], Some(number));
        }
        let (ok, out) = close(&cx, "i3", "#22 shows it red, #23 green");
        assert!(ok && out.contains("Closed i3 as checked."), "{out}");
        let (ok, out) = close(&cx, "i4", "npm test in #23: all of it");
        assert!(ok && out.contains("Closed i4 as checked."), "{out}");
        let (ok, out) = close(&cx, "i1", "npm test in #22");
        assert!(!ok, "{out}");
    }

    #[test]
    fn several_close_in_one_call_and_a_command_is_known_by_its_beginning() {
        let (_dir, cx) = cx();
        list(
            &cx,
            &json!({"add": ["parse dates", "and times", "and zones"]}),
        );
        command(
            &cx,
            "t",
            "cargo clippy --locked -p dates -- -D warnings",
            true,
        );
        let (ok, out) = list(
            &cx,
            &json!({"close": [
                {"item": "i1", "evidence": "cargo clippy --locked -p dates .."},
                {"item": "i2", "evidence": "nothing that was run"},
                {"item": "i3", "evidence": "cargo clippy --locked"}
            ]}),
        );
        assert!(
            !ok && out.contains("No command `nothing that was run`"),
            "{out}"
        );
        assert!(
            out.contains("Closed i1 as checked.") && out.contains("Closed i3 as checked."),
            "one that stays open holds up no other: {out}"
        );
        assert_eq!(cx.journal.now().open, 1);
        assert!(
            !close(&cx, "i2", "cargo clippy").0,
            "too short to be this one"
        );
        command(
            &cx,
            "u",
            "cd dates && cargo fmt --check --all 2>&1 | tail -3",
            true,
        );
        assert!(
            close(&cx, "i2", "cargo fmt --check --all").0,
            "the part that did it names it"
        );
    }

    #[test]
    fn a_question_is_closed_only_by_an_answer() {
        let (_dir, cx) = cx();
        list(&cx, &json!({"add": "why is it slow?"}));
        command(&cx, "t", "cargo test", true);
        let (ok, out) = close(&cx, "i1", "t");
        assert!(!ok && out.contains("only an answer"), "{out}");
        let (ok, out) = close(&cx, "i1", "answer");
        assert!(
            !ok && out.contains("the reply that has your answer"),
            "{out}"
        );
        cx.journal
            .append(Body::Replied {
                id: ItemId::fresh(),
                upto: 0,
                parts: vec![Part::Text {
                    text: "The index is missing.".into(),
                }],
                stop: Stop::Done,
                request: None,
                kept: None,
            })
            .unwrap();
        assert!(close(&cx, "i1", "answer").0);
        // Whatever is given beside an answer, it is the answer that closes.
        list(&cx, &json!({"add": "and is it safe?"}));
        let words = Body::Replied {
            id: ItemId::fresh(),
            upto: 0,
            parts: vec![Part::Text {
                text: "Yes.".into(),
            }],
            stop: Stop::Done,
            request: None,
            kept: None,
        };
        cx.journal.append(words).unwrap();
        let (ok, out) = close(&cx, "i2", "#39 git log: be36fae");
        assert!(ok, "{out}");
        assert_eq!(cx.journal.now().open, 0);
    }

    #[test]
    fn dropping_takes_the_persons_own_words() {
        let (_dir, cx) = cx();
        said(&cx, "Do the export.\nActually, forget the  PDF part.");
        list(&cx, &json!({"add": "PDF export"}));
        let by = |words: &str| {
            list(
                &cx,
                &json!({"drop": {"item": "PDF export", "owner_words": words}}),
            )
        };
        let (ok, out) = by("skip the PDF");
        assert!(!ok && out.contains("did not write"), "{out}");
        assert!(!by("").0);
        let (ok, out) = by("forget the PDF part");
        assert!(ok && out.contains("Nothing is open"), "{out}");
    }

    #[test]
    fn what_makes_no_sense_is_said_and_a_note_is_kept() {
        let (_dir, cx) = cx();
        assert!(!list(&cx, &json!({})).0);
        assert!(!list(&cx, &json!({"add": [{"text": " "}]})).0);
        assert!(!close(&cx, "i9", "x").0);
        assert!(!list(&cx, &json!({"note": {"text": ""}})).0);
        assert!(
            list(
                &cx,
                &json!({"note": {"text": "Retries are 3.", "when": "edit *.ts"}})
            )
            .0
        );
        list(&cx, &json!({"add": "a"}));
        assert!(
            list(&cx, &json!({"add": "a"}))
                .1
                .contains("Already open as i1")
        );
        let events = cx.journal.events().unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(&e.body, Body::Noted { when: Some(w), .. } if w == "edit *.ts"))
        );
    }
}
