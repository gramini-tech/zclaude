use super::*;
use crate::native::opinion::testkit::Log;
use crate::session::list::ListChange;

const DIRTY: &str = "def f():\n    # Added to fix the bug\n    return 1\n";
const CLEAN: &str = "def f():\n    return 1\n";
/// What may have its reason: one text in two places.
const DOUBTED: &str = "def f():\n    raise E('there is no such file here')\n\n\ndef g():\n    raise E('there is no such file here')\n";

/// A session in a repository in which it has written `a.py`.
fn session(text: &str) -> Log {
    let mut log = Log::new();
    let run = |args: &[&str]| {
        let mut git = std::process::Command::new("git");
        assert!(
            git.arg("-C")
                .arg(&log.cwd)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    run(&["init", "-q"]);
    run(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "-q",
        "--allow-empty",
        "--no-verify",
        "-m",
        "first",
    ]);
    log.said("Write f and g in a.py");
    std::fs::write(log.cwd.join("a.py"), text).unwrap();
    log.edit("a.py", None, text);
    log
}

fn rule(log: &Log, command: &str) -> Option<&'static str> {
    at_commit(&log.work(), command).map(|(rule, _)| rule)
}

#[test]
fn a_commit_waits_until_the_sessions_own_change_is_clean() {
    let commit = "git add -A && git commit -m 'Write f'";
    let log = session(DIRTY);
    assert_eq!(rule(&log, commit), Some("02.34"));
    assert_eq!(rule(&log, "git status"), None);
    assert_eq!(rule(&session(CLEAN), commit), None);
    // What somebody else left in the tree is not this session's to mend.
    std::fs::write(log.cwd.join("a.py"), CLEAN).unwrap();
    std::fs::write(log.cwd.join("b.py"), DIRTY).unwrap();
    assert_eq!(rule(&log, commit), None);
}

#[test]
fn the_message_of_a_commit_is_read_in_each_way_it_can_be_given() {
    let log = session(CLEAN);
    std::fs::write(log.cwd.join("m.txt"), "Write f \u{2014} at last\n").unwrap();
    for command in [
        "git commit -m \"Write f \u{2014} at last\"",
        "git commit -F m.txt",
        "git commit -F - <<'E'\nWrite f\n\nCertainly! It works.\nE",
    ] {
        assert!(rule(&log, command).is_some(), "{command}");
    }
    assert_eq!(rule(&log, "git commit -m 'Write f, at last'"), None);
}

#[test]
fn what_may_have_a_reason_holds_once_and_then_stands_on_the_list() {
    let mut log = session(DOUBTED);
    let (_, why) = at_commit(&log.work(), "git commit -am x").unwrap();
    assert!(why.contains("2 places"), "{why}");
    assert_eq!(left(&log.work()), None, "nobody told it of that yet");
    let told = at_the_end(&log.work());
    assert_eq!(told.len(), 1);
    log.push(told[0].told());
    assert_eq!(rule(&log, "git commit -am x"), None);
    assert_eq!(at_the_end(&log.work()).len(), 0);
    let kept = left(&log.work()).unwrap();
    assert!(kept.text.contains("a.py:2"), "{kept:?}");
    log.push(Body::listed("i1", ListChange::Add(kept)));
    assert_eq!(left(&log.work()), None, "listed once");
}

#[test]
fn a_commit_that_was_held_for_a_doubt_goes_through_when_it_is_made_again() {
    let mut log = session(DOUBTED);
    let commit = "git commit -am x";
    let (_, why) = at_commit(&log.work(), commit).unwrap();
    let call = log.asked("shell", serde_json::json!({ "run": commit }));
    log.ran(&call, RunEnd::Denied(why), "", vec![]);
    assert_eq!(rule(&log, commit), None);
}

#[test]
fn a_turns_end_reads_what_the_turn_did_and_no_drafts() {
    let mut log = session(CLEAN);
    log.edit("tmp/x.py", None, DIRTY);
    assert_eq!(at_the_end(&log.work()).len(), 0);
    log.edit("b.py", None, DIRTY);
    let notes = at_the_end(&log.work());
    assert_eq!(notes.iter().map(|n| n.rule).collect::<Vec<_>>(), ["02.34"]);
    log.ended();
    log.said("Go on");
    assert_eq!(at_the_end(&log.work()).len(), 0);
}

#[test]
fn a_name_is_called_unused_only_where_git_could_look_for_it() {
    let mut log = session(CLEAN);
    let text = "def helper_of_b():\n    return 1\n";
    log.edit("b.py", None, text);
    std::fs::write(log.cwd.join("b.py"), text).unwrap();
    let told = |log: &Log| {
        at_the_end(&log.work())
            .iter()
            .map(|n| n.rule)
            .collect::<Vec<_>>()
    };
    assert_eq!(told(&log), ["02.35"]);
    // From a folder below, what stands beside it counts too.
    let below = log.cwd.join("below");
    std::fs::create_dir(&below).unwrap();
    let names = BTreeSet::from(["helper_of_b", "of_nobody"]);
    let uses = Of::Now.uses(&below, &names);
    assert_eq!(uses, BTreeMap::from([("helper_of_b".to_owned(), 1)]));
    std::fs::remove_dir_all(log.cwd.join(".git")).unwrap();
    assert_eq!(told(&log), [""; 0], "no repository, so nobody knows");
}
