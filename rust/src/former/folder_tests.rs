//! The folder under its two names, on every system: a session of the old version is at work in it.

use std::io::Write as _;

use super::*;

struct Folder {
    _dir: tempfile::TempDir,
    old: PathBuf,
    home: Home,
}

/// The old version's folder, and the new one as the running installer has begun it.
fn folder() -> Folder {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join(".zclaude");
    let new = dir.path().join(".cdeck");
    for sub in [old.join("logs"), new.join("logs"), new.join("bin")] {
        fs::create_dir_all(sub).unwrap();
    }
    fs::write(old.join("profiles.json"), "{}").unwrap();
    fs::write(new.join("bin").join(binary(&NEW)), "new").unwrap();
    Folder {
        _dir: dir,
        old,
        home: Home::at(&new),
    }
}

#[test]
fn the_folder_moves_while_programs_write_in_it() {
    let f = folder();
    let new = f.home.root();
    let mut session = fs::File::create(f.old.join("logs/session.log")).unwrap();
    let mut installer = fs::File::create(new.join("logs/installer.log")).unwrap();
    assert!(pending(&f.home));
    move_folder(&f.old, new).unwrap();
    session.write_all(b"goes on").unwrap();
    installer.write_all(b"too").unwrap();
    for at in [&f.old, new] {
        assert_eq!(
            fs::read_to_string(at.join("logs/session.log")).unwrap(),
            "goes on"
        );
        assert_eq!(
            fs::read_to_string(at.join("logs/installer.log")).unwrap(),
            "too"
        );
        assert!(at.join("profiles.json").is_file() && at.join("bin").join(binary(&NEW)).is_file());
    }
    assert!(!pending(&f.home), "nothing is left to move");
}

#[test]
fn the_folder_goes_back_to_the_old_name_alone() {
    let f = folder();
    move_folder(&f.old, f.home.root()).unwrap();
    return_folder(f.home.root(), &f.old).unwrap();
    assert!(is_real_dir(&f.old) && f.old.join("profiles.json").is_file());
    assert!(fs::symlink_metadata(f.home.root()).is_err());
    assert!(pending(&f.home));
}

#[test]
fn removing_the_folder_leaves_neither_name() {
    let f = folder();
    move_folder(&f.old, f.home.root()).unwrap();
    remove_folder(&f.home).unwrap();
    for at in [f.old.as_path(), f.home.root()] {
        assert!(fs::symlink_metadata(at).is_err(), "{}", at.display());
    }
}

#[test]
fn a_machine_that_moved_with_the_batch_files_of_the_node_version_is_not_done() {
    let f = folder();
    move_folder(&f.old, f.home.root()).unwrap();
    assert!(!pending(&f.home));
    let batch = f.home.root().join("bin/claude-vscode-wrapper.cmd");
    fs::write(&batch, "node.exe zclaude.js").unwrap();
    assert!(pending(&f.home));
    crate::former::node::remove_shims(&f.home);
    assert!(!batch.exists() && !pending(&f.home));
}
