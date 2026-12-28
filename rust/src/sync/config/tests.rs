use std::path::Path;

use serde_json::json;

use super::manifest::{merge, open_blob, open_manifest, seal_blob, seal_manifest};
use super::*;
use crate::sync::drive::memory::MemoryDrive;
use crate::sync::state;
use crate::sync::testkit::vault_key;

const KEY: fn() -> crate::sync::crypto::Key = vault_key;

fn machine() -> crate::sync::testkit::Machine {
    let m = crate::sync::testkit::machine();
    std::fs::create_dir_all(paths::claude_dir(&m.env)).unwrap();
    state::update(&m.home, "host", |s| s.session = Some("s".into())).unwrap();
    m
}

fn claude(m: &crate::sync::testkit::Machine) -> std::path::PathBuf {
    paths::claude_dir(&m.env)
}

fn put(m: &crate::sync::testkit::Machine, relative: &str, text: &str) -> std::path::PathBuf {
    let file = claude(m).join(relative);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    file
}

fn read(m: &crate::sync::testkit::Machine, relative: &str) -> String {
    std::fs::read_to_string(claude(m).join(relative)).unwrap()
}

fn run(m: &crate::sync::testkit::Machine, drive: &MemoryDrive, at: i64) -> Outcome {
    let key = KEY();
    round(&m.home, &m.env, drive, &key)
        .unwrap_or_else(|e| panic!("round: {e}"))
        .tap(at)
}

trait Tap {
    fn tap(self, at: i64) -> Self;
}

impl Tap for Outcome {
    fn tap(self, _at: i64) -> Self {
        self
    }
}

fn touched(path: &std::path::Path, at_ms: i64) {
    let t =
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(u64::try_from(at_ms).unwrap_or(0));
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn now() -> i64 {
    crate::model::time::now_ms()
}

// ---------------------------------------------------------------- manifest and blobs

#[test]
fn a_manifest_seals_under_its_file_name_and_opens_only_with_its_key_and_name() {
    let mut manifest = Manifest::empty("m1");
    manifest.label = "Laptop".into();
    manifest.set(
        "CLAUDE.md",
        Entry {
            h: stamp(10, 0, "m1"),
            blob: Some("abc".into()),
            mode: 0o644,
            link: false,
            t: 0,
            vs: None,
            vb: None,
        },
    );
    manifest.set(
        "skills/x/SKILL.md",
        Entry {
            h: stamp(11, 0, "m1"),
            blob: None,
            mode: 0,
            link: false,
            t: 0,
            vs: None,
            vb: None,
        },
    );
    let text = seal_manifest(&manifest, &KEY()).unwrap();
    assert_eq!(open_manifest(&text, "m1", &KEY()).unwrap(), manifest);
    assert!(
        open_manifest(&text, "m2", &KEY()).is_err(),
        "sealed for another name"
    );
    assert!(
        open_manifest(&text, "m1", &[9_u8; 32]).is_err(),
        "another vault's key"
    );
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["v", "machine", "sealed"],
        "nothing in the clear but the envelope"
    );
    assert!(
        manifest::manifest_name("m1") == "config-m1.json"
            && manifest::manifest_machine("config-m1.json") == Some("m1")
    );
    assert!(manifest::manifest_machine("journal-m1.json").is_none());
}

fn stamp(wall: i64, counter: i64, machine: &str) -> crate::sync::journal::Stamp {
    crate::sync::journal::Stamp {
        wall,
        counter,
        machine: machine.to_owned(),
    }
}

#[test]
fn a_blob_opens_only_when_its_content_is_its_name() {
    let (sha, text) = seal_blob(b"# hello ${HOME}/x\n", &KEY()).unwrap();
    assert_eq!(sha.len(), 64);
    assert_eq!(
        open_blob(&text, &sha, &KEY()).unwrap(),
        b"# hello ${HOME}/x\n"
    );
    assert!(
        open_blob(&text, &"0".repeat(64), &KEY()).is_err(),
        "the name is additional data"
    );
    let swapped = open_blob(&text, &sha, &KEY()).unwrap();
    let (other, _) = seal_blob(&swapped, &KEY()).unwrap();
    assert_eq!(
        other, sha,
        "the same content is the same file: written once"
    );
}

#[test]
fn merges_the_newest_write_per_path() {
    let (a, b) = (Manifest::empty("a"), Manifest::empty("b"));
    let mut b = b;
    let mut a = a;
    a.set(
        "p",
        Entry {
            h: stamp(5, 0, "a"),
            blob: Some("one".into()),
            mode: 0o644,
            link: false,
            t: 0,
            vs: None,
            vb: None,
        },
    );
    b.set(
        "p",
        Entry {
            h: stamp(9, 0, "b"),
            blob: Some("two".into()),
            mode: 0o644,
            link: false,
            t: 0,
            vs: None,
            vb: None,
        },
    );
    b.set(
        "q",
        Entry {
            h: stamp(1, 0, "b"),
            blob: None,
            mode: 0,
            link: false,
            t: 0,
            vs: None,
            vb: None,
        },
    );
    let view = merge([&a, &b]);
    assert_eq!(
        view.iter()
            .map(|(p, w)| (p.as_str(), w.entry.blob.as_deref(), w.machine.as_str()))
            .collect::<Vec<_>>(),
        [("p", Some("two"), "b"), ("q", None, "b"),]
    );
    // A deletion newer than a write wins; an older one does not.
    a.set(
        "q",
        Entry {
            h: stamp(2, 0, "a"),
            blob: Some("kept".into()),
            mode: 0o644,
            link: false,
            t: 0,
            vs: None,
            vb: None,
        },
    );
    assert_eq!(merge([&b, &a])[1].1.entry.blob.as_deref(), Some("kept"));
}

// ---------------------------------------------------------------- the synced set and the mapping

#[test]
fn only_the_synced_set_is_synced() {
    for yes in [
        "CLAUDE.md",
        "agents/reviewer.md",
        "commands/ship.md",
        "rules/git.md",
        "output-styles/quiet.md",
        "workflows/release.md",
        "themes/dark.json",
        "hooks/check.py",
        "skills/patent-builder/SKILL.md",
        "skills/a/b/c/file.txt",
        "projects/-Users-u-work-x/memory/MEMORY.md",
        "projects/${HOME}-work-x/memory/MEMORY.md",
        "projects/${HOME}-work-x/memory/rules/git.md",
    ] {
        assert!(paths::synced(yes), "{yes}");
    }
    for no in [
        "settings.json",
        "settings.local.json",
        "history.jsonl",
        "file-history/x",
        "plans/x.md",
        "todos/1.json",
        "paste-cache/1",
        "tasks/1.json",
        "session-env/1",
        "patent-builder/record.md",
        "claude-skills/x.md",
        "projects/-Users-u-work-x/abc.jsonl",
        "projects/-Users-u-work-x/memory",
        "projects/-Users-u-work-x",
        "projects/-Users-u-Library-Application-Support-Claude-scratch-workspaces-w1/memory/MEMORY.md",
        "projects/${HOME}-Library-Application-Support-Claude-scratch-workspaces-w1/memory/MEMORY.md",
        "skills/synced/thing/SKILL.md",
        "skills/synced",
        "hooks/state/agents-1.json",
        "hooks/__pycache__/check.cpython-314.pyc",
        "skills/.DS_Store",
        "skills/.trash/x.md",
        "agents/.trash/x.md",
        "memory/MEMORY.md.conflict-here-20261220T090000Z.md",
        "agents",
        "CLAUDE.local.md",
        "plugins/x.json",
    ] {
        assert!(!paths::synced(no), "{no}");
    }
}

