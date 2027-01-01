use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::accounts::test_support::Scratch;
use crate::fleet::testkit::{exchange, let_in};
use crate::model::store::write_atomic;
use crate::model::time::{in_files, now_ms};
use list::Written;
use travel::HomeDir;

struct Machine {
    of: Scratch,
}

/// A machine with Claude Code and nothing in it.
fn machine() -> Machine {
    let of = Scratch::new();
    std::fs::create_dir_all(of.path("home/.claude")).unwrap();
    Machine { of }
}

impl Machine {
    fn store(&self) -> Store {
        Store::of(&self.of.home).unwrap()
    }

    fn file(&self, name: &str) -> PathBuf {
        self.of.path(&format!("home/.claude/{name}"))
    }

    fn write(&self, name: &str, text: &str) {
        write_atomic(&self.file(name), text.as_bytes(), 0o644).unwrap();
    }

    /// The same, `ago_s` seconds ago.
    fn wrote(&self, name: &str, text: &str, ago_s: i64) {
        self.write(name, text);
        let file = std::fs::File::options().write(true).open(self.file(name));
        let at = in_files(now_ms() - ago_s * 1000);
        file.unwrap().set_modified(at).unwrap();
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.file(name)).ok()
    }

    fn settings(&self) -> Value {
        serde_json::from_str(&self.read("settings.json").unwrap()).unwrap()
    }

    fn once(&self) -> Settled {
        settle(&self.of.home, &self.of.env, &Named::ByTheStore).unwrap()
    }

    /// Settle with what the `other` has.
    fn settles(&self, other: &Self) -> Settled {
        let mut done = self.once();
        while let Some(stock) = done.stock.clone().filter(|_| !done.wants.is_empty()) {
            let place = || Place::of(&other.of.home, &other.of.env);
            let files = scan::scan(&place(), BTreeMap::new()).files;
            let theirs = Stock::new(folder(&other.of.home), place(), &files);
            for want in &done.wants {
                let content = theirs.get(&want.sha).expect("the other one has it");
                stock.keep(&content).unwrap();
            }
            let took = done.took;
            done = self.once();
            done.took += took;
        }
        assert_eq!(done.hindered, [""; 0]);
        done
    }

    /// Both have the same in the end; this one leads.
    fn agrees_with(&self, other: &Self) {
        for _ in 0..3 {
            other.settles(self);
            self.settles(other);
            exchange(&self.store(), &other.store());
        }
        let ends = [self.settles(other), other.settles(self)];
        for end in ends {
            assert_eq!((end.took, end.gave), (0, false), "it ends");
        }
    }

    /// The versions that lost, here.
    fn beside(&self) -> Vec<(String, Option<String>)> {
        let all = self.once().beside.into_iter();
        all.map(|one| (one.name, self.read(&one.file))).collect()
    }
}

/// Two machines of one fleet that have the same `files`.
fn two(files: &[(&str, &str)]) -> (Machine, Machine) {
    let (a, b) = (machine(), machine());
    for (name, text) in files {
        a.write(name, text);
    }
    let sealed = let_in(&a.store(), &b.store());
    let by = a.store().keys.line;
    b.store().join(&sealed, &by, Entries::brought_to).unwrap();
    a.agrees_with(&b);
    (a, b)
}

#[test]
fn only_what_a_person_gives_claude_code_is_shared() {
    use which::{concerns, is_shared};
    for name in [
        "CLAUDE.md",
        "agents/reviewer.md",
        "skills/plan/SKILL.md",
        "skills/a/b/c/file.txt",
        "hooks/check.py",
        "settings.json#hooks",
        "projects/${HOME}-work-x/memory/MEMORY.md",
        "projects/-Users-u-work-x/memory/rules/git.md",
    ] {
        assert!(is_shared(name) && concerns(name), "{name}");
    }
    for name in [
        "settings.json#",
        "settings.local.json",
        "history.jsonl",
        "plans/x.md",
        "projects/-Users-u-work-x/abc.jsonl",
        "projects/-Users-u-Library-Application-Support-Claude-scratch-workspaces-w1/memory/MEMORY.md",
        "projects//memory/x",
        "skills/synced/thing/SKILL.md",
        "hooks/state/agents-1.json",
        "hooks/__pycache__/check.pyc",
        "skills/.DS_Store",
        "agents/.trash/x.md",
        "rules/git.conflict-lab-20261220090000.md",
        "agents",
        "CLAUDE.local.md",
        "plugins/x.json",
    ] {
        assert!(!is_shared(name), "{name}");
    }
    assert!(!concerns("projects/-Users-u-work-x/abc.jsonl"));
    assert!(concerns("settings.json") && concerns("skills") && concerns("projects/-Users-u"));
}

