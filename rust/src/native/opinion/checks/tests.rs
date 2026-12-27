//! Each check with its planted breach beside its lawful twin.

use serde_json::{Value, json};

use super::super::testkit::Log;
use super::doubt::from_memory;
use super::joined::unchecked;
use super::public::left_out;
use super::*;
use crate::session::event::{Level, Touched};
use crate::session::ids::ItemId;
use crate::session::ids::{CallId, PileId};

/// A call as the loop sees it: judged with the log that does not have its result yet, then
/// written down.
fn call(
    log: &mut Log,
    name: &str,
    input: Value,
    how: RunEnd,
    shown: &str,
    touched: Vec<Touched>,
) -> Vec<Note> {
    let id = log.asked(name, input.clone());
    let call = Call {
        id: id.clone(),
        name: name.to_owned(),
        input,
    };
    let done = Done {
        how: how.clone(),
        shown: vec![Block::text(shown)],
        full: None,
        touched: touched.clone(),
    };
    let notes = after(&log.work(), &call, &done);
    log.ran(&id, how, shown, touched);
    notes
}

fn run(log: &mut Log, command: &str, code: i32) -> Vec<Note> {
    let how = if code == 0 {
        RunEnd::Ok
    } else {
        RunEnd::Failed { exit: Some(code) }
    };
    call(log, "shell", json!({ "run": command }), how, "", vec![])
}

fn edit(log: &mut Log, path: &str, before: Option<&str>, after: &str) -> Vec<Note> {
    let touched = vec![log.touched(path, before, Some(after))];
    let input = json!({ "changes": [{ "path": path, "create": after }] });
    call(log, "edit", input, RunEnd::Ok, "", touched)
}

fn rules(notes: &[Note]) -> Vec<&str> {
    notes.iter().map(|n| n.rule).collect()
}

const NONE: [&str; 0] = [];

#[test]
fn the_third_failure_with_fixes_between_ends_the_guessing() {
    let mut log = Log::new();
    let check = "cargo test parse";
    assert_eq!(rules(&run(&mut log, check, 1)), NONE);
    edit(&mut log, "src/a.rs", Some("a"), "b");
    assert_eq!(rules(&run(&mut log, check, 1)), NONE);
    edit(&mut log, "src/a.rs", Some("b"), "c");
    assert_eq!(rules(&run(&mut log, check, 1)), ["08.21"]);
    edit(&mut log, "src/a.rs", Some("c"), "d");
    assert_eq!(rules(&run(&mut log, check, 1)), NONE, "told once");
    // The twin: the same three failures with nothing changed between, and a pass in the middle.
    let mut log = Log::new();
    for _ in 0..4 {
        assert_eq!(rules(&run(&mut log, check, 1)), NONE);
    }
    let mut log = Log::new();
    for code in [1, 1, 0, 1, 1] {
        assert_eq!(rules(&run(&mut log, check, code)), NONE);
        edit(&mut log, "src/a.rs", Some("a"), "b");
        if code == 0 {
            assert_eq!(rules(&run(&mut log, check, 0)), NONE);
        }
    }
    // A failure repeated with nothing changed between is one attempt.
    let mut log = Log::new();
    for code in [1, 1] {
        assert_eq!(rules(&run(&mut log, check, code)), NONE);
    }
    edit(&mut log, "src/a.rs", Some("a"), "b");
    assert_eq!(rules(&run(&mut log, check, 1)), NONE);
}

#[test]
fn a_test_that_closes_an_item_has_been_seen_red() {
    let close = |log: &mut Log, evidence: &CallId| {
        let input = json!({ "close": { "item": "i", "evidence": evidence.0 } });
        call(log, "list", input, RunEnd::Ok, "", vec![])
    };
    let mut log = Log::new();
    let green = log.shell("cargo test parse", 0, "");
    assert_eq!(rules(&close(&mut log, &green)), NONE, "it wrote no test");
    log.edit("tests/parse.rs", None, "#[test]");
    assert_eq!(rules(&close(&mut log, &green)), ["04.11"]);
    let by_words = CallId("cargo  test parse".into());
    assert_eq!(rules(&close(&mut log, &by_words)), ["04.11"]);
    log.shell("cargo test parse", 1, "");
    let green = log.shell("cargo test parse", 0, "");
    assert_eq!(rules(&close(&mut log, &green)), NONE);
    let built = log.shell("cargo build", 0, "");
    assert_eq!(rules(&close(&mut log, &built)), NONE);
}