#[test]
fn a_memory_slug_travels_with_the_home_prefix_as_a_token_and_back() {
    let here = "/Users/me";
    let entry = paths::entry_name("projects/-Users-me-work-me-shop/memory/MEMORY.md", here);
    assert_eq!(entry, "projects/${HOME}-work-me-shop/memory/MEMORY.md");
    assert_eq!(
        paths::local_relative(&entry, "/home/bob"),
        "projects/-home-bob-work-me-shop/memory/MEMORY.md"
    );
    assert_eq!(
        paths::local_relative(&entry, here),
        "projects/-Users-me-work-me-shop/memory/MEMORY.md"
    );
    // A project outside the home directory keeps its absolute name on every machine.
    assert_eq!(
        paths::entry_name("projects/-srv-shared-proj/memory/MEMORY.md", here),
        "projects/-srv-shared-proj/memory/MEMORY.md"
    );
    // A home that is a prefix of another path's start is not tokenised inside it.
    assert_eq!(paths::entry_name("skills/Users", here), "skills/Users");
    assert!(paths::is_scratch_workspace(
        "-Users-me-Library-Application-Support-Claude-scratch-workspaces-abc"
    ));
    assert!(!paths::is_scratch_workspace(
        "-Users-me-work-Claude-scratch-workspaces-abc"
    ));
}

#[test]
fn home_paths_in_settings_and_text_travel_as_the_token_and_expand_back() {
    let value = json!({ "outputStyle": "default", "statusLine": { "command": "/Users/me/bin/sl" }, "paths": ["/Users/me/a", "/etc/x", "/Users/meother"] });
    let tokenised = paths::tokenise_json(&value, "/Users/me");
    assert_eq!(tokenised["statusLine"]["command"], "${HOME}/bin/sl");
    assert_eq!(
        tokenised["paths"],
        json!(["${HOME}/a", "/etc/x", "/Users/meother"])
    );
    assert_eq!(
        paths::expand_json(&tokenised, "/home/bob")["paths"],
        json!(["/home/bob/a", "/etc/x", "/Users/meother"])
    );
    let text = "See /Users/me/work/x and /Users/me alone; never /Users/meother.";
    assert_eq!(
        paths::tokenise_text(text, "/Users/me"),
        "See ${HOME}/work/x and ${HOME} alone; never /Users/meother."
    );
    assert_eq!(
        paths::expand_text(&paths::tokenise_text(text, "/Users/me"), "/home/bob"),
        "See /home/bob/work/x and /home/bob alone; never /Users/meother."
    );
}

#[test]
fn a_path_under_the_home_directory_means_the_same_on_windows_and_elsewhere() {
    let (robin, me) = (r"C:\Users\robin", "/Users/me");
    for written in [
        r"C:\Users\robin\.claude\kit\plan",
        "C:/Users/robin/.claude/kit/plan",
    ] {
        let travelled = paths::tokenise_link(written, robin);
        assert_eq!(travelled, "${HOME}/.claude/kit/plan");
        assert_eq!(paths::tokenise_path(written, robin), travelled);
        assert_eq!(
            paths::expand_path(&travelled, me),
            "/Users/me/.claude/kit/plan"
        );
        assert_eq!(
            paths::expand_path(&travelled, robin),
            r"C:\Users\robin\.claude\kit\plan"
        );
    }
    assert_eq!(paths::tokenise_link(r"..\kit\plan", robin), "../kit/plan");
    // On other systems a backslash is a character of the name.
    assert_eq!(paths::tokenise_link(r"a\b", me), r"a\b");
    // Neighbours of the home directory and other disks are no paths under it.
    for other in [r"C:\Users\robinson\x", r"D:\kit"] {
        assert_eq!(paths::tokenise_path(other, robin), other);
    }
    // The arguments of a command are not paths: they stay as they were written.
    let command = r"C:\Users\robin\bin\line.exe --match a\d+";
    let travelled = paths::tokenise_path(command, robin);
    assert_eq!(travelled, r"${HOME}\bin\line.exe --match a\d+");
    assert_eq!(paths::expand_path(&travelled, robin), command);
}

#[test]
fn credential_keys_never_leave_and_come_back_from_the_local_file_on_apply() {
    let env_value =
        json!({ "ANTHROPIC_API_KEY": "sk-secret", "ANTHROPIC_BASE_URL": "http://x", "FOO": "bar" });
    let stripped = paths::strip_auth(
        &json!({ "env": env_value, "nested": { "env": { "CLAUDE_CODE_OAUTH_TOKEN": "t", "A": "1" } } }),
    );
    assert_eq!(
        stripped,
        json!({ "env": { "FOO": "bar" }, "nested": { "env": { "A": "1" } } })
    );
    let local = json!({ "env": { "ANTHROPIC_API_KEY": "local-secret", "FOO": "old" } });
    let merged = paths::keep_local_auth(&stripped, Some(&local));
    assert_eq!(
        merged,
        json!({ "env": { "FOO": "bar", "ANTHROPIC_API_KEY": "local-secret" }, "nested": { "env": { "A": "1" } } })
    );
    assert_eq!(
        paths::keep_local_auth(&json!({ "a": 1 }), None),
        json!({ "a": 1 })
    );
}

// ---------------------------------------------------------------- rounds

fn with_keyring(drive: &MemoryDrive) {
    drive.plant(
        "keyring.json",
        &crate::sync::testkit::golden_text("drive/keyring.json"),
    );
}

#[test]
fn a_file_changed_on_one_machine_reaches_the_other_and_the_vault_holds_ciphertext_only() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    put(&a, "CLAUDE.md", "# rules\n");
    put(
        &a,
        "skills/writer/SKILL.md",
        "---\nname: writer\n---\nWrite.\n",
    );
    let first = run(&a, &drive, now());
    assert_eq!(first.pushed, 2, "{first:?}");
    assert!(first.applied.is_empty());
    let names = drive.names();
    assert!(
        names.contains(&format!(
            "config-{}.json",
            state::read(&a.home, "").unwrap().machine
        )),
        "{names:?}"
    );
    assert_eq!(names.iter().filter(|n| n.starts_with("blob-")).count(), 2);
    for name in names
        .iter()
        .filter(|n| n.starts_with("config-") || n.starts_with("blob-"))
    {
        let text = drive.text(name).unwrap();
        assert!(
            !text.contains("rules") && !text.contains("writer"),
            "{name}: {text}"
        );
    }
    let second = run(&b, &drive, now());
    assert_eq!(second.applied.len(), 2, "{second:?}");
    assert_eq!(read(&b, "CLAUDE.md"), "# rules\n");
    assert_eq!(
        read(&b, "skills/writer/SKILL.md"),
        "---\nname: writer\n---\nWrite.\n"
    );
    assert!(run(&b, &drive, now()).is_empty(), "settled");
    // A change on B comes back to A.
    put(&b, "CLAUDE.md", "# rules\n- be kind\n");
    let back = run(&b, &drive, now());
    assert_eq!(back.pushed, 1);
    let again = run(&a, &drive, now());
    assert_eq!(again.applied.len(), 1);
    assert_eq!(read(&a, "CLAUDE.md"), "# rules\n- be kind\n");
}