#[test]
fn a_path_under_the_home_directory_means_the_same_everywhere() {
    let (mac, linux) = (HomeDir::new("/Users/me"), HomeDir::new("/home/bob"));
    let everywhere = |text: &str| {
        let bytes = mac.bytes_everywhere(text.as_bytes().to_vec());
        String::from_utf8(bytes).unwrap()
    };
    let text = everywhere("See /Users/me/x and /Users/me; never /Users/meg.");
    assert_eq!(text, "See ${HOME}/x and ${HOME}; never /Users/meg.");
    let there = linux.bytes_here(text.as_bytes());
    assert_eq!(there, b"See /home/bob/x and /home/bob; never /Users/meg.");
    let binary = [0, 159, 146];
    assert_eq!(mac.bytes_everywhere(binary.to_vec()), binary);

    let name = mac.name_everywhere("projects/-Users-me-work-me/memory/MEMORY.md");
    assert_eq!(name, "projects/${HOME}-work-me/memory/MEMORY.md");
    let there = linux.name_here(&name);
    assert_eq!(there, "projects/-home-bob-work-me/memory/MEMORY.md");
    let elsewhere = "projects/-srv-proj/memory/MEMORY.md";
    assert_eq!(mac.name_everywhere(elsewhere), elsewhere);
}

#[test]
fn a_path_from_windows_means_the_same_everywhere() {
    let (windows, mac) = (HomeDir::new(r"C:\Users\robin"), HomeDir::new("/Users/me"));
    assert_eq!(HomeDir::new("C:/Users/robin/"), windows);
    for written in [
        r"C:\Users\robin\.claude\plan",
        "C:/Users/robin/.claude/plan",
    ] {
        let travels = windows.link_everywhere(written);
        assert_eq!(travels, "${HOME}/.claude/plan");
        assert_eq!(windows.path_everywhere(written), travels);
        assert_eq!(mac.path_here(&travels), "/Users/me/.claude/plan");
        assert_eq!(windows.path_here(&travels), r"C:\Users\robin\.claude\plan");
    }
    assert_eq!(windows.link_everywhere(r"..\kit\plan"), "../kit/plan");
    // On other systems a backslash is a part of the name.
    assert_eq!(mac.link_everywhere(r"a\b"), r"a\b");
    for other in [r"C:\Users\robinson\x", r"D:\kit"] {
        assert_eq!(windows.path_everywhere(other), other);
    }
    for setting in ["/.claude/hooks/look.py", "/.claude/hooks/look.py --all a/b"] {
        let here = windows.setting_here(&json!(format!("${{HOME}}{setting}")));
        assert_eq!(here, json!(format!("C:/Users/robin{setting}")));
        let travels = windows.setting_everywhere(&here);
        assert_eq!(travels, json!(format!("${{HOME}}{setting}")));
    }
    // What follows a command is no path.
    let command = r"C:\Users\robin\bin\line.exe --match a\d+";
    let travels = windows.path_everywhere(command);
    assert_eq!(travels, r"${HOME}\bin\line.exe --match a\d+");
    assert_eq!(windows.path_here(&travels), command);
}

