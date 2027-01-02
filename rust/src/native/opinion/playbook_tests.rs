use serde_json::Value;

use super::text::paths_in;
use super::*;
use crate::native::opinion::builtin;
use crate::native::tools::testkit::cx;
use crate::session::block::Block;
use crate::session::event::{Author, Call, Part, RunEnd, Stop};
use crate::session::ids::ItemId;
use crate::session::list::{Added, ListChange};

const SKILL: &str = "---\ndescription: d\n---\n# Do a thing\n\nintro $ARGUMENTS\n\n## Phase 0: Read\n\nRead `docs/a.md`.\n\n### Deeper\n\nstill in\n\n## Phase 1: Write\n\nWrite it.\n\n## Phase 2: Check\n\nCheck.\n\n## Gotchas\n\nTake care.\n";

const PLAYBOOK: &str = r#"{
  "document": "tmp/out-*.md",
  "phases": [
    { "id": "read", "section": "Phase 0", "exit": [
      { "read": "docs/a.md" }, { "read": "docs/none.md" }, { "list-was-read": "Read for this" } ] },
    { "id": "write", "section": "Phase 1", "exit": [
      { "file": { "headings": ["Considerations", "Report"] } }, { "table": "Considerations" }, { "asks": "Asks" } ] },
    { "id": "check", "section": "Phase 2", "exit": [ { "run": "test -f tmp/ok" }, { "reader": "quote file and line" } ] }
  ]
}"#;

struct Rig {
    _dir: tempfile::TempDir,
    cx: Cx,
    skill: Skill,
}

impl Rig {
    fn new() -> Self {
        let (dir, cx) = cx();
        let skill = Skill {
            name: "do".into(),
            about: String::new(),
            path: cx.cwd.join("skills/do/SKILL.md"),
            offered: true,
            ..Skill::default()
        };
        let rig = Self {
            _dir: dir,
            cx,
            skill,
        };
        rig.put("skills/do/SKILL.md", SKILL);
        rig.put("skills/do/playbook.json", PLAYBOOK);
        rig.put("docs/a.md", "a\nb\nc\nd\ne");
        rig.put("docs/b.md", "b\n");
        rig
    }

    fn put(&self, path: &str, text: &str) {
        let at = self.cx.cwd.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }

    /// Why it cannot go on.
    async fn held_by(&self) -> String {
        self.go_on().await.unwrap_err()
    }

    async fn go_on(&self) -> Result<String, String> {
        open(&self.skill, None, &self.cx).await.unwrap()
    }

    fn ran(&self, id: &str, name: &str, input: Value, shown: Vec<Block>) {
        let journal = &self.cx.journal;
        let replied = Body::Replied {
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
            used: None,
        };
        journal.append(replied).unwrap();
        let ran = Body::Ran {
            call: id.into(),
            how: RunEnd::Ok,
            shown,
            full: None,
            touched: vec![],
        };
        journal.append(ran).unwrap();
    }

    /// `look` at a part of a file.
    fn read(&self, id: &str, read: &Value, text: &str) {
        let shown = Block::Code {
            text: text.into(),
            lang: None,
            at: None,
        };
        self.ran(
            id,
            "look",
            json!({ "ops": [{ "read": read }] }),
            vec![shown],
        );
    }
}

fn answered(child: &str, seq: u64, text: &str) -> Body {
    Body::Said {
        id: crate::session::ids::ItemId(format!("{child}#{seq}")),
        by: Author::Session {
            session: child.into(),
        },
        content: vec![Block::text(text)],
    }
}