#[test]
fn settings_json_travels_per_top_level_key_leaves_the_local_auth_keys_alone_and_two_never_agreed_envs_merge()
 {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let a_settings = claude(&a).join("settings.json");
    let b_settings = claude(&b).join("settings.json");
    std::fs::write(
        &a_settings,
        r#"{"env":{"ANTHROPIC_API_KEY":"a-secret","FOO":"one"},"outputStyle":"default","feedbackSurveyState":{"lastShown":1}}"#,
    )
    .unwrap();
    std::fs::write(
        &b_settings,
        r#"{"env":{"ANTHROPIC_API_KEY":"b-secret","BAR":"two"},"model":"opus"}"#,
    )
    .unwrap();
    // Both hold `env` and never agreed: the two objects merge (a variable one side has is
    // that side's to add); keys only one of them has arrive on the other. No conflict.
    touched(&b_settings, now() + 5000);
    run(&a, &drive, now());
    let on_b_round = run(&b, &drive, now());
    run(&a, &drive, now());
    let on_b: Value = serde_json::from_str(&read(&b, "settings.json")).unwrap();
    assert_eq!(on_b_round.applied.len(), 3, "{on_b_round:?}");
    assert_eq!(
        on_b["env"]["ANTHROPIC_API_KEY"], "b-secret",
        "a credential is never written from the vault"
    );
    assert_eq!(
        on_b["env"],
        json!({ "ANTHROPIC_API_KEY": "b-secret", "BAR": "two", "FOO": "one" }),
        "{} | {:?}",
        read(&b, "settings.json"),
        on_b_round.applied
    );
    assert_eq!(on_b["model"], "opus");
    assert_eq!(
        on_b["outputStyle"],
        "default",
        "{} | {:?}",
        read(&b, "settings.json"),
        on_b_round.applied
    );
    assert_eq!(on_b["feedbackSurveyState"]["lastShown"], 1);
    assert!(
        on_b_round.conflicts.is_empty(),
        "{:?}",
        std::fs::read_dir(claude(&b))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    );
    let on_a: Value = serde_json::from_str(&read(&a, "settings.json")).unwrap();
    assert_eq!(on_a["env"]["ANTHROPIC_API_KEY"], "a-secret");
    assert_eq!(
        on_a["env"],
        json!({ "ANTHROPIC_API_KEY": "a-secret", "BAR": "two", "FOO": "one" })
    );
    assert_eq!(on_a["model"], "opus");
    assert!(
        !std::fs::read_to_string(&a_settings)
            .unwrap()
            .contains("b-secret")
    );
    for name in drive.names().iter().filter(|n| n.starts_with("blob-")) {
        let opened = open_blob(
            &drive.text(name).unwrap(),
            name.trim_start_matches("blob-").trim_end_matches(".json"),
            &KEY(),
        )
        .unwrap();
        assert!(!String::from_utf8_lossy(&opened).contains("secret"));
    }
    // A concurrent edit of different keys on both machines: both survive, no conflict.
    run(&b, &drive, now());
    std::fs::write(claude(&a).join("settings.json"), r#"{"env":{"ANTHROPIC_API_KEY":"a-secret","BAR":"two"},"model":"opus","outputStyle":"dark","feedbackSurveyState":{"lastShown":1}}"#).unwrap();
    std::fs::write(&b_settings, r#"{"env":{"ANTHROPIC_API_KEY":"b-secret","BAR":"two"},"model":"opus","alwaysThinkingEnabled":true,"outputStyle":"default","feedbackSurveyState":{"lastShown":1}}"#).unwrap();
    let a_round = run(&a, &drive, now());
    let b_round = run(&b, &drive, now());
    assert!(
        a_round.conflicts.is_empty() && b_round.conflicts.is_empty(),
        "{a_round:?} | {b_round:?}"
    );
    run(&a, &drive, now());
    for m in [&a, &b] {
        let settings: Value = serde_json::from_str(&read(m, "settings.json")).unwrap();
        assert_eq!(
            (
                settings["outputStyle"].as_str(),
                settings["alwaysThinkingEnabled"].clone()
            ),
            (Some("dark"), json!(true))
        );
    }
    assert!(conflicts(&a.home).is_empty() && conflicts(&b.home).is_empty());
}

#[test]
fn a_path_that_left_the_synced_set_is_forgotten_and_deleted_on_no_machine() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let name = "hooks/state/session.json";
    let (blob, sealed) = seal_blob(b"{}", &KEY()).unwrap();
    drive.plant(&manifest::blob_name(&blob), &sealed);
    for m in [&a, &b] {
        put(m, name, "{}");
        put(m, "hooks/check.py", "check\n");
        run(m, &drive, now());
        // As an earlier version recorded it: in this machine's manifest, and agreed.
        let path = manifest::record_path(&sync_dir(&m.home));
        let mut record = Record::read(&path, &id_of(m));
        let entry = Entry {
            h: stamp(now(), 0, &id_of(m)),
            blob: Some(manifest::sha256(b"{}")),
            mode: 0o644,
            link: false,
            t: now(),
            vs: None,
            vb: None,
        };
        let agreed = Agreed {
            h: entry.h.clone(),
            blob: entry.blob.clone(),
        };
        record.manifest.set(name, entry);
        record.set_agreed(name, Some(agreed));
        record.write(&path).unwrap();
        let file = manifest::manifest_name(&id_of(m));
        let text = seal_manifest(&record.manifest, &KEY()).unwrap();
        crate::sync::drive::put(&drive, &drive.list().unwrap(), &file, &text).unwrap();
    }
    for m in [&a, &b, &a] {
        put(m, "hooks/check.py", &format!("check {}\n", id_of(m)));
        run(m, &drive, now());
        assert_eq!(read(m, name), "{}", "the file stays where it is");
        let text = drive.text(&format!("config-{}.json", id_of(m))).unwrap();
        let held = open_manifest(&text, &id_of(m), &KEY()).unwrap();
        assert!(held.get(name).is_none(), "neither named nor marked deleted");
    }
}

#[test]
fn a_deleted_file_travels_as_a_tombstone_and_a_local_edit_outlives_a_remote_deletion() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let file = put(&a, "rules/git.md", "rules\n");
    run(&a, &drive, now());
    run(&b, &drive, now());
    std::fs::remove_file(&file).unwrap();
    let gone = run(&a, &drive, now());
    assert_eq!(gone.pushed, 1, "{gone:?}");
    let manifest = open_manifest(
        &drive
            .text(&format!(
                "config-{}.json",
                state::read(&a.home, "").unwrap().machine
            ))
            .unwrap(),
        &state::read(&a.home, "").unwrap().machine,
        &KEY(),
    )
    .unwrap();
    assert!(manifest.get("rules/git.md").unwrap().is_tombstone());
    let followed = run(&b, &drive, now());
    assert!(
        followed
            .applied
            .iter()
            .any(|l| l.starts_with("rules/git.md removed")),
        "{followed:?}"
    );
    assert!(!claude(&b).join("rules/git.md").exists());
    // B edits a file while A deletes it: B's edit stays and is pushed back.
    let b_file = put(&b, "commands/ship.md", "ship\n");
    run(&b, &drive, now());
    run(&a, &drive, now());
    std::fs::remove_file(claude(&a).join("commands/ship.md")).unwrap();
    run(&a, &drive, now());
    // The time of a file is a few ms coarse on some systems: the edit has to be the later one.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(&b_file, "ship it\n").unwrap();
    run(&b, &drive, now());
    assert_eq!(read(&b, "commands/ship.md"), "ship it\n");
    run(&a, &drive, now());
    assert_eq!(read(&a, "commands/ship.md"), "ship it\n");
}

#[test]
fn memory_index_adds_on_both_sides_remove_on_one_side_and_a_concurrently_edited_line() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let slug = "projects/-srv-proj/memory/MEMORY.md";
    let base =
        "> - [one](one.md): first\n> - [two](two.md): second\n> - [three](three.md): third\n";
    put(&a, slug, base);
    run(&a, &drive, now());
    run(&b, &drive, now());
    let t0 = now() - 10_000;
    let file_a = claude(&a).join(slug);
    let file_b = claude(&b).join(slug);
    // A adds a line and edits "two"; B adds a line and removes "three".
    std::fs::write(&file_a, "> - [one](one.md): first\n> - [two](two.md): second, revised\n> - [three](three.md): third\n> - [four](four.md): from a\n").unwrap();
    std::fs::write(
        &file_b,
        "> - [one](one.md): first\n> - [two](two.md): second\n> - [five](five.md): from b\n",
    )
    .unwrap();
    touched(&file_a, t0 + 1000);
    touched(&file_b, t0 + 2000);
    run(&a, &drive, now());
    let merged = run(&b, &drive, now());
    assert!(
        merged.applied.iter().any(|l| l.contains("merged")),
        "{merged:?}"
    );
    let on_b = read(&b, slug);
    let lines: Vec<&str> = on_b.lines().collect();
    assert!(
        lines.contains(&"> - [four](four.md): from a"),
        "added on A: {on_b}"
    );
    assert!(
        lines.contains(&"> - [five](five.md): from b"),
        "added on B: {on_b}"
    );
    assert!(
        !lines.contains(&"> - [three](three.md): third"),
        "removed on B: {on_b}"
    );
    assert!(
        lines.contains(&"> - [two](two.md): second, revised"),
        "{on_b}"
    );
    assert!(
        !lines.contains(&"> - [two](two.md): second"),
        "the line A edited away is removed on one side: gone\n{on_b}"
    );
    // B is the newer side: its order, then A's additions.
    assert!(
        on_b.find("five").unwrap() < on_b.find("four").unwrap(),
        "{on_b}"
    );
    run(&a, &drive, now());
    assert_eq!(read(&a, slug), on_b, "A takes the merged index");
    assert!(run(&b, &drive, now()).is_empty());
}

