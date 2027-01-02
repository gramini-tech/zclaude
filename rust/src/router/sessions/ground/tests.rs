use std::fs;

use serde_json::Value;

use super::*;
use crate::router::sessions::projects::git;
use crate::router::sessions::projects::tests::git_in;
use crate::session::event::Opened;
use crate::session::log::Writer;

/// A person's folder, with cdeck's own beside it.
struct Desk {
    dir: tempfile::TempDir,
    home: Home,
    env: Env,
}

impl Desk {
    fn new() -> Self {
        Self::with(|_| Vec::new())
    }

    fn with(more: impl FnOnce(&Path) -> Vec<(&'static str, String)>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let person = dir.path().join("person");
        fs::create_dir_all(&person).unwrap();
        let mut vars = vec![("HOME", person.to_string_lossy().into_owned())];
        vars.push(("PATH", std::env::var("PATH").unwrap()));
        vars.extend(more(dir.path()));
        Self {
            home: Home::at(dir.path().join("state")),
            env: Env::from_pairs(vars.iter().map(|(name, is)| (*name, is.as_str()))),
            dir,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join("person").join(name)
    }

    fn holds(&self, name: &str, text: &str) {
        let at = self.at(name);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, text).unwrap();
    }

    fn ready(&self, ground: Ground) -> Result<Ready, ApiError> {
        let maker = Maker {
            home: &self.home,
            env: &self.env,
        };
        maker.ready(ground, &"0a1b2c3d4e".into())
    }

    fn lay(&self, folder: &str, fresh: bool) -> Result<Ready, ApiError> {
        self.ready(Ground::Folder {
            folder: folder.into(),
            fresh,
            repository: None,
        })
    }

    fn is(&self, folder: &str) -> (Is, String) {
        let (_, place) = Place::of(&self.env, Path::new(folder));
        (place.is, place.why.unwrap_or_default())
    }

    fn tracked(&self, name: &str) -> Vec<String> {
        let files = git(&self.at(name), &["ls-files"]).unwrap_or_default();
        files.lines().map(ToOwned::to_owned).collect()
    }
}

#[test]
fn a_session_without_a_project_gets_a_folder_of_its_own_under_git() {
    let desk = Desk::new();
    let called = Some("Plan the trip to the coast".to_owned());
    let ready = desk.ready(Ground::None { called }).unwrap();
    assert_eq!(ready.cwd, desk.at("cdeck/plan-the-trip-to-the-0a1b2c3d"));
    let first = git(&ready.cwd, &["log", "--format=%s"]);
    assert_eq!(first.as_deref(), Some(FIRST));
    let told = format!("Made {} and put it under git", ready.cwd.display());
    assert_eq!(ready.laid.did, [told]);
    let again = desk.ready(Ground::at(&ready.cwd)).unwrap();
    assert_eq!(again.laid.told(), None, "nothing was left to do");
}

#[test]
fn a_folder_is_checked_in_without_keys_large_files_and_what_tools_make() {
    let desk = Desk::new();
    desk.holds("work/tides/a.txt", "x");
    desk.holds("work/tides/b c.txt", "y");
    desk.holds("work/tides/.gitignore", "out/");
    desk.holds("work/tides/out/made.txt", "z");
    desk.holds("work/tides/.env", "PORT=1");
    desk.holds("work/tides/.env.example", "PORT=");
    let key = format!("key = \"AKIA{}\"", "A".repeat(16));
    desk.holds("work/tides/src/[old] set.txt", &key);
    desk.holds("work/tides/web/node_modules/one/index.js", "1");
    desk.holds("work/tides/target/CACHEDIR.TAG", "");
    desk.holds("work/tides/lib/inner.txt", "");
    git_in(&desk.at("work/tides/lib"), &["init", "--quiet"]);
    let large = fs::File::create(desk.at("work/tides/film.bin")).unwrap();
    large.set_len(60 << 20).unwrap();

    let (_, place) = Place::of(&desk.env, Path::new("~/work/tides"));
    assert_eq!((place.is, place.files), (Is::Folder, Some(4)));
    let out: Vec<(&str, &str)> = place.out.iter().map(|o| (&*o.path, &*o.why)).collect();
    assert_eq!(out[1].0, "film.bin");
    assert_eq!(
        [out[0], out[2], out[3], out[4], out[5]],
        [
            (".env", "looks like a secret"),
            ("lib/", "is a repository of its own"),
            ("src/[old] set.txt", "holds a key"),
            ("target/", "is made anew by its tools"),
            ("web/node_modules/", "is made anew by its tools"),
        ]
    );
    let ready = desk.lay("~/work/tides", false).unwrap();
    let files = [".env.example", ".gitignore", "a.txt", "b c.txt"];
    assert_eq!(desk.tracked("work/tides"), files);
    assert!(
        ready.laid.did[0].ends_with("checked in 4 files"),
        "{:?}",
        ready.laid
    );
    assert_eq!(ready.laid.did.len(), 1 + out.len());
    let left = git(&ready.cwd, &["status", "--porcelain"]);
    assert_eq!(left, None, "all of it is checked in or left out");
}

#[test]
fn nobody_works_in_a_folder_of_the_system_or_one_that_holds_keys() {
    let desk = Desk::new();
    desk.holds("note.txt", "x");
    desk.holds("shop/web/a.txt", "x");
    git_in(&desk.at("shop"), &["init", "--quiet"]);
    let person = desk.at("");
    let person = person.to_str().unwrap();
    for (folder, why) in [
        ("code/tides", "whole path"),
        ("~/code/../.ssh/x", "without `..`"),
        ("~/.ssh/x", "holds keys"),
        ("~/note.txt", "is a file"),
        ("~/shop/web", "in the repository"),
        ("~/shop/new/one", "in the repository"),
        ("~", "whole home folder"),
        (person, "whole home folder"),
        #[cfg(unix)]
        ("/", "whole home folder"),
        #[cfg(unix)]
        ("/etc/tides", "belongs to the system"),
    ] {
        let (is, told) = desk.is(folder);
        assert_eq!(is, Is::Shut, "{folder}");
        assert!(told.contains(why), "{folder}: {told}");
        assert!(desk.lay(folder, false).is_err(), "{folder}");
    }
    assert_eq!(desk.is("~/shop").0, Is::Git);
    assert_eq!(desk.is("~/code/tides").0, Is::Free);
    assert!(!desk.at("shop/new").exists() && !desk.at(".ssh").exists());
}

#[cfg(unix)]
#[test]
fn a_link_does_not_lead_past_what_is_shut() {
    let desk = Desk::new();
    fs::create_dir_all(desk.at(".ssh")).unwrap();
    std::os::unix::fs::symlink(desk.at(".ssh"), desk.at("plain")).unwrap();
    assert_eq!(desk.is("~/plain/x").0, Is::Shut);
}

#[test]
fn a_home_folder_under_git_holds_up_nobody_below_it() {
    let desk = Desk::new();
    git_in(&desk.at(""), &["init", "--quiet"]);
    desk.lay("~/code/tides", true).unwrap();
    assert!(desk.at("code/tides/.git").is_dir());
}

#[test]
fn a_new_project_is_refused_where_something_is() {
    let desk = Desk::new();
    desk.holds("code/tides/a.txt", "x");
    let refused = desk.lay("~/code/tides", true).err().unwrap();
    assert!(refused.message.contains("something in"), "{refused:?}");
    assert!(!desk.at("code/tides/.git").exists());
    fs::create_dir_all(desk.at("code/empty")).unwrap();
    desk.lay("~/code/empty", true).unwrap();
}

#[cfg(unix)]
#[test]
fn a_folder_that_git_does_not_take_stays_as_it_was() {
    use std::os::unix::fs::PermissionsExt as _;
    let desk = Desk::new();
    desk.holds("tides/.gitignore", "out/");
    desk.holds("tides/.env", "PORT=1");
    desk.holds("tides/shut.txt", "x");
    let shut = desk.at("tides/shut.txt");
    fs::set_permissions(&shut, fs::Permissions::from_mode(0o0)).unwrap();
    let refused = desk.lay("~/tides", false).err().unwrap();
    assert!(refused.message.contains("shut.txt"), "{refused:?}");
    assert!(!desk.at("tides/.git").exists());
    let lists = fs::read_to_string(desk.at("tides/.gitignore")).unwrap();
    assert_eq!(lists, "out/");
}

/// A `gh` that writes down how it was called, and ends with `code`.
#[cfg(unix)]
fn with_gh(code: u8) -> Desk {
    use std::os::unix::fs::PermissionsExt as _;
    Desk::with(|dir| {
        let gh = dir.join("bin/gh");
        fs::create_dir_all(gh.parent().unwrap()).unwrap();
        let called = dir.join("called");
        let called = called.display();
        let text =
            format!("#!/bin/sh\necho \"$*\" > '{called}'\necho 'no such owner' >&2\nexit {code}\n");
        fs::write(&gh, text).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var("PATH").unwrap();
        vec![("PATH", format!("{}:{path}", dir.join("bin").display()))]
    })
}

#[cfg(unix)]
#[test]
fn a_repository_is_made_as_it_was_asked_for_and_the_work_goes_on_without_it() {
    let asks = |desk: &Desk, name: &str, open| {
        let ground = Ground::Folder {
            folder: "~/code/tides".into(),
            fresh: false,
            repository: Some(Repository {
                owner: "den".into(),
                name: name.into(),
                open,
            }),
        };
        let laid = desk.ready(ground).unwrap().laid;
        let called = fs::read_to_string(desk.dir.path().join("called"));
        (laid, called.unwrap_or_default())
    };
    let desk = with_gh(0);
    let (laid, called) = asks(&desk, "tides", false);
    let call = "repo create den/tides --private --source=. --push";
    assert_eq!(called.trim(), call);
    assert_eq!(
        laid.did[1],
        "Made github.com/den/tides, private, and pushed to it"
    );
    assert_eq!(laid.failed, None);

    let desk = with_gh(1);
    let (laid, called) = asks(&desk, "tides", true);
    assert!(called.contains("--public"), "{called}");
    let failed = laid.failed.unwrap();
    assert!(failed.why.contains("no such owner"), "{failed:?}");
    assert_eq!(failed.again, Some(format!("gh {}", called.trim())));
    assert!(desk.at("code/tides/.git").is_dir(), "the project stands");

    let desk = with_gh(0);
    let (laid, called) = asks(&desk, "--web", false);
    assert!(laid.failed.is_some() && called.is_empty(), "{laid:?}");
}

#[test]
fn an_empty_folder_goes_with_the_last_session_that_worked_there() {
    let desk = Desk::new();
    let own = desk.ready(Ground::None { called: None }).unwrap().cwd;
    let kept = desk.lay("~/code/tides", true).unwrap().cwd;
    let opens = |id: &str| {
        let opened: Opened = serde_json::from_value(json!({
            "format": 1, "version": "1", "id": id, "root": id, "machine": "here",
            "cwd": own, "harness": "native",
        }))
        .unwrap();
        Writer::open(&desk.home, opened).unwrap()
    };
    let leaves = || leave(&desk.home, &desk.env, [own.clone(), kept.clone()]);
    let other = opens("other");
    leaves();
    assert!(own.exists(), "another one works there");
    let dir = other.dir().to_owned();
    drop(other);
    fs::remove_dir_all(dir).unwrap();
    fs::write(own.join("plan.md"), "x").unwrap();
    leaves();
    assert!(own.exists(), "something lies there");
    fs::remove_file(own.join("plan.md")).unwrap();
    git_in(&own, &["commit", "--quiet", "--allow-empty", "-m", "two"]);
    leaves();
    assert!(own.exists(), "its past holds something");
    git_in(&own, &["reset", "--quiet", "--hard", "HEAD~1"]);
    leaves();
    assert!(!own.exists() && kept.exists());
}

#[test]
fn a_git_that_knows_nobody_signs_with_the_person_and_the_machine() {
    let desk = Desk::with(|_| vec![("USER", "den".to_owned())]);
    let maker = Maker {
        home: &desk.home,
        env: &desk.env,
    };
    let who = maker.identity();
    assert_eq!(who[0], ("GIT_AUTHOR_NAME".to_owned(), "den".to_owned()));
    assert_eq!(who[1].1, format!("den@{}", hostname()));
    assert_eq!(who.len(), 4);
}

#[test]
fn what_a_folder_is_reads_as_the_page_reads_it() {
    let desk = Desk::new();
    let told = |folder: &str| -> Value { json!(Place::of(&desk.env, Path::new(folder)).1) };
    assert_eq!(told("~/code/tides"), json!({"is": "free"}));
    desk.holds("notes/a.txt", "x");
    assert_eq!(told("~/notes"), json!({"is": "folder", "files": 1}));
    assert_eq!(told("~/.ssh")["is"], "shut");
}
