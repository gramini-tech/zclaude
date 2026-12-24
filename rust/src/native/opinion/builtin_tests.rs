use super::*;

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
    for rule in std::fs::read_dir(dir.join(RULES)).into_iter().flatten() {
        let path = rule.unwrap().path();
        assert!(
            path.is_dir() || !text(&path).contains("\n  Why:"),
            "{path:?}"
        );
    }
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
        ],
        "Stop": [{ "hooks": [{ "type": "command", "command": "python3", "args": ["__AI_RULES__/hooks/push_reminder.py"] }] }],
    }});
    install_from(&packed(&[(SNIPPET, &snippet.to_string())]), home.path()).unwrap();
    let dir = home.path().join(FOLDER);
    let theirs = json!({ "hooks": {
        "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "command": "python3 \"/c/ai-rules/hooks/scope_guard.py\"" }] }],
        "Stop": [{ "hooks": [{ "command": "python3", "args": ["/c/hooks/push_reminder.py"] }] }],
    }});
    let got = hooks(&dir, &[&theirs], || Some("/py".into()))
        .unwrap()
        .unwrap();
    let before = got["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(before.len(), 1, "{got}");
    assert_eq!(before[0]["matcher"], "Bash|WebFetch");
    assert_eq!(before[0]["hooks"][0]["command"], "/py");
    let guard = before[0]["hooks"][0]["args"][0].as_str().unwrap();
    assert!(
        guard.starts_with(&*dir.to_string_lossy()) && !guard.contains("__"),
        "{guard}"
    );
    assert!(got["hooks"].get("Stop").is_none());
    let off = hooks(&dir, &[&theirs], || None).unwrap_err();
    assert!(
        off.contains("3.11") && off.contains("confidential_guard.py"),
        "{off}"
    );
    assert!(!off.contains("scope_guard"), "{off}");
    let nobody = || -> Option<PathBuf> { panic!("nothing is left to run") };
    assert_eq!(hooks(&dir, &[&theirs, &snippet], nobody), Ok(None));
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
    assert_eq!(python(bin.path().as_os_str()), None);
    fake("python3.12", "echo /new/python");
    assert_eq!(python(bin.path().as_os_str()), Some("/new/python".into()));
}