#[test]
fn after_a_red_no_test_gets_looser() {
    let test = "fn t() {\n    assert_eq!(a, b);\n    let tolerance = 0.1;\n}\n";
    let breaches = [
        test.replace("    assert_eq!(a, b);\n", ""),
        test.replace("0.1", "0.5"),
        format!("#[ignore]\n{test}"),
    ];
    for (after, says) in breaches.iter().zip(["b);`", "0.5;`", "ignore]`"]) {
        let mut log = Log::new();
        log.shell("cargo test", 1, "");
        assert_eq!(
            rules(&edit(&mut log, "tests/t.rs", Some(test), after)),
            ["04.7"],
            "{after}"
        );
        // The twin: no red before it. What stood there before this work is held even so.
        let mut log = Log::new();
        log.shell("cargo test", 0, "");
        let notes = edit(&mut log, "tests/t.rs", Some(test), after);
        let is_promise = says == "b);`";
        assert_eq!(notes.len(), usize::from(is_promise), "{notes:?}");
        assert!(
            notes
                .iter()
                .all(|n| n.text.contains("before this work") && n.text.contains(says))
        );
    }
    let mut log = Log::new();
    log.shell("cargo test", 1, "");
    let stricter = test.replace("0.1", "0.01") + "fn u() {\n    assert!(c);\n}\n";
    let reworded = test.replace("(a, b)", "(b, a)");
    assert_eq!(
        rules(&edit(&mut log, "tests/t.rs", Some(test), &reworded)),
        NONE
    );
    assert_eq!(
        rules(&edit(&mut log, "tests/t.rs", Some(test), &stricter)),
        NONE
    );
    // The same removal outside a test is none of the check's business.
    let removed = &breaches[0];
    assert_eq!(
        rules(&edit(&mut log, "src/a.rs", Some(test), removed)),
        NONE
    );
}

#[test]
fn what_a_test_asserted_before_this_work_is_not_written_anew_in_silence() {
    let old = "def test_a(self):\n    with self.assertRaises(ValidationError):\n        load(\"x\")\n    self.assertEqual(\n        reply.status, 422\n    )\n";
    let other_error = old.replace(
        "assertRaises(ValidationError)",
        "assertRaisesRegex(ValidationError, \"cannot be both\")",
    );
    let other_status = old.replace("422", "200");
    for after in [&other_error, &other_status] {
        let mut log = Log::new();
        let notes = edit(&mut log, "tests/test_a.py", Some(old), after);
        assert_eq!(rules(&notes), ["04.7"], "{after}");
        for note in &notes {
            log.push(note.body());
        }
        // Once for a file.
        assert_eq!(
            rules(&edit(&mut log, "tests/test_a.py", Some(after), "")),
            NONE
        );
    }
    // Laid out anew, of a renamed thing, and with more beside it: the promise stands.
    let same = "def test_a(self):\n    with self.assertRaises(ValidationError):\n        load(\"x\")\n    self.assertEqual(answer.code, 422)\n    self.assertTrue(b)\n";
    let mut log = Log::new();
    assert_eq!(
        rules(&edit(&mut log, "tests/test_a.py", Some(old), same)),
        NONE
    );
    // What this work wrote itself it may change; so may it a test's place.
    let mut log = Log::new();
    edit(&mut log, "tests/test_new.py", None, old);
    assert_eq!(
        rules(&edit(
            &mut log,
            "tests/test_new.py",
            Some(old),
            &other_status
        )),
        NONE
    );
    let moved = vec![
        log.touched("tests/test_a.py", Some(old), Some("")),
        log.touched("tests/test_b.py", None, Some(old)),
    ];
    let notes = call(&mut log, "edit", json!({}), RunEnd::Ok, "", moved);
    assert_eq!(rules(&notes), NONE, "{notes:?}");
}

