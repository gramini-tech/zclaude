use serde_json::json;

use super::*;

fn texts(name: &str, base: Option<&str>, ours: &str, theirs: &str, later: bool) -> (String, bool) {
    let sides = Sides {
        base: base.map(str::as_bytes),
        ours: ours.as_bytes(),
        theirs: theirs.as_bytes(),
        theirs_is_later: later,
    };
    let done = merged(name, &sides);
    (String::from_utf8(done.content).unwrap(), done.is_lossy)
}

fn setting(key: &str, all: [&Value; 3], theirs_is_later: bool) -> (Value, bool) {
    let [base, ours, theirs] = all.map(ToString::to_string);
    let base = Some(&*base).filter(|base| *base != "null");
    let name = format!("settings.json#{key}");
    let (text, is_lossy) = texts(&name, base, &ours, &theirs, theirs_is_later);
    (serde_json::from_str(&text).unwrap(), is_lossy)
}

#[test]
fn an_index_has_what_either_side_added_and_not_what_one_removed() {
    let name = "projects/x/memory/MEMORY.md";
    let (base, ours, theirs) = ("a\nb\nc\n", "a\nb2\nc\nd\n", "a\nb\ne\n");
    let is = |later| texts(name, Some(base), ours, theirs, later);
    assert_eq!(is(true), ("a\ne\nb2\nd\n".to_owned(), false));
    assert_eq!(is(false), ("a\nb2\nd\ne\n".to_owned(), false));
    // They never agreed: nothing is taken for removed, and both machines make the same of it.
    let met = texts(name, None, "x\n", "y\nx", true).0;
    assert_eq!(met, "y\nx\n");
    assert_eq!(met, texts(name, None, "y\nx", "x\n", false).0);
    // A blank line that a person put twice is there twice.
    let twice = texts(name, Some("a\n"), "a\n\nb\n\nc\n", "a\nd\n", false).0;
    assert_eq!(twice, "a\n\nb\n\nc\nd\n");
}

#[test]
fn any_other_file_is_the_later_one() {
    let is = |later| texts("CLAUDE.md", Some("a"), "ours", "theirs", later);
    assert_eq!(is(true), ("theirs".to_owned(), true));
    assert_eq!(is(false), ("ours".to_owned(), true));
}

#[test]
fn a_setting_has_the_changes_of_both_sides_below_its_top() {
    let base = json!({ "allow": ["a", "b"], "deny": ["d"], "defaultMode": "default", "extra": { "x": 1, "y": 2 } });
    let ours = json!({ "allow": ["b", "c"], "deny": ["d"], "defaultMode": "plan", "extra": { "x": 1, "y": 3 } });
    let theirs = json!({ "allow": ["a", "b", "w"], "deny": [], "defaultMode": "default", "extra": { "x": 5, "y": 2, "z": 9 } });
    let wanted = json!({ "allow": ["b", "w", "c"], "deny": [], "defaultMode": "plan", "extra": { "x": 5, "y": 3, "z": 9 } });
    let done = setting("permissions", [&base, &ours, &theirs], true);
    assert_eq!(done, (wanted, false));

    // The same on both sides: the later one. A list whose order counts is one value.
    let ours = json!({ "defaultMode": "plan", "hooks": [{ "matcher": "Bash" }] });
    let theirs = json!({ "defaultMode": "acceptEdits", "hooks": [{ "matcher": "Edit" }] });
    let is = |later| setting("permissions", [&base, &ours, &theirs], later);
    assert_eq!(is(false), (ours.clone(), true));
    assert_eq!(is(true), (theirs.clone(), true));

    // What one side changed is kept over its removal on the other; what only one removed goes.
    let base = json!({ "a": 1, "b": 2, "c": 0 });
    let done = setting(
        "env",
        [
            &base,
            &json!({ "a": 1, "b": 2, "c": 3 }),
            &json!({ "b": 2 }),
        ],
        true,
    );
    assert_eq!(done, (json!({ "b": 2, "c": 3 }), false));
    let done = setting("model", [&json!("a"), &json!("b"), &json!("a")], true);
    assert_eq!(done, (json!("b"), false));
}

#[test]
fn settings_that_never_agreed_have_all_of_both() {
    let none = Value::Null;
    let done = setting("env", [&none, &json!({ "x": 1 }), &json!({ "y": 2 })], true);
    assert_eq!(done, (json!({ "x": 1, "y": 2 }), false));
    let done = setting("env", [&none, &json!({ "x": 1 }), &json!({ "x": 2 })], true);
    assert_eq!(done, (json!({ "x": 2 }), true));
    let servers = "enabledMcpjsonServers";
    let done = setting(
        servers,
        [&none, &json!(["b", "a"]), &json!(["c", "a"])],
        true,
    );
    assert_eq!(done, (json!(["c", "a", "b"]), false));
    // The same in another order is no change, or the two would go back and forth.
    let name = "settings.json#env";
    let theirs = r#"{"b":2,"a":1}"#;
    let done = texts(name, None, r#"{"a":1,"b":2}"#, theirs, false);
    assert_eq!(done, (theirs.to_owned(), false));
}
