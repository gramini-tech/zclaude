//! Each gate with its planted breach beside its lawful twin.

use std::path::Path;
use std::process::Command;

use super::super::testkit::Log;
use super::*;
use crate::native::boot::testkit::scratch;
use crate::session::block::Block;
use crate::session::event::RunEnd;
use crate::session::ids::PileId;

fn rule(held: Option<Held>) -> Option<(&'static str, bool)> {
    held.map(|h| (h.rule, h.may_ask))
}

#[test]
fn whether_it_is_production_is_kept_and_what_was_assumed_gives_way() {
    let at = scratch("");
    let places = &at.places;
    assert_eq!(production(places), None);
    assume_no_production(places).unwrap();
    assert_eq!(production(places), Some(false));
    assert!(
        !places.root.join(".cdeck").exists(),
        "nothing of it is in the project"
    );
    at.work(
        ".cdeck/project.toml",
        "commit = true\n[x]\nproduction = false\n",
    );
    assert_eq!(
        project::read(&places.own(), PRODUCTION),
        None,
        "that one is another table's"
    );
    let answer = |word: &str| json!({ PRODUCTION: word });
    keep_production(places, &answer("yes")).unwrap();
    assert_eq!(production(places), Some(true));
    keep_production(places, &answer("no")).unwrap();
    assert_eq!(production(places), Some(false));
    let text = std::fs::read_to_string(places.own().join("project.toml")).unwrap();
    assert_eq!(
        text,
        "production = false\ncommit = true\n[x]\nproduction = false\n"
    );
    let ask = is_it_production(&"s".into());
    let recommended = ask.recommended.clone().unwrap();
    assert_eq!(ask.check(&recommended), Ok(()));
    assert_eq!(recommended, answer("no"));
}

fn git_in(at: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(at)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A project with a bare remote, and the states its work can be in.
pub(super) struct Repository {
    pub log: Log,
}

impl Repository {
    pub fn git(&self, args: &[&str]) {
        git_in(&self.log.cwd, args);
    }

    pub fn write(&self, path: &str, text: &str) {
        let at = self.log.cwd.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }

    fn commit(&self, path: &str) {
        self.write(path, "y = 1\n");
        self.git(&["add", "."]);
        self.git(&["commit", "-qm", path]);
    }

    /// Back to what is pushed, and from there into `state`.
    pub fn put(&self, state: &str) {
        self.git(&["reset", "-q", "--hard", "origin/main"]);
        self.git(&["clean", "-qfd"]);
        match state {
            "dirty" => self.write("src/a.py", "x = 2\n"),
            "scratch only" => self.write("tmp/notes.md", "a draft\n"),
            "ahead" => self.commit("src/b.py"),
            "web" => self.commit("src/(web)/p.py"),
            _ => {}
        }
    }
}

pub(super) fn repository() -> Repository {
    let repo = Repository { log: Log::new() };
    let remote = repo.log.dir.path().join("remote.git");
    std::fs::create_dir_all(&remote).unwrap();
    git_in(&remote, &["init", "-q", "--bare", "-b", "main"]);
    repo.git(&["init", "-q", "-b", "main"]);
    repo.write("src/a.py", "x = 1\n");
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "seed"]);
    repo.git(&["remote", "add", "origin", &remote.to_string_lossy()]);
    repo.git(&["push", "-qu", "origin", "main"]);
    repo
}

#[test]
fn a_pushed_migration_is_frozen_and_a_new_one_is_not() {
    let log = Log::new();
    let remote = log.dir.path().join("remote.git");
    std::fs::create_dir_all(&remote).unwrap();
    git_in(&remote, &["init", "--bare", "-b", "main"]);
    let root = &log.cwd;
    git_in(root, &["init", "-b", "main"]);
    let write = |path: &str| {
        std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        std::fs::write(root.join(path), "select 1;").unwrap();
    };
    write("db/migrations/1.sql");
    write("db/query.sql");
    git_in(root, &["add", "."]);
    git_in(root, &["commit", "-m", "one"]);
    let first = root.join("db/migrations/1.sql");
    assert_eq!(frozen(root, &first), None, "nothing is pushed yet");
    git_in(
        root,
        &["remote", "add", "origin", &remote.to_string_lossy()],
    );
    git_in(root, &["push", "-u", "origin", "main"]);
    assert_eq!(rule(frozen(root, &first)), Some(("03.9", false)));
    write("db/migrations/2.sql");
    git_in(root, &["add", "."]);
    git_in(root, &["commit", "-m", "two"]);
    assert_eq!(frozen(root, &root.join("db/migrations/2.sql")), None);
    assert_eq!(frozen(root, &root.join("db/migrations/3.sql")), None);
    assert_eq!(frozen(root, &root.join("db/query.sql")), None);
}

