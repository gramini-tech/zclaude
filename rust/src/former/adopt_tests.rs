use super::*;
use crate::admin::editor::fake::FakeEditors;
use crate::model::keychain::fake::Memory;
use crate::service::manager::fake::Fake;

const RC: &str = "alias a=b\nexport PATH=\"/h/.zclaude/bin\":\"$PATH\" # zclaude: claude follows `zclaude use`\nexport B=1\n";

/// A machine of 0.7.0: a signed-in profile, a key, settings, services, shims and an MCP entry.
struct World {
    dir: tempfile::TempDir,
    env: Env,
    run: Fake,
    keychain: Memory,
    editors: FakeEditors,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().to_path_buf();
        let old = user.join(".zclaude");
        let profile = old.join("profiles/work/home");
        fs::create_dir_all(profile.join("agents")).unwrap();
        fs::create_dir_all(old.join("bin")).unwrap();
        fs::create_dir_all(user.join(".local/bin")).unwrap();
        fs::write(old.join("bin/zclaude"), "0.7.0").unwrap();
        fs::write(old.join("bin/claude"), "shim").unwrap();
        fs::write(old.join("settings"), "ZCLAUDE_MODEL=glm\n").unwrap();
        fs::write(
            old.join("profiles.json"),
            serde_json::json!({ "version": 1, "profiles": { "work": {
                "name": "work", "provider": "anthropic", "dir": profile, "createdAt": "2026-12-01T00:00:00.000Z"
            } } })
            .to_string(),
        )
        .unwrap();
        fs::write(
            profile.join(".claude.json"),
            r#"{"mcpServers":{"zclaude":{"command":"/x","args":["mcp"]},"theirs":{"command":"y"}}}"#,
        )
        .unwrap();
        fs::write(user.join(".zshrc"), RC).unwrap();
        std::os::unix::fs::symlink(old.join("bin/zclaude"), user.join(".local/bin/zclaude"))
            .unwrap();
        let env = Env::from_pairs([("HOME", user.to_str().unwrap()), ("USER", "me")]);
        let world = Self {
            dir,
            env,
            run: Fake::default(),
            keychain: Memory::default(),
            editors: FakeEditors::with(&[], &[("VS Code", true)]),
        };
        let shadow = format!("zclaude-shadow-{}", shadow::tag(profile.to_str().unwrap()));
        for (service, account) in [
            ("zclaude", "zai:work"),
            ("zclaude-sync-vault", "me"),
            (shadow.as_str(), "me"),
        ] {
            world.keychain.write(service, account, "s3").unwrap();
        }
        world
    }

    fn path(&self, at: &str) -> PathBuf {
        self.dir.path().join(at)
    }

    fn home(&self) -> Home {
        Home::at(self.path(".cdeck"))
    }

    fn machine(&self) -> Machine<'_, Memory> {
        Machine {
            env: &self.env,
            run: &self.run,
            keychain: &self.keychain,
            editors: &self.editors,
        }
    }

    fn adopt(&self) -> Moved {
        adopt(&self.home(), &self.machine()).unwrap()
    }

    fn item(&self, service: &str, account: &str) -> bool {
        self.keychain.read(service, account).unwrap().is_some()
    }
}

