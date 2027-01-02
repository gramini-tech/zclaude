//! What an editor is shown and what its answers mean, without a session. The exchange itself is
//! in `router/tests/editor.rs`.

use std::path::Path;

use serde_json::{Value, json};

use super::asks::{self, Shape, answer, from_words, shape};
use super::updates::View;
use super::{asked_below, said, sessions};
use crate::model::spelling::whole;
use crate::session::ask::{Ask, allow, deny};
use crate::session::block::Block;
use crate::session::event::Event;
use crate::session::live::Delta;

fn ask(want: &Value) -> Ask {
    let ask = json!({ "id": "q1", "from": "s", "title": "Which one?", "want": want });
    serde_json::from_value(ask).unwrap()
}

fn permit() -> Ask {
    ask(&json!({ "kind": "permit", "grants": [
        { "label": "Allow once", "what": "make", "scope": "once" },
        { "label": "Allow for the session", "what": "make", "scope": "session" },
    ] }))
}

fn field(key: &str, is: &Value) -> Value {
    json!({ "key": key, "label": key, "is": is, "required": true })
}

fn form(fields: &[Value]) -> Ask {
    ask(&json!({ "kind": "form", "fields": fields }))
}

fn choice(many: bool, free: bool) -> Value {
    json!({ "kind": "choice", "many": many, "free": free, "options": [
        { "value": "a", "label": "The old one" }, { "value": "b", "label": "The new one" },
    ] })
}

#[test]
fn words_grant_only_what_they_name() {
    let ask = permit();
    for (said, meant) in [
        ("1", allow(0)),
        ("yes", allow(0)),
        ("2", allow(1)),
        ("allow for the session", allow(1)),
        ("no", deny("")),
        ("use the other script", deny("use the other script")),
        ("yes, but only the first", deny("yes, but only the first")),
    ] {
        assert_eq!(from_words(&ask, said), Ok(meant), "{said}");
    }
    assert!(from_words(&ask, "3").is_err(), "there is no third");
    assert!(from_words(&ask, "0").is_err());
}

#[test]
fn what_wants_a_terminal_is_shown_whole_and_can_only_be_refused() {
    let want = json!({ "kind": "run", "command": "sudo a &&\n  b", "folder": "/w" });
    let ask: Ask = serde_json::from_value(json!({ "id": "a", "from": "s", "title": "Run it?",
        "want": want }))
    .unwrap();
    let shown = asks::words(&ask);
    assert!(shown.contains("sudo a &&\n  b") && shown.contains("browser deck"));
    assert!(from_words(&ask, "yes").is_err());
    assert_eq!(from_words(&ask, "no"), Ok(deny("")));
    assert_eq!(from_words(&ask, "use b alone"), Ok(deny("use b alone")));
}

#[test]
fn words_fill_a_form_and_what_does_not_fit_is_said() {
    let one = |is: &Value, said: &str| {
        let filled = from_words(&form(&[field("x", is)]), said);
        filled.map(|value| value["x"].clone())
    };
    assert_eq!(one(&choice(false, false), "2"), Ok(json!("b")));
    assert_eq!(one(&choice(false, false), "the OLD one"), Ok(json!("a")));
    assert!(one(&choice(false, false), "neither").is_err());
    assert_eq!(one(&choice(false, true), "neither"), Ok(json!("neither")));
    assert_eq!(one(&choice(true, false), "1, 2"), Ok(json!(["a", "b"])));
    assert_eq!(one(&json!({ "kind": "switch" }), "Yes"), Ok(json!(true)));
    assert!(one(&json!({ "kind": "switch" }), "perhaps").is_err());
    let number = json!({ "kind": "number", "min": 1.0 });
    assert_eq!(one(&number, " 7 "), Ok(json!(7)));
    assert!(one(&number, "seven").is_err() && one(&number, "0").is_err());
    let text = json!({ "kind": "text", "lines": 4 });
    assert_eq!(one(&text, "two\nlines"), Ok(json!("two\nlines")));
    let secret = one(&json!({ "kind": "secret" }), "hunter2").unwrap_err();
    assert!(secret.contains("cdeck open") && !secret.contains("hunter2"));
    let two = form(&[field("which", &choice(false, false)), field("why", &text)]);
    assert_eq!(
        from_words(&two, "2\n\nit is unused"),
        Ok(json!({ "which": "b", "why": "it is unused" }))
    );
    assert!(from_words(&two, "2").is_err(), "one is missing");
}