#[test]
fn a_file_that_others_name_or_that_is_marked_is_not_deleted_unasked() {
    let mut log = Log::new();
    std::fs::write(log.cwd.join("ingest.py"), "# stage\n").unwrap();
    std::fs::write(log.cwd.join("kept.py"), "# critical: do-not-delete\n").unwrap();
    std::fs::write(log.cwd.join("lonely.py"), "x = 1\n").unwrap();
    std::fs::write(log.cwd.join("app.py"), "import ingest\n").unwrap();
    std::fs::write(log.cwd.join("main.py"), "# mentions lonely days\n").unwrap();
    let ask =
        |log: &Log, file: &str| deletion(&log.work(), &log.cwd, &log.cwd.join(file)).map(|h| h.why);
    assert!(ask(&log, "ingest.py").unwrap().contains("app.py:1"));
    assert!(ask(&log, "kept.py").unwrap().contains("critical"));
    assert_eq!(
        ask(&log, "lonely.py"),
        None,
        "a word in a sentence is no use of it"
    );
    assert_eq!(ask(&log, "not-there.py"), None);
    // What a build wrote about a file is no use of it, also where git does not leave it out.
    std::fs::create_dir(log.cwd.join("out")).unwrap();
    std::fs::write(log.cwd.join("out/deps.d"), "all: lonely.py\n").unwrap();
    assert!(ask(&log, "lonely.py").unwrap().contains("out/deps.d"));
    std::fs::write(log.cwd.join("out/CACHEDIR.TAG"), "").unwrap();
    assert_eq!(ask(&log, "lonely.py"), None);
    // A cache that a tool writes again may go, though a document names it; a setting may not.
    for (file, is_asked) in [("tsconfig.tsbuildinfo", false), ("tsconfig.json", true)] {
        std::fs::write(log.cwd.join(file), "{}\n").unwrap();
        std::fs::write(log.cwd.join("lint.md"), format!("Uses `{file}`.\n")).unwrap();
        assert_eq!(ask(&log, file).is_some(), is_asked, "{file}");
    }
    // A plan is the record of what people decided, also one that this session wrote.
    std::fs::create_dir(log.cwd.join("plans")).unwrap();
    std::fs::write(log.cwd.join("plans/0001-dates.md"), "# Dates\n").unwrap();
    log.edit("plans/0001-dates.md", None, "# Dates\n");
    for gone in ["plans/0001-dates.md", "plans"] {
        assert!(ask(&log, gone).unwrap().contains("stays"), "{gone}");
    }
    let by_command = Act::run("cd . && rm -f ingest.py", None);
    let held = gate(&log.work(), &log.cwd, &by_command);
    assert_eq!(rule(held), Some(("02.4", true)));
    let lawful = Act::run("rm lonely.py", None);
    assert_eq!(gate(&log.work(), &log.cwd, &lawful), None);
    log.edit("ingest.py", None, "# stage\n");
    assert_eq!(ask(&log, "ingest.py"), None, "this session made it");
}

#[test]
fn what_a_running_job_may_read_is_not_edited_under_it() {
    let mut log = Log::new();
    let background = |log: &mut Log, command: &str, pile: &str| {
        let id = log.asked("shell", json!({ "run": command, "background": true }));
        log.push(Body::Ran {
            call: id,
            how: RunEnd::Ok,
            shown: vec![Block::Output {
                pile: PileId(pile.into()),
                from: 0,
                len: 0,
                exit: None,
            }],
            full: None,
            touched: vec![],
        });
    };
    let held = |log: &Log, path: &str| under_check(&log.work(), &log.cwd.join(path));
    background(&mut log, "npm run dev", "1");
    assert_eq!(
        held(&log, "src/a.rs"),
        None,
        "a server is meant to see the change"
    );
    background(&mut log, "cargo build", "2");
    let why = held(&log, "src/a.rs").unwrap().why;
    assert!(
        why.contains("`cargo build` still runs and may read src/a.rs"),
        "{why}"
    );
    assert_eq!(held(&log, "tmp/notes.md"), None);
    log.push(Body::Told {
        key: crate::native::facts::job(&PileId("2".into())),
        value: json!(true),
        text: String::new(),
        quoted: None,
    });
    assert_eq!(held(&log, "src/a.rs"), None, "it has ended");
}