#[test]
fn a_machine_of_the_old_version_moves_with_its_logins_at_the_paths_their_records_hold() {
    let w = World::new();
    assert!(pending(&w.home()));
    // As the installer leaves it: the new binary is there before the old folder is looked at.
    fs::create_dir_all(w.path(".cdeck/bin")).unwrap();
    fs::write(w.path(".cdeck/bin/cdeck"), "new").unwrap();
    let moved = w.adopt();
    assert_eq!(moved.left, Vec::<String>::new());
    assert_eq!((moved.secrets, moved.mcp, moved.shims), (3, 1, true));
    assert!(moved.extension);
    assert_eq!(fs::read_link(w.path(".zclaude")).unwrap(), w.path(".cdeck"));
    assert_eq!(
        profile_dirs(&w.home()),
        [w.path(".zclaude/profiles/work/home").to_str().unwrap()]
    );
    assert!(w.path(".zclaude/profiles/work/home/.claude.json").is_file());
    assert_eq!(
        fs::read_to_string(w.path(".cdeck/bin/cdeck")).unwrap(),
        "new"
    );
    assert!(!w.path(".cdeck/bin/zclaude").exists());
    assert!(fs::symlink_metadata(w.path(".local/bin/zclaude")).is_err());
    assert_eq!(
        fs::read_to_string(w.path(".cdeck/settings")).unwrap(),
        "CDECK_MODEL=glm\n"
    );
    assert_eq!(
        fs::read_to_string(w.path(".zshrc")).unwrap(),
        "alias a=b\nexport B=1\n"
    );
    let mcp = fs::read_to_string(w.path(".cdeck/profiles/work/home/.claude.json")).unwrap();
    assert!(!mcp.contains("zclaude") && mcp.contains("theirs"), "{mcp}");
    assert!(w.item("cdeck", "zai:work") && !w.item("zclaude", "zai:work"));
    assert!(w.item("cdeck-sync-vault", "me") && !w.item("zclaude-sync-vault", "me"));
    assert!(!pending(&w.home()), "nothing is left to move");
}

#[test]
fn the_command_of_the_program_that_node_ran_goes_too() {
    let w = World::new();
    let link = w.path(".local/bin/zclaude");
    fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(w.path(".zclaude/app/zclaude"), &link).unwrap();
    w.adopt();
    assert!(
        fs::symlink_metadata(&link).is_err(),
        "it would start the old program on the moved folder"
    );
}

#[test]
fn an_interrupted_move_is_finished_by_the_next_one() {
    let w = World::new();
    // Killed after the folder moved: the link is not there and nothing else is done.
    fs::rename(w.path(".zclaude"), w.path(".cdeck")).unwrap();
    assert!(pending(&w.home()));
    // A session that was open has made the old folder again.
    fs::create_dir_all(w.path(".zclaude/logs")).unwrap();
    fs::write(w.path(".zclaude/logs/a.log"), "line").unwrap();
    let moved = w.adopt();
    assert_eq!((moved.secrets, moved.left.len()), (3, 0));
    assert_eq!(
        fs::read_to_string(w.path(".cdeck/logs/a.log")).unwrap(),
        "line"
    );
    assert_eq!(fs::read_link(w.path(".zclaude")).unwrap(), w.path(".cdeck"));
    assert!(!pending(&w.home()));
}

#[test]
fn a_store_that_refuses_keeps_its_secrets_and_the_daemon_moves_them_later() {
    let w = World::new();
    *w.keychain.shut_out.lock().unwrap() = true;
    let moved = w.adopt();
    assert_eq!(moved.secrets, 0);
    assert_eq!(moved.left.len(), 1, "said once: {:?}", moved.left);
    assert!(pending(&w.home()));
    assert!(
        moved_line(&moved)
            .unwrap()
            .starts_with("Moved zclaude's folder")
    );
    assert_eq!(moved_line(&w.adopt()), None, "nothing moved this time");
    *w.keychain.shut_out.lock().unwrap() = false;
    assert!(w.item("zclaude", "zai:work"), "kept until it is moved");
    assert!(finish_secrets(&w.home(), &w.env, &w.keychain));
    assert!(w.item("cdeck", "zai:work") && !pending(&w.home()));
}

#[test]
fn a_service_that_starts_beside_the_daemon_waits_until_the_secrets_are_moved() {
    let w = World::new();
    *w.keychain.shut_out.lock().unwrap() = true;
    w.adopt();
    let pause = Duration::from_millis(5);
    let (home, env, keychain) = (w.home(), &w.env, &w.keychain);
    std::thread::scope(|s| {
        let service = s.spawn(|| await_secrets(&home, env, keychain, pause));
        std::thread::sleep(pause * 10);
        assert!(!service.is_finished(), "went on without its secrets");
        // The daemon's turn: the service comes second.
        let turn = fs::File::open(w.path(".cdeck").join(SECRETS_LEFT)).unwrap();
        turn.lock().unwrap();
        *w.keychain.shut_out.lock().unwrap() = false;
        std::thread::sleep(pause * 10);
        assert!(!service.is_finished(), "took no notice of the daemon");
        drop(turn);
        service.join().unwrap();
    });
    assert!(w.item("cdeck", "zai:work") && !pending(&w.home()));
}