#[test]
fn a_test_that_was_there_keeps_its_name_and_what_it_says_among_others_alike() {
    let one = |name: &str, at: &str| {
        format!("test('{name}', () => {{\n  expect({at}.state).toEqual(0)\n}})\n")
    };
    let old = one("restores", "query") + &one("saves", "store");
    let renamed = one("hands back", "query") + &one("saves", "store");
    let emptied = "test('restores', () => {\n  run()\n})\n".to_owned() + &one("saves", "store");
    for (after, why) in [
        (&renamed, "the test `restores`, or its name"),
        (&emptied, "`expect(query.state).toEqual(0)`"),
    ] {
        let mut log = Log::new();
        let notes = edit(&mut log, "src/a.test.ts", Some(&old), after);
        assert_eq!(rules(&notes), ["04.7"], "{after}");
        assert!(notes[0].text.contains(why), "{notes:?}");
    }
    let mut log = Log::new();
    let more = old.clone() + &one("hands back", "query");
    let more = more.replace("query.state", "found.state");
    let notes = edit(&mut log, "src/a.test.ts", Some(&old), &more);
    assert_eq!(rules(&notes), NONE, "beside them, of a renamed thing");
}

#[test]
fn a_script_given_on_the_line_is_not_told_again() {
    let mut log = Log::new();
    let script = format!("cargo test one <<'E'\n{}\nE", "secret line\n".repeat(40));
    log.shell(&script, 1, "");
    let bodies = red_behind(&log.work());
    assert_eq!(bodies.len(), 2);
    assert!(format!("{bodies:?}").len() < 1_200, "{bodies:?}");
    for body in bodies {
        log.push(body);
    }
    assert_eq!(red_behind(&log.work()), vec![], "it is on the list now");
}

#[test]
fn a_timeout_is_not_fixed_by_a_longer_one() {
    let code = "let timeout_secs = 30;\nlet rows = 30;\n";
    let mut log = Log::new();
    let input = json!({ "run": "make e2e" });
    call(&mut log, "shell", input, RunEnd::TimedOut, "", vec![]);
    let longer = code.replace("timeout_secs = 30", "timeout_secs = 90");
    assert_eq!(
        rules(&edit(&mut log, "src/a.rs", Some(code), &longer)),
        ["02.19"]
    );
    let other = code.replace("rows = 30", "rows = 90");
    assert_eq!(rules(&edit(&mut log, "src/a.rs", Some(code), &other)), NONE);
    let shorter = code.replace("timeout_secs = 30", "timeout_secs = 5");
    assert_eq!(
        rules(&edit(&mut log, "src/a.rs", Some(code), &shorter)),
        NONE
    );
    // Without a timeout before it, a number is a number.
    let mut log = Log::new();
    assert_eq!(
        rules(&edit(&mut log, "src/a.rs", Some(code), &longer)),
        NONE
    );
}

#[test]
fn a_command_that_ran_past_its_time_is_not_given_more() {
    let mut log = Log::new();
    // One that was meant to run in the background is none that ran past its time.
    for (input, expected) in [
        (
            json!({ "run": "make serve", "background": true }),
            &NONE[..],
        ),
        (json!({ "run": "make e2e", "seconds": 60 }), &["02.19"]),
    ] {
        let id = log.asked("shell", input.clone());
        log.push(Body::Ran {
            call: id,
            how: RunEnd::Ok,
            shown: vec![Block::Output {
                pile: PileId("3".into()),
                from: 0,
                len: 0,
                exit: None,
            }],
            full: None,
            touched: vec![],
        });
        let again = json!({ "run": input["run"], "seconds": 600 });
        let notes = call(&mut log, "shell", again, RunEnd::Ok, "", vec![]);
        assert_eq!(rules(&notes), expected);
    }
    let same = json!({ "run": "make e2e", "seconds": 60 });
    assert_eq!(
        rules(&call(&mut log, "shell", same, RunEnd::Ok, "", vec![])),
        NONE
    );
}

#[test]
fn a_moved_file_leaves_no_reader_of_its_old_home() {
    let mut log = Log::new();
    std::fs::create_dir_all(log.cwd.join("src")).unwrap();
    std::fs::write(log.cwd.join("src/main.rs"), "mod parser;\nmod parsers;\n").unwrap();
    let gone = |log: &mut Log, path: &str| {
        let touched = vec![log.touched(path, Some("x"), None)];
        let input = json!({ "changes": [{ "path": path, "delete": true }] });
        call(log, "edit", input, RunEnd::Ok, "", touched)
    };
    let notes = gone(&mut log, "src/parser.rs");
    assert_eq!(rules(&notes), ["02.21"]);
    assert!(
        notes[0].text.contains("1 place: src/main.rs:1"),
        "{notes:?}"
    );
    assert_eq!(rules(&gone(&mut log, "src/scanner.rs")), NONE);
}