#[test]
fn a_file_reaches_the_other_machine_and_so_does_its_deletion() {
    let (a, b) = two(&[("CLAUDE.md", "Be brief."), ("skills/plan/SKILL.md", "Ask.")]);
    assert_eq!(b.read("CLAUDE.md").as_deref(), Some("Be brief."));
    assert_eq!(b.read("skills/plan/SKILL.md").as_deref(), Some("Ask."));
    b.write("skills/plan/SKILL.md", "Ask why.");
    a.agrees_with(&b);
    assert_eq!(a.read("skills/plan/SKILL.md").as_deref(), Some("Ask why."));
    std::fs::remove_file(a.file("skills/plan/SKILL.md")).unwrap();
    a.agrees_with(&b);
    assert!(
        !b.file("skills/plan").exists(),
        "nor is its empty folder there"
    );
    assert!(b.file("skills").is_dir());
    // A new file of the name of a deleted one is no deletion.
    b.write("skills/plan/SKILL.md", "Ask why.");
    a.agrees_with(&b);
    assert_eq!(a.read("skills/plan/SKILL.md").as_deref(), Some("Ask why."));
}

#[test]
fn what_was_deleted_does_not_come_back_with_a_machine_that_joins() {
    let (a, b) = two(&[("rules/old.md", "Old."), ("rules/new.md", "New.")]);
    std::fs::remove_file(b.file("rules/old.md")).unwrap();
    a.agrees_with(&b);
    let late = machine();
    late.write("rules/old.md", "Old.");
    late.write("rules/new.md", "New.");
    let sealed = let_in(&a.store(), &late.store());
    let by = a.store().keys.line;
    late.store()
        .join(&sealed, &by, Entries::brought_to)
        .unwrap();
    a.agrees_with(&late);
    assert_eq!(
        (a.read("rules/old.md"), late.read("rules/old.md")),
        (None, None)
    );
    assert_eq!(late.read("rules/new.md").as_deref(), Some("New."));
}