#[test]
fn the_eleventh_child_for_one_thing_needs_a_word_of_the_persons() {
    let mut log = Log::new();
    let act = Act::harmless("Agent", json!({}));
    let start = |log: &mut Log, how: RunEnd| {
        let call = log.asked("task", json!({ "start": { "outcome": "x" } }));
        log.ran(&call, how, "", vec![]);
    };
    let judged = |log: &Log| rule(gate(&log.work(), &log.cwd, &act));
    log.said("do it");
    for _ in 0..10 {
        assert_eq!(judged(&log), None);
        start(&mut log, RunEnd::Ok);
        start(&mut log, RunEnd::Failed { exit: None });
    }
    assert_eq!(judged(&log), Some(("06.3", true)));
    log.said("go on");
    assert_eq!(judged(&log), None);
}

#[test]
fn gits_writing_words_are_told_from_those_that_show() {
    let at = scratch("");
    let root = &at.places.root;
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let held = |run: &str| children::git_is_the_parents(root, &root.join("sub"), run).is_some();
    for run in [
        "git commit -m x",
        "make && git -c a=b --no-pager add .",
        "cd .. && git stash",
        "cd /tmp && git -C ROOT reset --hard",
        "git tag v1",
        "echo $(git checkout x)",
    ] {
        assert!(held(&run.replace("ROOT", &root.to_string_lossy())), "{run}");
    }
    for run in [
        "git status && git diff && git log",
        "git stash list; git tag; git tag -l 'v*'; git worktree list",
        "cd /tmp/x && git init . && git commit -m x",
        "git -C /tmp/x commit",
        "echo git commit",
        "git",
    ] {
        assert!(!held(run), "{run}");
    }
}

#[test]
fn each_guard_of_every_project_is_asked_at_the_gate() {
    let mut log = Log::new();
    log.said("Ship it.");
    for (path, text) in [
        ("target/.rustc_info.json", "{}"),
        ("tmp/inventions/.confidential-terms", "widgetron\n"),
    ] {
        std::fs::create_dir_all(log.cwd.join(path).parent().unwrap()).unwrap();
        std::fs::write(log.cwd.join(path), text).unwrap();
    }
    let lift = Act {
        input: json!({ "content": "allow_branches = true" }),
        ..Act::write(&log.cwd.join(".cdeck/guard.toml").to_string_lossy())
    };
    for (act, expected) in [
        (Act::run("git push -f", None), "05.9"),
        (Act::run("gcloud builds submit", None), "cloud-build"),
        (Act::run("CARGO_TARGET_DIR=t2 cargo doc", None), "07.4"),
        (Act::run("git add -f tmp/inventions/a.md", None), "11.22"),
        (
            Act::harmless("WebSearch", json!({ "query": "widgetron" })),
            "11.22",
        ),
        (
            Act::other("mcp__a__search", json!({ "q": "widgetron" })),
            "11.22",
        ),
        (lift, "05.24"),
    ] {
        let held = gate(&log.work(), &log.cwd, &act).map(|held| held.rule);
        assert_eq!(held, Some(expected), "{}", act.input);
    }
}

#[test]
fn what_may_never_happen_is_held_without_any_opinion() {
    let log = Log::new();
    let work = log.work();
    let run = |command: &str| {
        let input = json!({ "command": command });
        let kind = Kind::Run {
            command: command.to_owned(),
            outside: None,
        };
        let act = Act {
            tool: "Bash".to_owned(),
            input,
            kind,
            part: 0,
            is_later: false,
            is_unasked: false,
            can_be_handed: false,
        };
        rule(never(&work, &log.cwd, &act))
    };
    assert_eq!(run("git push -f"), Some(("05.9", false)));
    assert_eq!(run("git push"), None);
    assert_eq!(run("git commit -m 'It works \u{2014} at last'"), None);
}