#[test]
fn a_line_that_runs_every_test_is_known_by_what_it_does_not_name() {
    for (line, whole) in [
        ("go test ./...", true),
        ("go test -run TestA ./x", false),
        ("npm test", true),
        ("jest a.test.js", false),
        ("uv run pytest", true),
        ("python -m pytest tests/a.py", false),
        (
            "cd /w && python -m pytest tests -q -p no:x 2>&1 | tail -5",
            true,
        ),
        ("pytest tests -k one", false),
        ("npx vitest run --reporter dot", true),
        ("cargo test --release", true),
        ("cargo test tests", false),
        ("cargo build", false),
        ("", false),
    ] {
        assert_eq!(is_whole(line), whole, "{line}");
    }
    let line = "cargo build && cargo test; git status";
    assert!(has_whole(line) && !is_whole(line));
}

#[test]
fn prose_that_an_edit_adds_is_read_and_code_is_not() {
    let bad = [
        ("09.1", "One thing \u{2014} another.\n"),
        (
            "09.2",
            "It is fast, not slow.\nIt is big, not small.\nA, not B.\n",
        ),
        ("09.4", "That said, it works.\n"),
        ("09.5", "A robust design.\n"),
    ];
    for (rule, text) in bad {
        let mut log = Log::new();
        assert_eq!(
            rules(&edit(&mut log, "docs/a.md", None, text)),
            [rule],
            "{text}"
        );
        assert_eq!(rules(&edit(&mut log, "src/a.rs", None, text)), NONE);
    }
    let lawful = "It is fast, not slow.\nIt is big, not small.\n```\nThat said \u{2014} code\n```\nSee `a \u{2014} b`, robustness.\n";
    let mut log = Log::new();
    assert_eq!(rules(&edit(&mut log, "docs/a.md", None, lawful)), NONE);
    // A line that was there before is not this edit's.
    let before = "A robust design.\nx\n";
    assert_eq!(
        rules(&edit(
            &mut log,
            "docs/a.md",
            Some(before),
            "A robust design.\ny\n"
        )),
        NONE
    );
    let said = run(&mut log, "git commit -am \"fix: really make it work\"", 0);
    assert_eq!(rules(&said), ["09.5"]);
    let heredoc = "git commit -m \"$(cat <<'EOF'\nfix: the cache\n\nThat said.\nEOF\n)\"";
    assert_eq!(rules(&run(&mut log, heredoc, 0)), ["09.4"]);
    assert_eq!(
        rules(&run(&mut log, "git commit -m 'fix: the cache'", 0)),
        NONE
    );
}

#[test]
fn a_check_left_failing_is_named_unless_it_is_on_the_list_or_passed_since() {
    let mut log = Log::new();
    log.shell("cargo clippy", 1, "");
    log.ended();
    log.shell("cargo test a", 1, "");
    log.shell("cargo test b", 1, "");
    log.shell("cargo test b", 0, "");
    log.shell("cargo build", 1, "");
    log.shell("grep x y", 1, "");
    // A look around whose last part says no, and a program that ran.
    log.shell("node --version; test -w . && env | grep -c X", 1, "");
    log.shell("./tool --list", 2, "");
    // The same tool again, spelled in another way: the last one stands for both.
    log.shell("cargo test a --release", 1, "");
    assert_eq!(
        red::left_red(&log.work()),
        ["cargo build", "cargo test a --release"]
    );
    let bodies = red_behind(&log.work());
    assert_eq!(
        bodies.len(),
        2,
        "one item for both, and its record: {bodies:?}"
    );
    for body in bodies {
        log.push(body);
    }
    assert_eq!(red_behind(&log.work()), vec![], "they are on the list now");
}

#[test]
fn an_item_of_this_message_is_closed_or_named_before_the_turn_ends() {
    let mut log = Log::new();
    let listed = |log: &mut Log, id: &str, change: ListChange| {
        log.push(Body::Listed {
            item: ItemId(id.into()),
            change,
        });
    };
    let add = |text: &str| ListChange::Add {
        text: text.into(),
        question: false,
    };
    listed(&mut log, "i1", add("of an earlier message"));
    log.ended();
    listed(&mut log, "i2", add("the export"));
    listed(&mut log, "i3", add("the import"));
    let close = ListChange::Close {
        evidence: "c".into(),
        level: Level::Ran,
    };
    listed(&mut log, "i3", close);
    let note = left_open(&log.work(), "All done.").unwrap();
    assert!(
        note.text.contains("i2: the export")
            && !note.text.contains("i1")
            && !note.text.contains("i3"),
        "{note:?}"
    );
    assert_eq!(left_open(&log.work(), "i2 waits for the key."), None);
}