#[test]
fn a_question_takes_the_best_shape_the_editor_has() {
    let shaped = |ask: &Ask, forms: bool| shape(ask, &"s".into(), forms);
    let Shape::Permission(shown) = shaped(&permit(), true) else {
        panic!("a permission has its own buttons")
    };
    let kinds: Vec<&Value> = shown["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| &o["kind"])
        .collect();
    assert_eq!(kinds, ["allow_once", "allow_always", "reject_once"]);
    let plain = form(&[field("x", &choice(false, false))]);
    assert!(matches!(shaped(&plain, true), Shape::Form(_)));
    assert!(matches!(shaped(&plain, false), Shape::Permission(_)));
    let free = form(&[field("x", &choice(false, true))]);
    assert!(matches!(shaped(&free, false), Shape::Words(_)));
    let secret = form(&[field("x", &json!({ "kind": "secret" }))]);
    assert!(
        matches!(shaped(&secret, true), Shape::Words(_)),
        "no secret goes through an editor"
    );
    assert!(matches!(
        shaped(&ask(&json!({ "kind": "text" })), true),
        Shape::Form(_)
    ));
    let newer = ask(&json!({ "kind": "a_drawing" }));
    assert!(matches!(shaped(&newer, true), Shape::Words(_)));
}

#[test]
fn only_an_answer_of_the_kind_asked_for_counts() {
    let chosen = |option: &str| json!({ "outcome": { "outcome": "selected", "optionId": option } });
    let ask = permit();
    assert_eq!(answer(&ask, &chosen("1")), Some(allow(1)));
    assert_eq!(answer(&ask, &chosen("deny")), Some(deny("")));
    assert!(asks::is_refused(&ask, &deny("")) && !asks::is_refused(&ask, &allow(0)));
    let put_away = json!({ "outcome": { "outcome": "cancelled" } });
    for odd in [
        chosen("9"),
        chosen("always"),
        put_away,
        json!({}),
        json!(null),
    ] {
        assert_eq!(answer(&ask, &odd), None, "{odd}");
    }
    let accept = |content: Value| json!({ "action": "accept", "content": content });
    let free = form(&[field("x", &choice(false, true))]);
    let own = accept(json!({ "x": "a", "x_own": "a third" }));
    assert_eq!(answer(&free, &own), Some(json!({ "x": "a third" })));
    let blank = accept(json!({ "x": "a", "x_own": " " }));
    assert_eq!(answer(&free, &blank), Some(json!({ "x": "a" })));
    let many = form(&[field("x", &choice(true, true))]);
    let both = accept(json!({ "x": ["a"], "x_own": "c" }));
    assert_eq!(answer(&many, &both), Some(json!({ "x": ["a", "c"] })));
    let refused = json!({ "action": "decline", "content": { "x": "a" } });
    assert_eq!(answer(&free, &refused), None);
}

#[test]
fn a_prompt_keeps_its_words_first_and_names_the_files_it_points_at() {
    let cwd = &std::path::PathBuf::from(whole("/w"));
    let keep = |bytes: &[u8]| {
        assert_eq!(bytes, b"x");
        Ok("p1".into())
    };
    let of = |file: &str| {
        let drive = if cfg!(windows) { "/C:" } else { "" };
        format!("file://{drive}/w/{file}")
    };
    let link = |uri: &str| json!({ "type": "resource_link", "uri": uri, "name": "n" });
    let prompt = json!([
        { "type": "image", "data": "eA==", "mimeType": "image/png" },
        { "type": "text", "text": "Mend " },
        link(&of("src/a.rs#L3:9")),
        { "type": "text", "text": " like " },
        link(&of("my%20notes.md")),
        { "type": "text", "text": " and " },
        link("https://example.com/x"),
        { "type": "resource", "resource": { "uri": of("b.rs"), "text": "unsaved" } },
        { "type": "resource", "resource": { "uri": of("c.pdf"), "blob": "eA==" } },
    ]);
    let blocks = said::blocks(&prompt, cwd, &keep).unwrap();
    assert_eq!(
        blocks[0],
        Block::text(
            "Mend @src/a.rs (lines 3-9) like `my notes.md` and https://example.com/xb.rsc.pdf"
        )
    );
    assert!(matches!(&blocks[1], Block::Image { pile, .. } if pile.0 == "p1"));
    assert!(matches!(&blocks[2], Block::Code { text, .. } if text == "unsaved"));
    assert!(matches!(&blocks[3], Block::Image { alt, .. } if alt == "c.pdf"));
    let odd = json!([{ "type": "image", "data": "%%" }]);
    assert!(said::blocks(&odd, cwd, &keep).is_err());
}

fn event(seq: u64, body: &Value) -> Event {
    let mut event = json!({ "seq": seq, "at_ms": 1 });
    let into = event.as_object_mut().unwrap();
    into.extend(body.as_object().unwrap().clone());
    serde_json::from_value(event).unwrap()
}

fn take(view: &mut View, seq: u64, body: &Value) -> Vec<Value> {
    let read = |pile: &crate::session::ids::PileId| Some(format!("was {}", pile.0).into_bytes());
    let updates = view.take(&event(seq, body), false, &read);
    let is_shown = |u: &Value| u["sessionUpdate"] != "session_info_update";
    updates.into_iter().filter(is_shown).collect()
}

fn delta(view: &mut View, text: &str) -> Option<String> {
    let delta: Delta = serde_json::from_value(json!({ "item": "r", "text": text })).unwrap();
    let told = view.delta(&delta)?;
    Some(told["content"]["text"].as_str().unwrap().to_owned())
}

fn replied(text: &str) -> Value {
    json!({ "event": "replied", "id": "r", "upto": 1, "stop": "done",
        "parts": [{ "type": "text", "text": text }] })
}

#[test]
fn what_was_streamed_is_not_said_again() {
    let mut view = View::of(Path::new(&whole("/w")));
    assert_eq!(delta(&mut view, "\n\n"), None, "no empty lines first");
    assert_eq!(delta(&mut view, "Hel").as_deref(), Some("Hel"));
    assert_eq!(delta(&mut view, "lo ").as_deref(), Some("lo "));
    let rest = take(&mut view, 1, &replied("\n\nHello you"));
    assert_eq!(rest.len(), 1, "{rest:?}");
    assert_eq!(rest[0]["content"]["text"], "you");
    let whole = take(&mut view, 2, &replied("Hello you"));
    assert_eq!(whole[0]["content"]["text"], "Hello you", "never streamed");
    delta(&mut view, "Hxllo");
    let again = take(&mut view, 3, &replied("Hello you"));
    assert_eq!(
        again[0]["content"]["text"], "\n\nHello you",
        "words were lost"
    );
}

#[test]
fn a_change_is_a_diff_and_a_command_keeps_its_lines() {
    let mut view = View::of(Path::new(&whole("/w")));
    let called = |id: &str, name: &str, input: Value| {
        json!({ "event": "replied", "id": id, "upto": 1, "stop": "calls",
            "parts": [{ "type": "tool_use", "id": id, "name": name, "input": input }] })
    };
    let edit = json!({ "changes": [{ "path": "a.rs", "old": "x", "new": "y" }] });
    let shown = take(&mut view, 1, &called("c1", "edit", edit));
    assert_eq!(shown[0]["kind"], "edit");
    assert_eq!(shown[0]["locations"][0]["path"], whole("/w/a.rs"));
    let diff = json!({ "kind": "diff", "file": { "to": "file", "path": "a.rs" },
        "before": "1", "after": "2", "added": 1, "removed": 1 });
    let ran = |call: &str, block: Value| json!({ "event": "ran", "call": call, "how": "ok", "shown": [block] });
    let shown = take(&mut view, 2, &ran("c1", diff));
    let change = &shown[0]["content"][0];
    assert_eq!(
        (
            &change["type"],
            &change["path"],
            &change["oldText"],
            &change["newText"]
        ),
        (
            &json!("diff"),
            &json!(whole("/w/a.rs")),
            &json!("was 1"),
            &json!("was 2")
        )
    );
    let shown = take(&mut view, 3, &called("c2", "shell", json!({ "run": "ls" })));
    assert_eq!(shown[0]["kind"], "execute");
    let printed = json!({ "kind": "text", "text": "a\n```\nb" });
    let shown = take(&mut view, 4, &ran("c2", printed));
    let text = &shown[0]["content"][0]["content"]["text"];
    assert_eq!(
        text, "````\na\n```\nb\n````",
        "nothing in it closes the fence"
    );
}

#[test]
fn a_file_that_is_given_is_a_link_that_the_editor_opens() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("a report.html");
    let mut view = View::of(Path::new("/w"));
    let file =
        json!({ "kind": "file", "file": { "to": "file", "path": at }, "pile": "h1", "len": 12 });
    let said = take(
        &mut view,
        1,
        &json!({ "event": "rang", "text": "Read it.", "files": [file] }),
    );
    let [words, link] = said.as_slice() else {
        panic!("{said:?}");
    };
    assert_eq!(words["content"]["text"], "Read it.");
    let link = &link["content"];
    assert_eq!(
        (&link["type"], &link["name"]),
        (&json!("resource_link"), &json!("a report.html"))
    );
    let uri = link["uri"].as_str().unwrap();
    assert!(
        uri.starts_with("file:///") && uri.ends_with("a%20report.html"),
        "{uri}"
    );
}

