use super::*;
use crate::native::opinion::rules::Area;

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
fn every_command_that_ships_has_its_files() {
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
        ..Skill::default()
    };
    let mut found = BTreeMap::from([(theirs.name.clone(), theirs)]);
    alias(&mut found);
    assert_eq!(found["review"].about, "theirs");
    assert!(!found["review"].offered);
    assert!(!found.contains_key("where"));
}