#[test]
fn a_formatter_is_for_the_files_of_this_work() {
    let mut log = Log::new();
    log.edit("src/mine.rs", Some("a"), "b");
    let formats = |log: &mut Log, command: &str, files: &[&str]| {
        let touched = files.iter().map(|f| log.touched(f, Some("x"), Some("y")));
        let touched = touched.collect();
        call(
            log,
            "shell",
            json!({ "run": command }),
            RunEnd::Ok,
            "",
            touched,
        )
    };
    assert_eq!(
        rules(&formats(&mut log, "cargo fmt", &["src/mine.rs"])),
        NONE
    );
    assert_eq!(rules(&formats(&mut log, "make gen", &["src/gen.rs"])), NONE);
    let notes = formats(
        &mut log,
        "npx prettier --write .",
        &["src/mine.rs", "a.md", "b.md"],
    );
    assert_eq!(rules(&notes), ["02.25"]);
    assert_eq!(notes[0].at, ["a.md", "b.md"]);
    assert!(notes[0].text.contains("2 files"), "{notes:?}");
}

#[test]
fn a_tool_that_does_not_know_a_call_twice_is_looked_up_first() {
    let says = |log: &mut Log, command: &str, shown: &str| {
        let how = RunEnd::Failed { exit: Some(2) };
        rules(&call(
            log,
            "shell",
            json!({ "run": command }),
            how,
            shown,
            vec![],
        ))
        .join(",")
    };
    let unknown = "error: Unknown option '--fancy'";
    let mut log = Log::new();
    assert_eq!(says(&mut log, "tool --fancy", unknown), "");
    assert_eq!(says(&mut log, "tool --fancier", unknown), "08.3");
    assert_eq!(says(&mut log, "tool --fanciest", unknown), "", "told once");
    // The twins: its help, or its page, was read in between.
    for (name, input) in [
        ("shell", json!({ "run": "tool --help" })),
        ("web", json!({ "fetch": "tool.dev/docs" })),
    ] {
        let mut log = Log::new();
        says(&mut log, "tool --fancy", unknown);
        call(&mut log, name, input, RunEnd::Ok, "--plain", vec![]);
        assert_eq!(says(&mut log, "tool --fancier", unknown), "");
    }
    let mut log = Log::new();
    says(&mut log, "make", "error: x is 3, not 4");
    assert_eq!(says(&mut log, "make", "error: x is 3, not 4"), "");
}

#[test]
fn a_dependency_at_a_remembered_version_is_looked_up() {
    let was = "[package]\nname = \"a\"\nversion = \"0.1.0\"\n[dependencies]\n";
    let now = |line: &str| format!("{was}{line}\n");
    let rule = |log: &mut Log, line: &str| {
        rules(&edit(log, "Cargo.toml", Some(was), &now(line))).join(",")
    };
    for line in ["serde = \"1.0.1\"", "serde = { version = \"1\" }"] {
        assert_eq!(rule(&mut Log::new(), line), "02.31", "{line}");
    }
    for line in [
        "mine = { path = \"../mine2\" }",
        "version = \"0.2.0\"",
        "# serde 1",
    ] {
        assert_eq!(rule(&mut Log::new(), line), "", "{line}");
    }
    let mut log = Log::new();
    let found = "serde = \"1.0.228\"    # A framework";
    let input = json!({ "run": "cargo search serde" });
    call(&mut log, "shell", input, RunEnd::Ok, found, vec![]);
    assert_eq!(
        rule(&mut log, "serde = \"1.0.228\""),
        "",
        "the registry was asked"
    );
    for (path, line) in [
        ("web/package.json", "    \"left-pad\": \"^1.3.0\","),
        ("requirements-dev.txt", "flask==3.0.0"),
        ("go.mod", "\tgithub.com/a/b v1.2.3"),
    ] {
        let notes = edit(&mut Log::new(), path, Some(""), line);
        assert_eq!(rules(&notes), ["02.31"], "{path}");
    }
    assert_eq!(
        rules(&edit(&mut Log::new(), "a.md", Some(""), "flask==3.0.0")),
        NONE
    );
}

