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
    let here = "/Users/vipinr";
    let entry = paths::entry_name(
        "projects/-Users-vipinr-work-vipinr-niyam/memory/MEMORY.md",
        here,
    );
    assert_eq!(entry, "projects/${HOME}-work-vipinr-niyam/memory/MEMORY.md");
    assert_eq!(
        paths::local_relative(&entry, "/home/bob"),
        "projects/-home-bob-work-vipinr-niyam/memory/MEMORY.md"
    );
    assert_eq!(
        paths::local_relative(&entry, here),
        "projects/-Users-vipinr-work-vipinr-niyam/memory/MEMORY.md"
    );
    // A project outside the home directory keeps its absolute name on every machine.
    assert_eq!(
        paths::entry_name("projects/-srv-shared-proj/memory/MEMORY.md", here),
        "projects/-srv-shared-proj/memory/MEMORY.md"
    );
    // A home that is a prefix of another path's start is not tokenised inside it.
    assert_eq!(paths::entry_name("skills/Users", here), "skills/Users");
    assert!(paths::is_scratch_workspace(
        "-Users-vipinr-Library-Application-Support-Claude-scratch-workspaces-abc"
    ));
    assert!(!paths::is_scratch_workspace(
        "-Users-vipinr-work-Claude-scratch-workspaces-abc"
    ));
}

#[test]
fn home_paths_in_settings_and_text_travel_as_the_token_and_expand_back() {
    let value = json!({ "outputStyle": "default", "statusLine": { "command": "/Users/vipinr/bin/sl" }, "paths": ["/Users/vipinr/a", "/etc/x", "/Users/vipinrother"] });
    let tokenised = paths::tokenise_json(&value, "/Users/vipinr");
    assert_eq!(tokenised["statusLine"]["command"], "${HOME}/bin/sl");
    assert_eq!(
        tokenised["paths"],
        json!(["${HOME}/a", "/etc/x", "/Users/vipinrother"])
    );
    assert_eq!(
        paths::expand_json(&tokenised, "/home/bob")["paths"],
        json!(["/home/bob/a", "/etc/x", "/Users/vipinrother"])
    );
    let text = "See /Users/vipinr/work/x and /Users/vipinr alone; never /Users/vipinrother.";
    assert_eq!(
        paths::tokenise_text(text, "/Users/vipinr"),
        "See ${HOME}/work/x and ${HOME} alone; never /Users/vipinrother."
    );
    assert_eq!(
        paths::expand_text(&paths::tokenise_text(text, "/Users/vipinr"), "/home/bob"),
        "See /home/bob/work/x and /home/bob alone; never /Users/vipinrother."
    );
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
fn settings_json_travels_per_top_level_key_and_leaves_the_local_auth_keys_alone() {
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
    // Both hold `env` and never agreed: the newer edit is the file (B's, here), the other is
    // kept beside it; keys only one of them has arrive on the other.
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
    assert_eq!(on_b["env"]["BAR"], "two");
    assert_eq!(on_b["model"], "opus");
    assert_eq!(
        on_b["outputStyle"],
        "default",
        "{} | {:?}",
        read(&b, "settings.json"),
        on_b_round.applied
    );
    assert_eq!(on_b["feedbackSurveyState"]["lastShown"], 1);
    let copy: String = std::fs::read_dir(claude(&b))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.starts_with("settings.conflict-"))
        .unwrap();
    let kept: Value =
        serde_json::from_str(&std::fs::read_to_string(claude(&b).join(&copy)).unwrap()).unwrap();
    assert_eq!(
        kept,
        json!({ "FOO": "one" }),
        "A's env, never silently dropped"
    );
    let on_a: Value = serde_json::from_str(&read(&a, "settings.json")).unwrap();
    assert_eq!(on_a["env"]["ANTHROPIC_API_KEY"], "a-secret");
    assert_eq!(on_a["env"]["BAR"], "two");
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
    assert_eq!(
        conflicts(&a.home).len() + conflicts(&b.home).len(),
        2,
        "only the first round's"
    );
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
        "Vipin's Mac Mini.local",
        crate::sync::testkit::meta()["fixedNow"].as_i64().unwrap(),
    );
    assert!(
        name.starts_with("MEMORY.conflict-vipin-s-mac-mini-2026122009"),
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