#[test]
fn a_machine_that_lost_its_files_gets_them_again_and_deletes_none() {
    let (a, b) = two(&[
        ("rules/a.md", "A."),
        ("rules/b.md", "B."),
        ("settings.json", r#"{ "model": "large" }"#),
    ]);
    std::fs::remove_file(b.file("settings.json")).unwrap();
    a.agrees_with(&b);
    assert_eq!(b.settings()["model"], "large");
    std::fs::remove_dir_all(b.file("")).unwrap();
    std::fs::create_dir(b.file("")).unwrap();
    a.agrees_with(&b);
    for machine in [&a, &b] {
        assert_eq!(machine.read("rules/a.md").as_deref(), Some("A."));
        assert_eq!(machine.read("rules/b.md").as_deref(), Some("B."));
    }
}

#[cfg(unix)]
#[test]
fn a_folder_that_is_not_read_is_not_empty() {
    use std::os::unix::fs::PermissionsExt as _;
    let (a, b) = two(&[("rules/a.md", "A."), ("agents/b.md", "B.")]);
    let shut =
        |mode| std::fs::set_permissions(b.file("rules"), std::fs::Permissions::from_mode(mode));
    shut(0o000).unwrap();
    a.agrees_with(&b);
    shut(0o755).unwrap();
    assert_eq!(a.read("rules/a.md").as_deref(), Some("A."));
}

#[test]
fn a_file_changed_on_two_machines_is_the_later_one_and_the_other_lies_beside_it_on_both() {
    let (a, b) = two(&[("CLAUDE.md", "One.")]);
    a.wrote("CLAUDE.md", "From a.", 20);
    b.wrote("CLAUDE.md", "From b.", 10);
    a.agrees_with(&b);
    for machine in [&a, &b] {
        assert_eq!(machine.read("CLAUDE.md").as_deref(), Some("From b."));
        let earlier = ("CLAUDE.md".to_owned(), Some("From a.".to_owned()));
        assert!(machine.beside().iter().all(|one| *one == earlier));
    }
    let both = [a.beside().len(), b.beside().len()];
    assert!(both.contains(&1), "{both:?}");
    // Once a person removed it, nobody speaks of it.
    for machine in [&a, &b] {
        for one in machine.once().beside {
            std::fs::remove_file(machine.file(&one.file)).unwrap();
        }
        assert_eq!(machine.beside(), []);
    }
}

#[test]
fn the_index_of_a_memory_has_the_lines_of_both() {
    let name = "projects/-srv-proj/memory/MEMORY.md";
    let (a, b) = two(&[(name, "- one\n- two\n")]);
    a.wrote(name, "- one\n- two\n- from a\n", 20);
    b.wrote(name, "- one\n- from b\n", 10);
    a.agrees_with(&b);
    assert_eq!(a.read(name).as_deref(), Some("- one\n- from b\n- from a\n"));
    assert_eq!(a.read(name), b.read(name));
    assert_eq!(a.beside(), []);
    // One goes on alone for a while, and then both again: what was taken out stays out.
    for text in ["- one\n- from b\n- new\n", "- from b\n- new\n"] {
        b.write(name, text);
        a.agrees_with(&b);
    }
    a.wrote(name, "- from b\n- new\n- last of a\n", 5);
    b.write(name, "- from b\n");
    a.agrees_with(&b);
    assert_eq!(a.read(name).as_deref(), Some("- from b\n- last of a\n"));
}

#[test]
fn a_third_machine_that_only_took_a_file_makes_no_version_of_its_own() {
    let (a, b) = two(&[("CLAUDE.md", "One.")]);
    let c = machine();
    let sealed = let_in(&a.store(), &c.store());
    let by = a.store().keys.line;
    c.store().join(&sealed, &by, Entries::brought_to).unwrap();
    a.agrees_with(&c);
    b.wrote("CLAUDE.md", "From b.", 10);
    b.once();
    a.write("CLAUDE.md", "From a.");
    a.agrees_with(&c);
    assert_eq!(c.read("CLAUDE.md").as_deref(), Some("From a."));
    a.agrees_with(&b);
    a.agrees_with(&c);
    for machine in [&a, &b, &c] {
        assert_eq!(machine.read("CLAUDE.md").as_deref(), Some("From a."));
    }
    assert_eq!((b.beside().len(), c.beside()), (1, Vec::new()));
}

#[test]
fn settings_go_by_their_keys_and_a_login_in_them_stays() {
    let (a, b) = two(&[(
        "settings.json",
        r#"{ "model": "large", "env": { "X": "1" } }"#,
    )]);
    let home = a.of.path("home").to_string_lossy().into_owned();
    let mine = serde_json::json!({ "model": "large", "env": { "X": "2", "ANTHROPIC_API_KEY": "of a" },
        "statusLine": { "command": format!("{home}/bin/line") } });
    a.write("settings.json", &mine.to_string());
    b.write(
        "settings.json",
        r#"{ "model": "small", "env": { "X": "1", "ZAI_API_KEY": "of b" } }"#,
    );
    a.agrees_with(&b);
    let (of_a, of_b) = (a.settings(), b.settings());
    assert_eq!(of_a["model"], "small");
    assert_eq!(
        of_a["env"],
        serde_json::json!({ "X": "2", "ANTHROPIC_API_KEY": "of a" })
    );
    assert_eq!(
        of_b["env"],
        serde_json::json!({ "X": "2", "ZAI_API_KEY": "of b" })
    );
    let there = b.of.path("home").to_string_lossy().into_owned();
    let line = format!("{there}/bin/line");
    let line = if cfg!(windows) {
        line.replace('\\', "/")
    } else {
        line
    };
    assert_eq!(of_b["statusLine"]["command"], line);
    let list = std::fs::read_to_string(folder(&a.of.home).join("known.json")).unwrap();
    assert!(!list.contains("of a"));
    // The variables go on one machine; the login of the other stays there.
    a.write("settings.json", r#"{ "model": "small" }"#);
    a.agrees_with(&b);
    assert_eq!(
        b.settings()["env"],
        serde_json::json!({ "ZAI_API_KEY": "of b" })
    );
    assert_eq!(a.settings().get("env"), None);
}

#[test]
fn settings_that_somebody_is_writing_are_left_alone() {
    let (a, b) = two(&[("settings.json", r#"{ "model": "large" }"#)]);
    b.write("settings.json", r#"{ "model": "#);
    a.write("settings.json", r#"{ "model": "small" }"#);
    a.once();
    exchange(&a.store(), &b.store());
    b.once();
    assert_eq!(b.read("settings.json").as_deref(), Some(r#"{ "model": "#));
    b.write("settings.json", r#"{ "model": "large" }"#);
    a.agrees_with(&b);
    assert_eq!(b.settings()["model"], "small");
}

#[cfg(unix)]
#[test]
fn a_link_stays_one_and_a_program_can_be_run_there() {
    use std::os::unix::fs::PermissionsExt as _;
    let (a, b) = two(&[]);
    let target = a.of.path("home/kit/plan");
    std::fs::create_dir_all(a.file("skills")).unwrap();
    std::os::unix::fs::symlink(&target, a.file("skills/plan")).unwrap();
    write_atomic(&a.file("hooks/check.sh"), b"#!/bin/sh\n", 0o755).unwrap();
    std::fs::write(a.file("hooks/data.bin"), [0, 159, 146]).unwrap();
    a.agrees_with(&b);
    let there = std::fs::read_link(b.file("skills/plan")).unwrap();
    assert_eq!(there, b.of.path("home/kit/plan"));
    let mode = std::fs::metadata(b.file("hooks/check.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(
        std::fs::read(b.file("hooks/data.bin")).unwrap(),
        [0, 159, 146]
    );
}

#[test]
fn a_machine_that_leaves_keeps_its_own_files_and_what_it_edited() {
    let (a, b) = two(&[("rules/a.md", "A."), ("rules/b.md", "B.")]);
    b.write("rules/b.md", "Mine now.");
    b.write("agents/own.md", "Own.");
    a.agrees_with(&b);
    b.store().leave(&b.of.home).unwrap();
    let done = b.once();
    assert!(done.stock.is_none() && done.hindered.is_empty());
    assert_eq!(b.read("rules/a.md"), None);
    assert_eq!(b.read("rules/b.md").as_deref(), Some("Mine now."));
    assert_eq!(b.read("agents/own.md").as_deref(), Some("Own."));
}

#[test]
fn a_list_that_nobody_has_is_done_without_until_it_is_there() {
    let (a, b) = two(&[("rules/a.md", "A.")]);
    a.write("rules/of-a.md", "A.");
    a.once();
    exchange(&a.store(), &b.store());
    b.write("rules/of-b.md", "B.");
    let done = b.once();
    assert!(done.lacks_the_list);
    assert_eq!(done.wants[0].by, a.store().keys.id);
    let done = settle(&b.of.home, &b.of.env, &Named::Instead(None)).unwrap();
    assert!(done.gave, "its own list counts meanwhile");
    a.agrees_with(&b);
    for machine in [&a, &b] {
        assert!(machine.read("rules/of-a.md").is_some());
        assert!(machine.read("rules/of-b.md").is_some());
    }
}

#[test]
fn a_name_that_leads_out_of_the_folder_is_never_written() {
    let a = machine();
    let place = Place::of(&a.of.home, &a.of.env);
    for name in [
        "skills/../../x",
        "rules//x",
        "../x",
        "/etc/x",
        "settings.local.json",
    ] {
        assert_eq!(place.file(name), None, "{name}");
        let written: Written =
            serde_json::from_value(serde_json::json!({ "at": { "ms": 1, "by": "x" }, "sha": "0" }))
                .unwrap();
        assert!(place.put(name, &written, b"x").is_err(), "{name}");
    }
    let stock = Stock::new(folder(&a.of.home), place, &BTreeMap::new());
    write_atomic(&folder(&a.of.home).join("secret"), b"x", 0o600).unwrap();
    assert_eq!(stock.get("../files/secret"), None);
}

#[test]
fn an_edit_wakes_and_a_transcript_does_not() {
    let a = machine();
    a.write("rules/a.md", "A.");
    a.write("projects/-srv-proj/one.jsonl", "{}");
    // This system may tell of what was before.
    std::thread::sleep(Duration::from_millis(200));
    let (tell, told) = std::sync::mpsc::channel();
    let edited = move || {
        let _ = tell.send(());
    };
    let _watching = watch(&a.of.home, &a.of.env, edited).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    while told.try_recv().is_ok() {}
    a.write("projects/-srv-proj/one.jsonl", "{}{}");
    assert!(told.recv_timeout(Duration::from_millis(700)).is_err());
    a.write("rules/a.md", "B.");
    assert!(told.recv_timeout(Duration::from_secs(10)).is_ok());
}