#[test]
fn an_answer_says_what_it_has_only_from_memory() {
    let mut log = Log::new();
    log.said("Which version is it, and is http://localhost:3000 or 10.0.0.1 used?");
    let input = json!({ "search": "tool release" });
    call(
        &mut log,
        "web",
        input,
        RunEnd::Ok,
        "tool 2.4.1: https://tool.dev/news",
        vec![],
    );
    let at = |message: &str| from_memory(&log.work(), message).map(|note| note.at);
    assert_eq!(at("It is 2.4.1, see https://tool.dev/news."), None);
    assert_eq!(
        at("On 2026.12.27, at 10.0.0.2, 2.5 times faster, http://localhost:9."),
        None
    );
    let named = at("Use `v3.0.0` from [there](https://tool.dev/three).").unwrap();
    assert_eq!(named, ["https://tool.dev/three", "v3.0.0"]);
}

#[test]
fn what_several_children_changed_is_checked_as_a_whole() {
    let child = |log: &mut Log, name: &str| {
        let value = json!({ "outcome": name, "paths": [name] });
        log.push(crate::native::facts::tell(
            &format!("child.{name}"),
            value,
            String::new(),
            None,
        ));
    };
    let answers = |log: &mut Log, name: &str| {
        log.push(Body::Said {
            id: ItemId(format!("{name}#9")),
            by: crate::session::event::Author::Session {
                session: name.into(),
            },
            content: vec![Block::text("All green.")],
        });
    };
    let all = |_: &crate::session::ids::SessionId| true;
    let mut log = Log::new();
    child(&mut log, "a");
    child(&mut log, "b");
    answers(&mut log, "a");
    assert_eq!(unchecked(&log.work(), all), None, "the other is at work");
    answers(&mut log, "b");
    log.shell("cat a.rs", 0, "");
    child(&mut log, "c");
    assert_eq!(unchecked(&log.work(), all), None, "a third is at work");
    log.events.pop();
    let note = unchecked(&log.work(), all).unwrap();
    assert!(note.text.starts_with("2 children have changed"), "{note:?}");
    let one = |id: &crate::session::ids::SessionId| id.as_str() == "a";
    assert_eq!(unchecked(&log.work(), one), None, "one of them only read");
    // It is said once, and nothing more is wanted after a run of the whole.
    let mut told = Log::new();
    std::mem::swap(&mut told.events, &mut log.events);
    told.push(note.told());
    assert_eq!(unchecked(&told.work(), all), None);
    told.events.pop();
    told.shell("cargo test", 101, "1 failed");
    assert_eq!(unchecked(&told.work(), all), None);
    child(&mut told, "c");
    answers(&mut told, "c");
    assert_eq!(
        unchecked(&told.work(), all),
        None,
        "one since the whole ran"
    );
}

#[test]
fn a_public_name_that_the_request_does_not_mention_is_not_dropped_in_silence() {
    let (old, new) = (
        "configs = {}\nLIMIT = 1\n",
        "def get_configs(): ...\nLIMIT = 1\n",
    );
    let mut log = Log::new();
    log.said("Let the settings be read late.");
    let notes = edit(&mut log, "shop/config.py", Some(old), new);
    assert_eq!(rules(&notes), ["02.33"]);
    assert!(
        notes[0].text.contains("no longer gives `configs`:"),
        "{notes:?}"
    );
    // Said of the edit that did it, and once more at the end where the message has no word of it.
    let again = format!("{new}MORE = 2\n");
    assert_eq!(
        rules(&edit(&mut log, "shop/config.py", Some(new), &again)),
        NONE
    );
    let end = |log: &Log, message: &str| left_out(&log.work(), message).map(|note| note.rule);
    assert_eq!(end(&log, "Done: settings are read late."), Some("02.33"));
    assert_eq!(
        end(&log, "Done. `configs` is gone: it was read at import."),
        None
    );
    // What this session itself brought in may go again.
    assert_eq!(
        rules(&edit(&mut log, "shop/config.py", Some(&again), new)),
        NONE
    );
    edit(
        &mut log,
        "shop/config.py",
        Some(new),
        &format!("{new}configs = get_configs()\n"),
    );
    assert_eq!(end(&log, "Done."), None, "it is back");
    // The twin: the person names it.
    let mut log = Log::new();
    log.said("Turn configs into a function.");
    assert_eq!(
        rules(&edit(&mut log, "shop/config.py", Some(old), new)),
        NONE
    );
}