#[test]
fn an_edit_on_a_machine_whose_clock_is_behind_reaches_the_others() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let at = |m: &crate::sync::testkit::Machine, ms: i64| {
        run_locked_at(&drive, &m.home, &m.env, &KEY(), ms).unwrap()
    };
    let behind = now() - 3_600_000;
    put(&a, "rules/git.md", "base\n");
    at(&a, now());
    at(&b, behind);
    put(&b, "rules/git.md", "from b\n");
    at(&b, behind + 1);
    at(&a, now());
    assert_eq!(read(&a, "rules/git.md"), "from b\n");
}

#[test]
fn a_text_changed_on_both_sides_keeps_the_newer_and_the_other_beside_it_and_status_lists_it() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    put(&a, "rules/git.md", "base\n");
    run(&a, &drive, now());
    run(&b, &drive, now());
    let (fa, fb) = (
        claude(&a).join("rules/git.md"),
        claude(&b).join("rules/git.md"),
    );
    std::fs::write(&fa, "from a\n").unwrap();
    std::fs::write(&fb, "from b\n").unwrap();
    let t0 = now() - 10_000;
    touched(&fa, t0 + 1000);
    touched(&fb, t0 + 5000);
    run(&a, &drive, now());
    let on_b = run(&b, &drive, now());
    assert_eq!(on_b.conflicts, ["rules/git.md"], "{on_b:?}");
    assert_eq!(read(&b, "rules/git.md"), "from b\n", "B's is newer");
    let copies: Vec<String> = std::fs::read_dir(claude(&b).join("rules"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".conflict-"))
        .collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert!(
        copies[0].starts_with("git.conflict-")
            && Path::new(&copies[0]).extension().is_some_and(|e| e == "md"),
        "{copies:?}"
    );
    assert_eq!(
        std::fs::read_to_string(claude(&b).join("rules").join(&copies[0])).unwrap(),
        "from a\n"
    );
    let listed = conflicts(&b.home);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["path"], "rules/git.md");
    assert_eq!(
        listed[0]["kept"], "this machine",
        "the file holds this machine's version; the copy the other's"
    );
    assert!(listed[0]["file"].as_str().unwrap().ends_with(&copies[0]));
    // A takes B's, and keeps its own beside it, named for A.
    let on_a = run(&a, &drive, now());
    assert_eq!(on_a.conflicts, ["rules/git.md"], "{on_a:?} | b: {on_b:?}");
    assert_eq!(read(&a, "rules/git.md"), "from b\n");
    let copy_a: String = std::fs::read_dir(claude(&a).join("rules"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.contains(".conflict-"))
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(claude(&a).join("rules").join(&copy_a)).unwrap(),
        "from a\n"
    );
    // Conflict copies are not synced, and leave the list once dealt with.
    assert!(run(&a, &drive, now()).is_empty());
    std::fs::remove_file(claude(&a).join("rules").join(&copy_a)).unwrap();
    run(&a, &drive, now());
    assert!(conflicts(&a.home).is_empty());
}

#[test]
fn a_machine_joins_what_the_vault_holds_and_its_own_different_file_is_kept_beside_it() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    put(&a, "CLAUDE.md", "from the vault\n");
    put(&a, "skills/s/SKILL.md", "s\n");
    run(&a, &drive, now());
    let file_b = put(&b, "CLAUDE.md", "mine before joining\n");
    touched(&file_b, now() + 5000);
    let joined = run(&b, &drive, now());
    assert!(
        joined
            .applied
            .iter()
            .any(|l| l.contains("CLAUDE.md changed here and on")),
        "{joined:?}"
    );
    assert_eq!(read(&b, "skills/s/SKILL.md"), "s\n");
    // Never agreed, and B's is the newer edit: B keeps its own, the vault's beside it.
    assert_eq!(read(&b, "CLAUDE.md"), "mine before joining\n");
    let copy: String = std::fs::read_dir(claude(&b))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.contains("CLAUDE.conflict-"))
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(claude(&b).join(&copy)).unwrap(),
        "from the vault\n"
    );
    run(&a, &drive, now());
    assert_eq!(
        read(&a, "CLAUDE.md"),
        "mine before joining\n",
        "A takes B's once it rounds"
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_is_synced_as_a_link_and_never_followed() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    put(&a, "rules/real.md", "content\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink("real.md", claude(&a).join("rules/link.md")).unwrap();
    run(&a, &drive, now());
    let scan = files::scan(&a.env);
    let link = scan.get("rules/link.md").unwrap();
    assert!(link.link);
    assert_eq!(link.content, b"real.md");
    run(&b, &drive, now());
    #[cfg(unix)]
    assert_eq!(
        std::fs::read_link(claude(&b).join("rules/link.md"))
            .unwrap()
            .display()
            .to_string(),
        "real.md"
    );
    assert_eq!(read(&b, "rules/real.md"), "content\n");
}

#[test]
fn an_unreadable_or_broken_settings_file_is_left_alone_neither_pushed_nor_overwritten() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    std::fs::write(claude(&a).join("settings.json"), r#"{"model":"opus"}"#).unwrap();
    run(&a, &drive, now());
    // B's settings.json is a person's edit in progress.
    std::fs::write(claude(&b).join("settings.json"), "{ not json yet").unwrap();
    let outcome = run(&b, &drive, now());
    assert!(outcome.is_empty(), "{outcome:?}");
    assert_eq!(
        std::fs::read_to_string(claude(&b).join("settings.json")).unwrap(),
        "{ not json yet"
    );
    // A's settings.json vanishes for a moment: nothing is pushed, nothing is tombstoned.
    std::fs::write(claude(&a).join("settings.json"), "{ broken").unwrap();
    assert!(run(&a, &drive, now()).is_empty());
    assert_eq!(
        drive
            .names()
            .iter()
            .filter(|n| n.starts_with("config-"))
            .count(),
        1
    );
}

#[test]
fn a_machine_without_claude_code_does_nothing() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let m = machine();
    std::fs::remove_dir_all(claude(&m)).unwrap();
    assert!(run(&m, &drive, now()).is_empty());
    assert!(
        drive.names().iter().all(|n| n == "keyring.json"),
        "{:?}",
        drive.names()
    );
}

#[test]
fn the_record_and_manifest_live_in_files_node_never_rewrites() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let m = machine();
    put(&m, "CLAUDE.md", "x\n");
    run(&m, &drive, now());
    let sync = state::sync_dir(&m.home);
    assert!(
        sync.join("config.json").exists(),
        "this machine's own manifest and agreements"
    );
    let state_text = std::fs::read_to_string(sync.join("state.json")).unwrap();
    assert!(
        !state_text.contains("\"blob\"") && !state_text.contains("CLAUDE.md"),
        "the journal's state file is untouched by config: {state_text}"
    );
    let key_names = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    let state_value: Value = serde_json::from_str(&state_text).unwrap();
    assert_eq!(
        key_names(&state_value),
        [
            "machine",
            "label",
            "email",
            "session",
            "fsm",
            "pageToken",
            "clock",
            "applied",
            "lastSync",
            "lastError",
            "fingerprint",
            "pending",
            "devices"
        ]
    );
}

