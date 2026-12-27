use super::*;
use crate::native::opinion::rules::Area;
use crate::native::tools::testkit::held;

fn packed(files: &[(&str, &str)]) -> Vec<u8> {
    let mut payload = Vec::new();
    for (path, text) in files {
        let mode = if path.ends_with("/run") { "x" } else { "-" };
        payload.extend(format!("{mode} {} {path}\n{text}", text.len()).into_bytes());
    }
    let mut pack = MAGIC.to_vec();
    pack.extend(miniz_oxide::deflate::compress_to_vec_zlib(&payload, 1));
    pack
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn a_damaged_or_escaping_pack_is_refused_and_leaves_what_was_there() {
    let home = tempfile::tempdir().unwrap();
    install_from(
        &packed(&[("a/SKILL.md", "x\ny"), ("a/run", "")]),
        home.path(),
    )
    .unwrap();
    let dir = home.path().join(FOLDER);
    assert_eq!(text(&dir.join("a/SKILL.md")), "x\ny");
    let whole = packed(&[("a/SKILL.md", "some text that is cut")]);
    let mut bad: Vec<Vec<u8>> = ["../x", "/etc/x", "a/../../x", "c:x", "a\\x"]
        .iter()
        .map(|path| packed(&[(path, "x")]))
        .collect();
    bad.push(whole[..whole.len() - 6].to_vec());
    bad.push(b"other".to_vec());
    for pack in bad {
        assert!(install_from(&pack, home.path()).is_err());
        assert_eq!(text(&dir.join("a/SKILL.md")), "x\ny");
    }
    let left: Vec<_> = std::fs::read_dir(home.path()).unwrap().flatten().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}

#[test]
fn the_shipped_pack_unpacks_and_every_text_of_ours_is_in_it() {
    let home = tempfile::tempdir().unwrap();
    install(home.path()).unwrap();
    let dir = home.path().join(FOLDER);
    for (name, made) in COMMANDS {
        if let Made::Ours(ours) = made {
            assert_eq!(text(&dir.join(name).join("SKILL.md")), ours);
        }
    }
    let rules = dir.join(RULES);
    let files = [rules.clone(), rules.join("packs")].map(|d| std::fs::read_dir(d).unwrap());
    let (mut areas, mut told) = (0, 0);
    for path in files.into_iter().flatten().map(|file| file.unwrap().path()) {
        if path.is_dir() {
            continue;
        }
        let rule = text(&path);
        assert!(!rule.contains("\n  Why:"), "{path:?}");
        let area = Area::read("x.md", &rule);
        assert!(!area.rules.is_empty(), "{path:?}");
        areas += 1;
        // The general ones are in the core, and are told by no subject.
        told += usize::from(area.when.is_some());
    }
    assert!(areas >= 15 && (6..areas).contains(&told), "{areas} {told}");
}

#[test]
fn every_command_and_guard_that_ships_has_its_files() {
    let home = tempfile::tempdir().unwrap();
    install(home.path()).unwrap();
    let dir = home.path().join(FOLDER);
    for (name, made) in COMMANDS {
        let skill = match made {
            Made::Alias(of) => of,
            Made::Packed | Made::Ours(_) => name,
        };
        let head = text(&dir.join(skill).join("SKILL.md"));
        assert!(head.starts_with("---\n") && head.contains("\ndescription:"));
    }
    let ours = hooks(&dir, &[]).unwrap();
    let mut guards = 0;
    for (event, _, hook) in each_hook(&ours) {
        for script in hook["args"].as_array().unwrap() {
            let script = script.as_str().unwrap();
            assert!(!script.contains("__"), "{event}: {script}");
            guards += usize::from(Path::new(script).is_file());
        }
    }
    assert!(guards >= 6, "{guards}: {ours}");
}

#[cfg(unix)]
#[test]
fn an_update_replaces_the_folder_and_keeps_what_a_skill_made_for_itself() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = tempfile::tempdir().unwrap();
    let first = packed(&[("arch-review/SKILL.md", "1"), ("gone/SKILL.md", "1")]);
    install_from(&first, home.path()).unwrap();
    let dir = home.path().join(FOLDER);
    std::fs::create_dir_all(dir.join(ENVIRONMENT)).unwrap();
    std::fs::write(dir.join(ENVIRONMENT).join("stamp"), "s").unwrap();
    // The same version is not written again.
    std::fs::write(dir.join("arch-review/SKILL.md"), "marked").unwrap();
    install_from(&first, home.path()).unwrap();
    assert_eq!(text(&dir.join("arch-review/SKILL.md")), "marked");
    let second = packed(&[
        ("arch-review/SKILL.md", "2"),
        ("arch-review/run", "#!/bin/sh"),
    ]);
    install_from(&second, home.path()).unwrap();
    assert_eq!(text(&dir.join("arch-review/SKILL.md")), "2");
    assert_eq!(text(&dir.join(ENVIRONMENT).join("stamp")), "s");
    assert!(!dir.join("gone").exists());
    let mode = std::fs::metadata(dir.join("arch-review/run")).unwrap();
    assert_eq!(mode.permissions().mode() & 0o777, 0o755);
}