#[test]
fn a_store_that_loses_writes_keeps_the_old_item() {
    let w = World::new();
    *w.keychain.loses_writes.lock().unwrap() = true;
    assert_eq!(w.adopt().secrets, 0);
    assert!(w.item("zclaude", "zai:work"));
}

#[test]
fn two_folders_that_both_hold_profiles_are_left_as_they_are() {
    let w = World::new();
    fs::create_dir_all(w.path(".cdeck")).unwrap();
    fs::write(w.path(".cdeck/profiles.json"), "{}").unwrap();
    let error = adopt(&w.home(), &w.machine()).unwrap_err().to_string();
    assert!(error.contains("both hold profiles"), "{error}");
    assert!(w.path(".zclaude/profiles.json").is_file());
}

#[test]
fn going_back_gives_the_old_version_its_folder_settings_and_secrets() {
    let w = World::new();
    w.adopt();
    let back = restore(&w.home(), &w.machine()).unwrap();
    assert_eq!((back.secrets, back.left.len()), (3, 0));
    assert!(is_real_dir(&w.path(".zclaude")) && !w.path(".cdeck").exists());
    assert_eq!(
        profile_dirs(&Home::at(w.path(".zclaude"))),
        [w.path(".zclaude/profiles/work/home").to_str().unwrap()]
    );
    assert_eq!(
        fs::read_to_string(w.path(".zclaude/settings")).unwrap(),
        "ZCLAUDE_MODEL=glm\n"
    );
    assert!(w.item("zclaude", "zai:work") && !w.item("cdeck", "zai:work"));
}

#[test]
fn accounts_that_the_old_version_would_drop_wait_for_the_move_back() {
    let w = World::new();
    w.adopt();
    let (mut registry, _) = Registry::read(&w.home().registry(), Path::new("/"));
    let work = registry.get("work").unwrap().clone();
    let openai = ProviderId::parse("openai").unwrap();
    for name in ["gpt", "taken"] {
        let mut profile = work.clone();
        name.clone_into(&mut profile.name);
        profile.provider = openai;
        profile.login = None;
        registry.profiles.push(profile);
    }
    registry.write(&w.home().registry()).unwrap();

    let back = restore(&w.home(), &w.machine()).unwrap();
    assert!(back.left[0].contains("gpt, taken"), "{:?}", back.left);
    let old = Home::at(w.path(".zclaude"));
    let (mut left, _) = Registry::read(&old.registry(), Path::new("/"));
    assert_eq!(left.names(), ["work"]);
    // The old version writes the file, with an account of its own by one of the names.
    let mut taken = work;
    "taken".clone_into(&mut taken.name);
    left.profiles.push(taken);
    left.write(&old.registry()).unwrap();

    w.adopt();
    let (again, _) = Registry::read(&w.home().registry(), Path::new("/"));
    assert_eq!(again.names(), ["gpt", "taken", "work"]);
    assert_eq!(again.get("gpt").unwrap().provider, openai);
    assert_eq!(again.get("taken").unwrap().provider, ProviderId::Anthropic);
    assert!(!w.home().root().join(ASIDE).exists());
}

#[test]
fn the_old_services_end_under_the_names_they_were_installed_with() {
    let w = World::new();
    let agents = w.path("Library/LaunchAgents");
    let units = w.path(".config/systemd/user");
    fs::create_dir_all(&agents).unwrap();
    fs::create_dir_all(&units).unwrap();
    let scope = Place::from_env(&Home::at(w.path(".zclaude")), &w.env).scope();
    fs::write(agents.join(format!("com.zclaude.router.{scope}.plist")), "").unwrap();
    fs::write(agents.join(format!("com.zclaude.renew.{scope}.plist")), "").unwrap();
    fs::write(units.join(format!("zclaude-router-{scope}.service")), "").unwrap();
    fs::write(units.join(format!("zclaude-renew-{scope}.timer")), "").unwrap();
    let moved = w.adopt();
    assert_eq!(moved.services, ["router"]);
    assert!(moved.renewal);
    let gone = if cfg!(target_os = "macos") {
        &agents
    } else {
        &units
    };
    assert_eq!(fs::read_dir(gone).unwrap().count(), 0);
}