#[test]
fn a_path_that_climbs_out_of_the_claude_directory_is_never_written() {
    let m = machine();
    for bad in [
        "CLAUDE.md/../../x",
        "rules/../../../etc/passwd",
        "/etc/passwd",
        "projects//memory/MEMORY.md",
    ] {
        assert!(files::local_file(&m.env, bad).is_none(), "{bad}");
    }
    assert!(files::local_file(&m.env, "projects/../memory/x.md").is_none());
}

#[test]
fn conflict_names_carry_the_machine_and_the_moment() {
    let name = files::conflict_name(
        "MEMORY.md",
        "Robin's Mac Mini.local",
        crate::sync::testkit::meta()["fixedNow"].as_i64().unwrap(),
    );
    assert!(
        name.starts_with("MEMORY.conflict-robin-s-mac-mini-2026122009"),
        "{name}"
    );
    assert_eq!(
        std::path::Path::new(&name)
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .as_deref(),
        Some("md")
    );
    assert_eq!(
        files::conflict_name("notes.test.md", "a", 0),
        "notes.test.conflict-a-19700101000000.md"
    );
}

#[test]
fn merge_index_follows_the_rules() {
    let l = |s: &[&str]| s.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    let base = l(&["a", "b", "c"]);
    let ours = l(&["a", "b2", "c", "d"]);
    let theirs = l(&["a", "b", "e"]);
    let (merged, from_theirs, from_ours) = merge::merge_index(&base, &ours, &theirs, true);
    assert_eq!(
        merged,
        l(&["a", "e", "b2", "d"]),
        "theirs' order, a line removed on one side gone, ours' additions after"
    );
    assert_eq!((from_theirs, from_ours), (2, 2));
    let (older_order, _, _) = merge::merge_index(&base, &ours, &theirs, false);
    assert_eq!(
        older_order,
        l(&["a", "b2", "d", "e"]),
        "ours' order, the line theirs removed gone, theirs' addition after"
    );
    let (union, _, _) = merge::merge_index(&[], &l(&["x"]), &l(&["y", "x"]), true);
    assert_eq!(union, l(&["y", "x"]));
    assert_eq!(
        merge::union_index(&l(&["x"]), &l(&["y", "x"])),
        l(&["x", "y"])
    );
}

#[test]
fn mode_and_binary_content_survive() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let binary = claude(&a).join("themes/dark.bin");
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, [0_u8, 159, 146, 150]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    run(&a, &drive, now());
    run(&b, &drive, now());
    assert_eq!(
        std::fs::read(claude(&b).join("themes/dark.bin")).unwrap(),
        [0_u8, 159, 146, 150]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(claude(&b).join("themes/dark.bin"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let _ = Path::new("");
}
// ---------------------------------------------------------------- blobs nobody names

const DAY: i64 = 86_400_000;

fn run_at(m: &crate::sync::testkit::Machine, drive: &MemoryDrive, at: i64) -> Outcome {
    let key = KEY();
    run_locked_at(drive, &m.home, &m.env, &key, at).unwrap_or_else(|e| panic!("round: {e}"))
}

fn id_of(m: &crate::sync::testkit::Machine) -> String {
    state::read(&m.home, "").unwrap().machine
}

/// The blob files in the vault, sorted.
fn blobs(drive: &MemoryDrive) -> Vec<String> {
    let mut names: Vec<String> = drive
        .names()
        .into_iter()
        .filter(|n| n.starts_with("blob-"))
        .collect();
    names.sort();
    names
}

fn blob_file(text: &str) -> String {
    manifest::blob_name(&manifest::sha256(text.as_bytes()))
}

/// The blob files of texts, sorted.
fn blob_files<const N: usize>(texts: [&str; N]) -> Vec<String> {
    let mut names: Vec<String> = texts.iter().map(|t| blob_file(t)).collect();
    names.sort();
    names
}

/// As though this machine had first seen `shas` unnamed `days` ago.
fn seen_unnamed(m: &crate::sync::testkit::Machine, days: i64, shas: &[String]) {
    let path = manifest::record_path(&state::sync_dir(&m.home));
    let mut record = Record::read(&path, &id_of(m));
    for sha in shas {
        record.unreferenced.push((sha.clone(), now() - days * DAY));
    }
    record.write(&path).unwrap();
}

fn conflict_copies(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut copies: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().contains(".conflict-"))
        })
        .collect();
    copies.sort();
    copies
}

#[test]
fn a_blob_no_manifest_names_goes_thirty_days_after_it_was_first_seen_unnamed_and_only_the_newest_writer_collects()
 {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let t0 = now();
    put(&a, "CLAUDE.md", "v1\n");
    run_at(&a, &drive, t0);
    run_at(&b, &drive, t0 + 1000);
    put(&a, "CLAUDE.md", "v2\n");
    run_at(&a, &drive, t0 + 2000);
    put(&a, "CLAUDE.md", "v3\n");
    run_at(&a, &drive, t0 + 3000);
    assert_eq!(
        blobs(&drive),
        blob_files(["v1\n", "v2\n", "v3\n"]),
        "nothing goes at once"
    );
    // B rounds on day 29 and day 31: it tracks, and never collects, since A's manifest carries
    // the newest write (the stamps B's own record holds are A's, mirrored, and do not count).
    assert_eq!(run_at(&b, &drive, t0 + 29 * DAY).collected, 0);
    assert_eq!(run_at(&b, &drive, t0 + 31 * DAY).collected, 0);
    assert_eq!(blobs(&drive).len(), 3, "B is not the collector");
    // A on day 29: the grace is not over. On day 31: v1 and v2 go, v3 (named) stays.
    assert_eq!(run_at(&a, &drive, t0 + 29 * DAY).collected, 0);
    assert_eq!(run_at(&a, &drive, t0 + 31 * DAY).collected, 2);
    assert_eq!(blobs(&drive), blob_files(["v3\n"]));
    assert_eq!(run_at(&a, &drive, t0 + 32 * DAY).collected, 0, "once");
    assert_eq!(read(&b, "CLAUDE.md"), "v3\n");
}

#[test]
fn a_machine_back_after_the_grace_period_takes_what_the_vault_holds_and_an_edit_made_while_away_loses_nothing()
 {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let t0 = now();
    put(&a, "CLAUDE.md", "v1\n");
    run_at(&a, &drive, t0);
    run_at(&b, &drive, t0 + 1000);
    put(&a, "CLAUDE.md", "v2\n");
    run_at(&a, &drive, t0 + 2000);
    run_at(&a, &drive, t0 + 31 * DAY);
    assert!(
        drive.text(&blob_file("v1\n")).is_none(),
        "the version both agreed on is unnamed once A moved on"
    );
    // B comes back unchanged: what A's manifest names is there, and is taken.
    let back = run_at(&b, &drive, t0 + 32 * DAY);
    assert_eq!(back.applied.len(), 1, "{back:?}");
    assert_eq!(read(&b, "CLAUDE.md"), "v2\n");
    // B is away again. A moves on (v3, so v2 is unnamed from day 33), B edits on day 60, and A
    // collects v2 on day 64. B rounds on day 65: both changed and no base is left to merge by,
    // so the later edit is the file and the other beside it, as for any text; nothing is lost.
    put(&a, "CLAUDE.md", "v3\n");
    run_at(&a, &drive, t0 + 33 * DAY);
    std::fs::write(claude(&b).join("CLAUDE.md"), "edited away\n").unwrap();
    touched(&claude(&b).join("CLAUDE.md"), t0 + 60 * DAY);
    assert_eq!(run_at(&a, &drive, t0 + 64 * DAY).collected, 1, "v2");
    assert!(drive.text(&blob_file("v2\n")).is_none());
    let edited = run_at(&b, &drive, t0 + 65 * DAY);
    assert_eq!(edited.conflicts, ["CLAUDE.md"], "{edited:?}");
    assert_eq!(read(&b, "CLAUDE.md"), "edited away\n");
    let copies = conflict_copies(&claude(&b));
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(std::fs::read_to_string(&copies[0]).unwrap(), "v3\n");
    let on_a = run_at(&a, &drive, t0 + 66 * DAY);
    assert_eq!(read(&a, "CLAUDE.md"), "edited away\n");
    assert!(
        on_a.applied
            .iter()
            .any(|l| l.starts_with("CLAUDE.md") && l.contains("earlier version kept")),
        "A held nothing new: it takes B's and keeps its own v3 beside it: {on_a:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&conflict_copies(&claude(&a))[0]).unwrap(),
        "v3\n"
    );
}