fn answered_by(child: &str) -> Body {
    Body::Said {
        id: crate::session::ids::ItemId(format!("{child}#9")),
        by: Author::Session {
            session: child.into(),
        },
        content: vec![Block::text("Nothing.")],
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phase_is_left_only_when_the_log_and_the_files_show_what_it_asks_for() {
    let rig = Rig::new();
    let first = rig.go_on().await.unwrap();
    for part in ["intro", "Take care.", "one phase at a time", "still in"] {
        assert!(first.contains(part), "{part}: {first}");
    }
    assert!(
        !first.contains("Write it.") && !first.contains("Check."),
        "{first}"
    );

    let why = rig.held_by().await;
    assert!(
        why.contains("`docs/a.md` was not opened")
            && why.contains("`tmp/out-*.md` is not written yet"),
        "{why}"
    );
    assert!(
        !why.contains("none.md"),
        "one that is not there asks for nothing: {why}"
    );
    rig.put(
        "tmp/out-1.md",
        "# Read for this\n\n| file | why |\n|---|---|\n| `docs/a.md` | x |\n| docs/b.md | y |\n",
    );
    rig.read(
        "r1",
        &json!({ "path": "docs/a.md" }),
        "a\nb\n[lines 1 to 2; the file goes on]",
    );
    rig.read(
        "r2",
        &json!({ "path": "./docs/../docs/a.md", "from": 4 }),
        "d\ne",
    );
    let why = rig.held_by().await;
    assert!(
        why.contains("only a part of `docs/a.md`") && why.contains("`docs/b.md` was not opened"),
        "{why}"
    );
    rig.read(
        "r3",
        &json!({ "path": "docs/a.md", "from": 3, "to": 3 }),
        "c\n",
    );
    let output = Block::Output {
        pile: "1".into(),
        from: 0,
        len: 2,
        exit: Some(0),
    };
    rig.ran(
        "r4",
        "shell",
        json!({ "run": "cat docs/b.md" }),
        vec![output],
    );
    assert!(rig.go_on().await.unwrap().starts_with("## Phase 1: Write"));

    let listed = Body::listed("i1", ListChange::Add(Added::new("a thing")));
    rig.cx.journal.append(listed).unwrap();
    rig.put("tmp/out-1.md", "# Considerations\n\n| row | how |\n|:--|---|\n| C1 | <how> |\n| C2 | |\n\n# Asks\n\n| ask |\n|---|\n| other |\n");
    let why = rig.held_by().await;
    for part in [
        "no heading \"Report\"",
        "row 1: \"how\" is empty",
        "row 2: \"how\" is empty",
        "no row for i1: a thing",
    ] {
        assert!(why.contains(part), "{part}: {why}");
    }
    rig.put("tmp/out-1.md", "# Considerations\n\n| row | how |\n|---|---|\n| C1 | so |\n\n# Asks\n\n| i1 |\n|---|\n| i1 |\n\n# Report\n");
    assert!(rig.go_on().await.unwrap().starts_with("## Phase 2: Check"));

    let why = rig.held_by().await;
    assert!(
        why.contains("`test -f tmp/ok` does not succeed") && why.contains("no child has judged it"),
        "{why}"
    );
    rig.put("tmp/ok", "");
    let brief = json!({ "start": { "brief": "Judge it: quote file and line." } });
    rig.ran("t1", "task", brief, vec![Block::text("Started s-77.")]);
    assert!(
        rig.held_by().await.contains("no child"),
        "it has not answered"
    );
    rig.cx.journal.append(answered_by("s-77")).unwrap();
    assert_eq!(rig.go_on().await.unwrap(), "That was the last phase.");
    assert!(rig.held_by().await.contains("begins it anew with /do"));
    let anew = open(&rig.skill, Some("again"), &rig.cx)
        .await
        .unwrap()
        .unwrap();
    assert!(
        anew.contains("intro again") && anew.contains("Phase 0"),
        "{anew}"
    );
}

#[tokio::test]
async fn a_playbook_that_cannot_be_followed_is_refused_in_words() {
    let rig = Rig::new();
    for (playbook, said) in [
        (
            r#"{"phases":[{"id":"a","section":"Nowhere","exit":[]}]}"#,
            "no heading",
        ),
        (
            r#"{"phases":[{"id":"a","section":"Phase 0","exit":[{"checks":"x"}]}]}"#,
            "unknown variant `checks`",
        ),
        (
            r#"{"phases":[{"id":"a","section":"Phase 0","exit":[{"read":1}]}]}"#,
            "expected a string",
        ),
        (
            r#"{"phases":[{"id":"a","section":"Phase 0","exit":[]},{"id":"a","section":"Phase 1","exit":[]}]}"#,
            "two phases",
        ),
        (r#"{"phases":[]}"#, "names no phase"),
    ] {
        rig.put("skills/do/playbook.json", playbook);
        let why = rig.held_by().await;
        assert!(why.contains(said), "{why}");
    }
    std::fs::remove_file(rig.cx.cwd.join("skills/do/playbook.json")).unwrap();
    assert_eq!(open(&rig.skill, None, &rig.cx).await, None);
}

#[test]
fn a_section_names_its_files() {
    assert_eq!(
        paths_in(
            "Read `docs/a.md`, (lib.rs) and\n`docs/c.md`. Not ${X}/y.md, a*/b.md, 3.11, e.g. or https://x.io/a.md"
        ),
        ["docs/a.md", "docs/c.md", "lib.rs"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_verdict_stands_as_the_reader_said_it_and_one_that_falls_ends_the_work() {
    let rig = Rig::new();
    rig.put(
        "skills/do/playbook.json",
        r#"{"document":"tmp/out-*.md","phases":[
            {"id":"thesis","section":"Phase 0","exit":[{"verdict":{"section":"Thesis","reader":"Make the case"}}]},
            {"id":"write","section":"Phase 1","exit":[]}]}"#,
    );
    rig.go_on().await.unwrap();
    let at = || open_phase(&rig.skill, &rig.cx);
    let thesis =
        |lines: &str| rig.put("tmp/out-1.md", &format!("# Thesis\n\nIt works.\n{lines}\n"));
    thesis("");
    assert!(rig.held_by().await.contains("no child has judged it"));
    assert_eq!(at().as_deref(), Some("Phase 0"));

    let brief = json!({ "start": { "brief": "Make the case that it fails." } });
    rig.ran("t1", "task", brief, vec![Block::text("Started s-77.")]);
    let says = |seq, text: &str| rig.cx.journal.append(answered("s-77", seq, text)).unwrap();
    says(3, "It is weak.");
    assert!(
        rig.held_by()
            .await
            .contains("no line that begins with `Verdict:`")
    );
    says(
        4,
        "Weak.\n\n**Verdict: falls, because no case gave the signal.**",
    );
    thesis("Verdict: stands");
    let why = rig.held_by().await;
    assert!(
        why.contains("word for word: Verdict: falls, because no case gave the signal.")
            && why.contains("at least two other ways"),
        "{why}"
    );
    assert_eq!(at(), None, "the turn may end with the news");

    // The person may order it all the same, in words that they wrote.
    let falls = "Verdict: falls, because no case gave the signal.";
    thesis(&format!("{falls}\nOrdered: \"build it anyway\""));
    assert!(rig.held_by().await.contains("ends here"));
    let said = Body::Said {
        id: ItemId::fresh(),
        by: Author::Owner {
            at: "terminal".into(),
        },
        content: vec![Block::text("I know. Build it anyway!")],
    };
    rig.cx.journal.append(said).unwrap();
    assert_eq!(at().as_deref(), Some("Phase 0"));

    // The last reader counts.
    thesis("Verdict: stands if the first run is green");
    assert!(rig.held_by().await.contains("word for word"));
    says(5, "Verdict: stands if the first run is green");
    assert!(rig.go_on().await.unwrap().starts_with("## Phase 1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_record_quotes_what_the_person_said_since_the_skill_began() {
    let rig = Rig::new();
    rig.put(
        "skills/do/playbook.json",
        r#"{"document":"plans/[0-9]*.md","phases":[
            {"id":"a","section":"Phase 0","exit":[{"record":"Record"}]},{"id":"b","section":"Phase 1","exit":[]}]}"#,
    );
    let says = |text: &str| {
        let said = Body::Said {
            id: ItemId::fresh(),
            by: Author::Owner {
                at: "terminal".into(),
            },
            content: vec![Block::text(text)],
        };
        rig.cx.journal.append(said).unwrap();
    };
    let ended = |how| {
        let end = Body::Ended {
            said: Vec::new(),
            how,
        };
        rig.cx.journal.append(end).unwrap();
    };
    says("What was said long before the plan began");
    ended(crate::session::event::TurnEnd::Done);
    says("Plan the export, and keep the old flag.");
    rig.go_on().await.unwrap();
    says("go on");
    says("No, the dates have to stay as they are!");
    rig.put("plans/README.md", "# Plans\n");
    rig.put(
        "plans/0001-export.md",
        "# Record\n\n| 2 May | \"plan the export and keep the old flag\" |\n",
    );
    let why = rig.held_by().await;
    assert!(
        why.contains("1 of their messages: \"No, the dates have to stay as they are!\""),
        "{why}"
    );
    assert_eq!(
        unrecorded(&rig.skill, &rig.cx).map(|w| why.contains(&w)),
        Some(true)
    );
    rig.put(
        "plans/0001-export.md",
        "# Record\n\n| \"Plan the export, and keep the old flag.\" |\n| \"the dates have to stay\" |\n",
    );
    assert_eq!(unrecorded(&rig.skill, &rig.cx), None);
    assert!(rig.go_on().await.unwrap().starts_with("## Phase 1"));
}

#[tokio::test]
async fn the_playbooks_that_ship_can_be_followed() {
    let (dir, cx) = cx();
    builtin::install(dir.path()).unwrap();
    for (name, this, next) in [
        ("finish", "## Considerations", "## Checklist"),
        ("plan", "## Phase 0", "## Phase 1"),
    ] {
        let skill = Skill {
            name: name.into(),
            about: String::new(),
            path: (dir.path().join(builtin::FOLDER).join(name)).join("SKILL.md"),
            offered: true,
            ..Skill::default()
        };
        let first = open(&skill, Some(""), &cx).await.unwrap().unwrap();
        assert!(first.contains(this) && !first.contains(next), "{first}");
    }
}