#[test]
fn the_open_list_is_the_editor_s_plan() {
    let mut view = View::of(Path::new(&whole("/w")));
    let listed =
        |item: &str, change: Value| json!({ "event": "listed", "item": item, "change": change });
    let add = |text: &str| json!({ "do": "add", "text": text });
    take(&mut view, 1, &listed("1", add("mend it")));
    let plan = take(&mut view, 2, &listed("2", add("say so")));
    let entries = plan[0]["entries"].as_array().unwrap();
    let states: Vec<&Value> = entries.iter().map(|e| &e["status"]).collect();
    assert_eq!(states, ["pending", "pending"]);
    let drop = json!({ "do": "drop", "owner_words": "leave it" });
    let plan = take(&mut view, 3, &listed("2", drop));
    assert_eq!(plan[0]["entries"][1]["status"], "completed");
    assert_eq!(plan[0]["entries"][1]["content"], "say so (cancelled)");
}

#[test]
fn a_child_s_question_is_found_and_children_are_in_no_list() {
    let row = |id: &str, root: &str, parent: Value, asks: Value| {
        json!({
            "opened": { "id": id, "root": root, "parent": parent, "cwd": "/w" },
            "now": { "title": "T", "at_ms": 0, "asks": asks },
        })
    };
    let open = json!([permit()]);
    let listed = json!({ "teams": [
        row("s", "s", Value::Null, open.clone()),
        row("c", "s", json!("s"), open.clone()),
        row("x", "y", json!("y"), open),
    ] });
    let found = asked_below(&listed, &"s".into());
    let of: Vec<&str> = found.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(of, ["c"]);
    let shown = sessions(&listed, Some("/w"));
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["sessionId"], "s");
    assert_eq!(shown[0]["updatedAt"], "1970-01-01T00:00:00.000Z");
}