#[test]
fn a_blob_only_a_conflicts_displaced_version_names_stays_and_what_nobody_names_goes() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b, c) = (machine(), machine(), machine());
    let t0 = now();
    let (fa, fb) = (
        put(&a, "rules/git.md", "base\n"),
        claude(&b).join("rules/git.md"),
    );
    run_at(&a, &drive, t0);
    run_at(&b, &drive, t0 + 1000);
    run_at(&c, &drive, t0 + 1000);
    // A and B both edit; B's is the later edit, so B's is the file and A's the displaced one.
    std::fs::write(&fa, "from a\n").unwrap();
    std::fs::write(&fb, "from b\n").unwrap();
    touched(&fa, t0 + 10_000);
    touched(&fb, t0 + 20_000);
    run_at(&a, &drive, t0 + 30_000);
    let on_b = run_at(&b, &drive, t0 + 40_000);
    assert_eq!(on_b.conflicts, ["rules/git.md"], "{on_b:?}");
    // C takes B's version; from then on no current entry names `base`.
    run_at(&c, &drive, t0 + 50_000);
    // B (the newest writer) first sees `base` unnamed on day 30 and collects it on day 31; A's
    // version, which B's entry names as the one it displaced, stays.
    assert_eq!(run_at(&b, &drive, t0 + 30 * DAY).collected, 0);
    assert_eq!(run_at(&b, &drive, t0 + 31 * DAY).collected, 1, "base");
    assert_eq!(
        blobs(&drive),
        blob_files(["from a\n", "from b\n"]),
        "displaced by a conflict: named, kept"
    );
    // A takes B's version and keeps its own beside it, so no current entry names `from a`
    // either; the conflict's name for it keeps it past another grace period.
    let on_a = run_at(&a, &drive, t0 + 32 * DAY);
    assert_eq!(read(&a, "rules/git.md"), "from b\n");
    assert_eq!(
        std::fs::read_to_string(&conflict_copies(&claude(&a).join("rules"))[0]).unwrap(),
        "from a\n"
    );
    assert_eq!(on_a.collected, 0);
    run_at(&b, &drive, t0 + 33 * DAY);
    run_at(&b, &drive, t0 + 64 * DAY);
    assert_eq!(
        blobs(&drive),
        blob_files(["from a\n", "from b\n"]),
        "{:?}",
        blobs(&drive)
    );
}

#[test]
fn a_manifest_of_a_machine_without_collection_keeps_its_blobs_named_and_one_that_does_not_open_stops_collection()
 {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let t0 = now();
    put(&a, "CLAUDE.md", "v1\n");
    run_at(&a, &drive, t0);
    // B runs a version without collection: it wrote v2, then v3; its manifest names v3 only.
    let (v2, text2) = seal_blob(b"v2\n", &KEY()).unwrap();
    let (v3, text3) = seal_blob(b"v3\n", &KEY()).unwrap();
    drive.plant(&manifest::blob_name(&v2), &text2);
    drive.plant(&manifest::blob_name(&v3), &text3);
    let b_id = id_of(&b);
    let mut old = Manifest::empty(&b_id);
    old.set(
        "CLAUDE.md",
        Entry {
            h: stamp(t0 + 5000, 0, &b_id),
            blob: Some(v3.clone()),
            mode: 0o644,
            link: false,
            t: t0,
            vs: None,
            vb: None,
        },
    );
    drive.plant(
        &manifest::manifest_name(&b_id),
        &seal_manifest(&old, &KEY()).unwrap(),
    );
    let (orphan, orphan_text) = seal_blob(b"orphan\n", &KEY()).unwrap();
    drive.plant(&manifest::blob_name(&orphan), &orphan_text);
    seen_unnamed(&a, 40, &[blob_file("v1\n"), v2.clone(), orphan.clone()]);
    // B wrote the newest manifest and never collects: A, not the collector, leaves all be.
    assert_eq!(run_at(&a, &drive, t0 + 10_000).collected, 0);
    assert_eq!(blobs(&drive).len(), 4, "{:?}", blobs(&drive));
    // A writes something newer and collects: what nobody names goes (v2, the orphan); what B's
    // manifest names stays (v3); v1, which A's own manifest named until this round, starts
    // its grace now.
    put(&a, "CLAUDE.md", "v4\n");
    assert_eq!(
        run_at(&a, &drive, t0 + 20_000).collected,
        2,
        "v2 and the orphan"
    );
    assert_eq!(blobs(&drive), blob_files(["v1\n", "v3\n", "v4\n"]));
    put(&a, "CLAUDE.md", "v5\n");
    assert_eq!(
        run_at(&a, &drive, t0 + 31 * DAY).collected,
        1,
        "v1, a grace later"
    );
    assert_eq!(blobs(&drive), blob_files(["v3\n", "v4\n", "v5\n"]));
    put(&a, "CLAUDE.md", "v6\n");
    // A manifest that does not open (a version this does not know, or a damaged file): what it
    // names is unknown, so nothing is collected until it is gone.
    let (orphan2, text) = seal_blob(b"orphan 2\n", &KEY()).unwrap();
    drive.plant(&manifest::blob_name(&orphan2), &text);
    seen_unnamed(&a, 40, std::slice::from_ref(&orphan2));
    drive.plant(
        "config-ffffffff.json",
        r#"{"v":1,"machine":"ffffffff","sealed":{}"#,
    );
    put(&a, "CLAUDE.md", "v7\n");
    assert_eq!(run_at(&a, &drive, t0 + 32 * DAY).collected, 0);
    assert!(drive.text(&manifest::blob_name(&orphan2)).is_some());
    let unreadable = drive
        .list()
        .unwrap()
        .into_iter()
        .find(|f| f.name == "config-ffffffff.json")
        .unwrap();
    drive.remove(&unreadable.id).unwrap();
    put(&a, "CLAUDE.md", "v8\n");
    assert_eq!(
        run_at(&a, &drive, t0 + 33 * DAY).collected,
        1,
        "{:?}",
        blobs(&drive)
    );
    assert!(drive.text(&manifest::blob_name(&orphan2)).is_none());
    assert!(
        drive.text(&blob_file("v3\n")).is_some(),
        "B's manifest still names it"
    );
}

#[test]
fn a_named_blob_gone_from_the_vault_is_put_back_by_the_machine_that_holds_it_and_nobody_fails_meanwhile()
 {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let t0 = now();
    put(&a, "CLAUDE.md", "v2\n");
    run_at(&a, &drive, t0);
    let named = drive
        .list()
        .unwrap()
        .into_iter()
        .find(|f| f.name == blob_file("v2\n"))
        .unwrap();
    drive.remove(&named.id).unwrap();
    // B never held it: the path is left alone this round, and the round does not fail.
    let waiting = run_at(&b, &drive, t0 + 1000);
    assert!(
        waiting.is_empty() && !claude(&b).join("CLAUDE.md").exists(),
        "{waiting:?}"
    );
    // A still holds the content its manifest names: put back, and B takes it.
    assert!(run_at(&a, &drive, t0 + 2000).is_empty());
    assert!(drive.text(&blob_file("v2\n")).is_some());
    assert_eq!(run_at(&b, &drive, t0 + 3000).applied.len(), 1);
    assert_eq!(read(&b, "CLAUDE.md"), "v2\n");
}