#[test]
fn the_short_name_follows_the_skill_that_won() {
    let theirs = Skill {
        name: "arch-review".into(),
        about: "theirs".into(),
        path: "p".into(),
        offered: true,
    };
    let mut found = BTreeMap::from([(theirs.name.clone(), theirs)]);
    alias(&mut found);
    assert_eq!(found["review"].about, "theirs");
    assert!(!found["review"].offered);
    assert!(!found.contains_key("where"));
}

#[test]
fn a_guard_that_the_person_already_runs_is_not_run_again() {
    let home = tempfile::tempdir().unwrap();
    let group = |matcher: &str, file: &str| json!({ "matcher": matcher, "hooks": [{ "type": "command", "command": "python3", "args": [file] }] });
    let snippet = json!({ "hooks": {
        "PreToolUse": [
            group("Bash|PowerShell", "__AI_RULES__/hooks/scope_guard.py"),
            group("Bash|WebFetch", "__SKILLS__/patent-builder/hooks/confidential_guard.py"),
            group("Agent|Task", "__AI_RULES__/hooks/agent_cap.py"),
        ],
        "Stop": [{ "hooks": [{ "type": "command", "command": "python3", "args": ["__AI_RULES__/hooks/push_reminder.py"] }] }],
    }});
    install_from(&packed(&[(SNIPPET, &snippet.to_string())]), home.path()).unwrap();
    let dir = home.path().join(FOLDER);
    let theirs = json!({ "hooks": {
        "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "command": "python3 \"/c/ai-rules/hooks/scope_guard.py\"" }] }],
        "Stop": [{ "hooks": [{ "command": "python3", "args": ["/c/hooks/push_reminder.py"] }] }],
    }});
    let got = hooks(&dir, &[&theirs]).unwrap();
    let before = got["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(before.len(), 1, "{got}");
    assert_eq!(before[0]["matcher"], "Bash|WebFetch");
    assert_eq!(before[0]["hooks"][0]["command"], "python3");
    let guard = before[0]["hooks"][0]["args"][0].as_str().unwrap();
    assert!(
        guard.starts_with(&*dir.to_string_lossy()) && !guard.contains("__"),
        "{guard}"
    );
    assert!(got["hooks"].get("Stop").is_none());
    let off = off(&got);
    assert!(
        off.contains("3.11") && off.contains("confidential_guard.py"),
        "{off}"
    );
    assert!(!off.contains("scope_guard"), "{off}");
    assert_eq!(hooks(&dir, &[&theirs, &snippet]), None);
}

#[test]
fn the_handovers_guard_runs_where_there_is_something_to_hand_over() {
    let project = tempfile::tempdir().unwrap();
    let handover = "/pack/ai-rules/hooks/session_handover.py";
    assert!(!has_work(handover, project.path()));
    assert!(has_work(
        "/pack/ai-rules/hooks/push_reminder.py",
        project.path()
    ));
    std::fs::create_dir(project.path().join("tmp")).unwrap();
    std::fs::write(project.path().join("tmp/HANDOVER.md"), "next: x").unwrap();
    assert!(has_work(handover, project.path()));
    // Native holds that one by its log, until a project has settings for it.
    let tests = "/pack/ai-rules/hooks/test_scope.py";
    assert!(!has_work(tests, project.path()));
    std::fs::create_dir(project.path().join(".cdeck")).unwrap();
    std::fs::write(project.path().join(".cdeck/test_scope.toml"), "").unwrap();
    assert!(has_work(tests, project.path()));
}

#[cfg(unix)]
#[test]
fn an_old_python_is_passed_over() {
    let bin = tempfile::tempdir().unwrap();
    let fake = |name: &str, body: &str| {
        let path = bin.path().join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        crate::accounts::fsx::set_mode(&path, 0o755).unwrap();
    };
    fake("python3", "echo /old; exit 1");
    assert_eq!(held(python(bin.path().as_os_str())), None);
    fake("python3.12", "echo /new/python");
    assert_eq!(
        held(python(bin.path().as_os_str())),
        Some("/new/python".into())
    );
}