// ---------------------------------------------------------------- settings merged below the top level

fn settings_of(m: &crate::sync::testkit::Machine, text: &str) -> std::path::PathBuf {
    let file = claude(m).join("settings.json");
    std::fs::write(&file, text).unwrap();
    file
}

fn settings(m: &crate::sync::testkit::Machine) -> Value {
    serde_json::from_str(&read(m, "settings.json")).unwrap()
}

fn as_set(value: &Value) -> Vec<String> {
    let mut items: Vec<String> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    items.sort();
    items
}

#[test]
fn env_and_permission_rules_changed_on_two_machines_merge_below_the_top_level_and_a_third_machine_takes_the_result()
 {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b, c) = (machine(), machine(), machine());
    let t0 = now();
    let base = r#"{"env":{"ANTHROPIC_API_KEY":"a-secret","FOO":"one","BAR":"two"},"permissions":{"allow":["Bash(git:*)","Bash(ls:*)"],"deny":["Read(./.env)"]},"model":"opus"}"#;
    settings_of(&a, base);
    settings_of(&b, &base.replace("a-secret", "b-secret"));
    settings_of(
        &c,
        r#"{"env":{"FOO":"one","BAR":"two"},"permissions":{"allow":["Bash(git:*)","Bash(ls:*)"],"deny":["Read(./.env)"]},"model":"opus"}"#,
    );
    for (m, at) in [(&a, 0), (&b, 1000), (&c, 1000)] {
        run_at(m, &drive, t0 + at);
    }
    // A adds a variable, drops a rule, denies writes. B changes FOO, allows a host, undoes the
    // read denial. No key is touched by both.
    settings_of(
        &a,
        r#"{"env":{"ANTHROPIC_API_KEY":"a-secret","FOO":"one","BAR":"two","BAZ":"three"},"permissions":{"allow":["Bash(ls:*)"],"deny":["Read(./.env)","Write(*)"]},"model":"opus"}"#,
    );
    settings_of(
        &b,
        r#"{"env":{"ANTHROPIC_API_KEY":"b-secret","FOO":"uno","BAR":"two"},"permissions":{"allow":["Bash(git:*)","Bash(ls:*)","Web(google.com)"],"deny":[]},"model":"opus"}"#,
    );
    run_at(&a, &drive, t0 + 2000);
    let on_b = run_at(&b, &drive, t0 + 3000);
    let back = run_at(&a, &drive, t0 + 4000);
    let on_c = run_at(&c, &drive, t0 + 5000);
    for outcome in [&on_b, &back, &on_c] {
        assert!(outcome.conflicts.is_empty(), "{outcome:?}");
    }
    for line in [
        "settings.json#env merged with",
        "settings.json#permissions merged with",
    ] {
        assert!(
            on_b.applied.iter().any(|l| l.starts_with(line)),
            "{line}: {:?}",
            on_b.applied
        );
    }
    // Every machine keeps its own credential and holds every change.
    for (m, secret) in [(&a, "a-secret"), (&b, "b-secret"), (&c, "__none__")] {
        let s = settings(m);
        let mut env = json!({ "FOO": "uno", "BAR": "two", "BAZ": "three" });
        if secret != "__none__" {
            env["ANTHROPIC_API_KEY"] = json!(secret);
        }
        assert_eq!(s["env"], env, "{}", read(m, "settings.json"));
        assert_eq!(
            as_set(&s["permissions"]["allow"]),
            ["Bash(ls:*)", "Web(google.com)"],
            "git dropped on A, google added on B"
        );
        assert_eq!(
            as_set(&s["permissions"]["deny"]),
            ["Write(*)"],
            "the read denial undone on B, writes denied on A"
        );
        assert_eq!(s["model"], "opus");
    }
    // C, which took the merge, now changes a third thing while A changes another.
    let mut s = settings(&c);
    s["permissions"]["allow"]
        .as_array_mut()
        .unwrap()
        .push(json!("Bash(cargo:*)"));
    settings_of(&c, &s.to_string());
    let mut s = settings(&a);
    s["permissions"]["additionalDirectories"] = json!(["/srv/share"]);
    settings_of(&a, &s.to_string());
    for (m, at) in [(&c, 10_000), (&a, 11_000), (&b, 12_000), (&c, 13_000)] {
        let outcome = run_at(m, &drive, t0 + at);
        assert!(outcome.conflicts.is_empty(), "{outcome:?}");
    }
    for m in [&a, &b, &c] {
        let s = settings(m);
        assert_eq!(
            as_set(&s["permissions"]["allow"]),
            ["Bash(cargo:*)", "Bash(ls:*)", "Web(google.com)"]
        );
        assert_eq!(
            s["permissions"]["additionalDirectories"],
            json!(["/srv/share"])
        );
    }
}

#[test]
fn the_same_nested_key_changed_on_both_sides_keeps_the_newer_and_the_other_whole_value_beside_it() {
    let drive = MemoryDrive::new();
    with_keyring(&drive);
    let (a, b) = (machine(), machine());
    let t0 = now();
    let base = r#"{"env":{"ANTHROPIC_API_KEY":"a-secret","FOO":"one","BAR":"two"},"permissions":{"allow":["Bash(ls:*)"]}}"#;
    settings_of(&a, base);
    let b_settings = settings_of(&b, &base.replace("a-secret", "b-secret"));
    run_at(&a, &drive, t0);
    run_at(&b, &drive, t0 + 1000);
    // Both change FOO, differently; each adds a variable of its own. B's edit is the later one.
    settings_of(
        &a,
        r#"{"env":{"ANTHROPIC_API_KEY":"a-secret","FOO":"from a","BAR":"two","BAZ":"three"},"permissions":{"allow":["Bash(ls:*)"]}}"#,
    );
    settings_of(
        &b,
        r#"{"env":{"ANTHROPIC_API_KEY":"b-secret","FOO":"from b","BAR":"two","QUX":"four"},"permissions":{"allow":["Bash(ls:*)"]}}"#,
    );
    touched(&b_settings, t0 + 9000);
    run_at(&a, &drive, t0 + 2000);
    let on_b = run_at(&b, &drive, t0 + 3000);
    assert_eq!(on_b.conflicts, ["settings.json#env"], "{on_b:?}");
    assert!(
        on_b.applied
            .iter()
            .any(|l| l.starts_with("settings.json#env merged with")
                && l.contains("one key changed on both (env.FOO)")
                && l.contains("this machine's value kept as the file")),
        "{:?}",
        on_b.applied
    );
    assert_eq!(
        settings(&b)["env"],
        json!({ "ANTHROPIC_API_KEY": "b-secret", "FOO": "from b", "BAR": "two", "BAZ": "three", "QUX": "four" }),
        "B's FOO, and every change made on one side"
    );
    let copies = conflict_copies(&claude(&b));
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(&copies[0]).unwrap()).unwrap(),
        json!({ "FOO": "from a", "BAR": "two", "BAZ": "three" }),
        "A's whole value of the key; a credential never there"
    );
    let listed = conflicts(&b.home);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["path"], "settings.json#env");
    assert_eq!(listed[0]["kept"], "this machine");
    // B's entry names the blob it displaced (A's env as it travels), so the collector keeps it.
    let b_id = id_of(&b);
    let a_id = id_of(&a);
    let manifest = open_manifest(
        &drive.text(&manifest::manifest_name(&b_id)).unwrap(),
        &b_id,
        &KEY(),
    )
    .unwrap();
    let entry = manifest.get("settings.json#env").unwrap();
    assert_eq!(
        entry.vs.as_ref().map(|s| s.machine.as_str()),
        Some(a_id.as_str())
    );
    assert_eq!(
        entry.vb.as_deref(),
        Some(manifest::sha256(br#"{"FOO":"from a","BAR":"two","BAZ":"three"}"#).as_str()),
        "the displaced blob, for the collector"
    );
    // A rounds: the same merge, the same result, and its own FOO kept beside it.
    let on_a = run_at(&a, &drive, t0 + 4000);
    assert_eq!(on_a.conflicts, ["settings.json#env"], "{on_a:?}");
    assert_eq!(
        settings(&a)["env"],
        json!({ "ANTHROPIC_API_KEY": "a-secret", "FOO": "from b", "BAR": "two", "BAZ": "three", "QUX": "four" }),
        "{}",
        read(&a, "settings.json")
    );
    assert_eq!(
        std::fs::read_to_string(&conflict_copies(&claude(&a))[0]).unwrap(),
        std::fs::read_to_string(&copies[0]).unwrap(),
        "both machines keep A's FOO beside the file"
    );
    assert_eq!(conflicts(&a.home).len(), 1);
    assert!(run_at(&b, &drive, t0 + 5000).is_empty(), "settled");
}

#[test]
fn settings_merge_follows_the_rules() {
    let key = "permissions";
    let base = json!({ "allow": ["a", "b"], "deny": ["d"], "defaultMode": "default", "extra": { "x": 1, "y": 2 } });
    let ours = json!({ "allow": ["b", "c"], "deny": ["d"], "defaultMode": "plan", "extra": { "x": 1, "y": 3 } });
    let theirs = json!({ "allow": ["a", "b", "w"], "deny": [], "defaultMode": "default", "extra": { "x": 5, "y": 2, "z": 9 } });
    let merged = merge::settings(Some(&base), &ours, &theirs, true, key);
    assert_eq!(
        merged.value,
        json!({ "allow": ["b", "w", "c"], "deny": [], "defaultMode": "plan", "extra": { "x": 5, "y": 3, "z": 9 } }),
        "each side's change taken: a dropped on ours, w added on theirs; the newer side's order"
    );
    assert!(merged.contested.is_empty(), "{:?}", merged.contested);
    // The same key on both sides: the newer, and the path named.
    let ours = json!({ "defaultMode": "plan", "hooks": [{ "matcher": "Bash" }] });
    let theirs = json!({ "defaultMode": "acceptEdits", "hooks": [{ "matcher": "Edit" }] });
    let merged = merge::settings(Some(&base), &ours, &theirs, false, key);
    assert_eq!(
        merged.value["defaultMode"], "plan",
        "ours is the later edit"
    );
    assert_eq!(
        merged.value["hooks"], ours["hooks"],
        "an array that is a list is one value"
    );
    assert_eq!(
        merged.contested,
        ["permissions.defaultMode", "permissions.hooks"]
    );
    let merged = merge::settings(Some(&base), &ours, &theirs, true, key);
    assert_eq!(merged.value["hooks"], theirs["hooks"]);
    // A deletion against an edit keeps the edit; a deletion on one side alone goes.
    let merged = merge::settings(
        Some(&json!({ "a": 1, "b": 2, "c": 0 })),
        &json!({ "a": 1, "b": 2, "c": 3 }),
        &json!({ "b": 2 }),
        true,
        "env",
    );
    assert_eq!(merged.value, json!({ "b": 2, "c": 3 }));
    assert!(merged.contested.is_empty());
    // No base: a key one side holds is that side's, a set is the union, the rest conflicts.
    let merged = merge::settings(None, &json!({ "x": 1 }), &json!({ "y": 2 }), true, "env");
    assert_eq!(merged.value, json!({ "x": 1, "y": 2 }));
    let merged = merge::settings(None, &json!({ "x": 1 }), &json!({ "x": 2 }), true, "env");
    assert_eq!(merged.value, json!({ "x": 2 }));
    assert_eq!(merged.contested, ["env.x"]);
    let merged = merge::settings(
        None,
        &json!(["b", "a"]),
        &json!(["c", "a"]),
        true,
        "enabledMcpjsonServers",
    );
    assert_eq!(merged.value, json!(["b", "a", "c"]));
    // A scalar at the top: one value, taken from the side that changed it.
    let merged = merge::settings(
        Some(&json!("opus")),
        &json!("sonnet"),
        &json!("opus"),
        true,
        "model",
    );
    assert_eq!(merged.value, json!("sonnet"));
    assert!(merged.contested.is_empty());
}

/// A vault far away: every read takes a moment, and each file's first read fails when `fails`.
struct Far<'a> {
    vault: &'a MemoryDrive,
    fails: bool,
    /// How many reads are under way, the most there were, and which files were read.
    now: std::sync::Mutex<(usize, usize, Vec<String>)>,
}

impl Drive for Far<'_> {
    fn read(&self, id: &str) -> Result<String> {
        let first = {
            let mut now = self.now.lock().unwrap();
            now.0 += 1;
            now.1 = now.1.max(now.0);
            let first = !now.2.iter().any(|seen| seen == id);
            now.2.push(id.to_owned());
            first
        };
        std::thread::sleep(std::time::Duration::from_millis(5));
        self.now.lock().unwrap().0 -= 1;
        if first && self.fails {
            return Err(SyncError::Drive("a read was cut".into()));
        }
        self.vault.read(id)
    }
    fn list(&self) -> Result<Vec<DriveFile>> {
        self.vault.list()
    }
    fn create(&self, name: &str, text: &str) -> Result<String> {
        self.vault.create(name, text)
    }
    fn update(&self, id: &str, text: &str) -> Result<()> {
        self.vault.update(id, text)
    }
    fn remove(&self, id: &str) -> Result<()> {
        self.vault.remove(id)
    }
    fn start_page_token(&self) -> Result<String> {
        self.vault.start_page_token()
    }
    fn changes(&self, page_token: &str) -> Result<crate::sync::drive::Changes> {
        self.vault.changes(page_token)
    }
}

#[test]
fn a_machine_that_joins_reads_its_files_several_at_a_time() {
    let from = machine();
    for n in 0..40 {
        put(
            &from,
            &format!("skills/s{n}/SKILL.md"),
            &format!("skill {n}"),
        );
    }
    let vault = MemoryDrive::default();
    run(&from, &vault, now());
    let far = |fails| Far {
        vault: &vault,
        fails,
        now: std::sync::Mutex::default(),
    };
    let joined = machine();
    let drive = far(false);
    round(&joined.home, &joined.env, &drive, &KEY()).unwrap();
    for n in 0..40 {
        let text = read(&joined, &format!("skills/s{n}/SKILL.md"));
        assert_eq!(text, format!("skill {n}"));
    }
    let (_, most, mut seen) = drive.now.into_inner().unwrap();
    assert!((2..=READERS).contains(&most), "{most} at once");
    let all = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), all, "no file is read twice");
    // In step, a round reads no file again but the other machine's list.
    let drive = far(false);
    round(&joined.home, &joined.env, &drive, &KEY()).unwrap();
    assert_eq!(drive.now.into_inner().unwrap().2.len(), 1);

    // A read that was cut is made again when the file's turn comes.
    let unlucky = machine();
    let mut drive = far(true);
    let list = vault.list().unwrap();
    let list = list
        .iter()
        .find(|f| manifest::manifest_machine(&f.name).is_some());
    drive
        .now
        .get_mut()
        .unwrap()
        .2
        .push(list.unwrap().id.clone());
    round(&unlucky.home, &unlucky.env, &drive, &KEY()).unwrap();
    assert_eq!(read(&unlucky, "skills/s7/SKILL.md"), "skill 7");
}
