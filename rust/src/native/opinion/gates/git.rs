//! What git may not do unasked: a new branch, a force push, and throwing away work that exists
//! nowhere else.

use std::path::Path;

use super::flags::{git, has_long, has_short};
use super::line::Run;
use super::{Held, Work, ask_git, is_true, settings};
use crate::native::opinion::{asked, is_scratch};
use crate::native::tools::resolve;

/// What `git branch` is given when it makes no branch.
const BRANCH_ONLY_READS: [&str; 19] = [
    "-d",
    "-D",
    "--delete",
    "-v",
    "-vv",
    "-a",
    "-r",
    "--list",
    "--show-current",
    "--contains",
    "--no-contains",
    "--merged",
    "--no-merged",
    "--points-at",
    "-m",
    "-M",
    "--move",
    "-u",
    "--set-upstream-to",
];

pub(super) fn held(work: &Work<'_>, root: &Path, runs: &[Run]) -> Option<Held> {
    let settings = settings(root, "guard.toml");
    let allows = |name: &str| is_true(&settings, name);
    let mut typed = runs.iter().filter(|run| run.script.is_none());
    typed.find_map(|run| {
        if let Some((verb, args, at)) = git(run) {
            let may_branch = || allows("allow_branches") || asked::wants_branch(work);
            if makes_branch(verb, args) && !may_branch() {
                return Some(new_branch());
            }
            if forces(verb, args) {
                return Some(force_push());
            }
            let kept = allows("allow_unpushed_destroy") || run.is_remote;
            (!kept && destroys(verb, args)).then(|| lost(&format!("git {verb}"), &at))?
        } else {
            let kept = allows("allow_unpushed_destroy") || run.is_remote;
            (!kept && removes_tracked(run)).then(|| lost("rm -r", &run.at))?
        }
    })
}

/// 05.1.
fn new_branch() -> Held {
    Held::no(
        "05.1",
        "a branch or worktree is made only when the person asks for one in their own words: work on the branch that is checked out, and suggest one if it is warranted".to_owned(),
    )
}

/// 05.9.
fn force_push() -> Held {
    Held::no(
        "05.9",
        "a force push rewrites the copy that all other work is recovered from: push what is new on top of it, and tell the person if the remote has to change".to_owned(),
    )
}

/// 05.8, where the work in the repository at `at` could not be had again.
fn lost(what: &str, at: &Path) -> Option<Held> {
    let why = unrecoverable(at)?;
    Some(Held::no(
        "05.8",
        format!("`{what}` can destroy work and {why}: commit and push first, then send it again"),
    ))
}

/// Why work there would be lost for good.
fn unrecoverable(at: &Path) -> Option<String> {
    let status = ask_git(at, &["status", "--porcelain"])?;
    let changed = status.lines().filter_map(|line| line.get(3..));
    let dirty: Vec<&str> = changed.filter(|path| !is_scratch(path)).collect();
    if !dirty.is_empty() {
        let first: Vec<&str> = dirty.iter().take(3).copied().collect();
        let count = dirty.len();
        return Some(format!(
            "{count} paths are uncommitted ({})",
            first.join(", ")
        ));
    }
    // A repository that has no other copy to push to is safe once it is committed.
    if ask_git(at, &["remote"])?.trim().is_empty() {
        return None;
    }
    match ask_git(at, &["rev-list", "--count", "@{upstream}..HEAD"]) {
        None => Some("the branch has no upstream, so nothing of it is pushed".to_owned()),
        Some(ahead) if ahead.trim() == "0" => None,
        Some(ahead) => Some(format!("{} commits are not pushed", ahead.trim())),
    }
}

fn makes_branch(verb: &str, args: &[String]) -> bool {
    let first = args.first().map(String::as_str);
    match verb {
        "checkout" => {
            has_short(args, 'b')
                || has_short(args, 'B')
                || has_short(args, 't')
                || has_long(args, &["--orphan", "--track"])
        }
        "switch" => {
            has_short(args, 'c')
                || has_short(args, 'C')
                || has_long(args, &["--create", "--force-create", "--orphan"])
        }
        "worktree" => first == Some("add"),
        "stash" => first == Some("branch"),
        "branch" => !has_long(args, &BRANCH_ONLY_READS) && args.iter().any(|a| !a.starts_with('-')),
        _ => false,
    }
}

fn forces(verb: &str, args: &[String]) -> bool {
    verb == "push"
        && (has_short(args, 'f')
            || has_long(args, &["--force", "--force-with-lease", "--mirror"])
            || args.iter().any(|a| a.starts_with('+')))
}

fn destroys(verb: &str, args: &[String]) -> bool {
    let has = |name: &str| args.iter().any(|a| a == name);
    let force = has_short(args, 'f') || has("--force");
    match verb {
        "reset" => has("--hard"),
        "checkout" => force || has("--") || has("."),
        "switch" => force || has("--discard-changes"),
        "restore" => restores_files(args),
        "clean" => force && !has_short(args, 'n') && !has("--dry-run"),
        "stash" => matches!(args.first().map(String::as_str), Some("drop" | "clear")),
        "branch" => deletes_unmerged(args, force),
        _ => false,
    }
}

/// Whether `git restore` writes over files, not only over what is staged.
fn restores_files(args: &[String]) -> bool {
    let only_index = has_long(args, &["--staged"]) || has_short(args, 'S');
    !only_index || has_long(args, &["--worktree"]) || has_short(args, 'W')
}

fn deletes_unmerged(args: &[String], force: bool) -> bool {
    has_short(args, 'D') || (force && (has_long(args, &["--delete"]) || has_short(args, 'd')))
}

/// `rm -r` of something that git tracks.
fn removes_tracked(run: &Run) -> bool {
    let args = run.args();
    let whole = has_short(args, 'r') || has_short(args, 'R') || has_long(args, &["--recursive"]);
    let mut named = args.iter().filter(|a| !a.starts_with('-'));
    run.program() == "rm"
        && whole
        && named.any(|name| {
            let path = resolve(&run.at, name);
            let path = path.to_string_lossy();
            ask_git(&run.at, &["ls-files", "--", &path]).is_some_and(|out| !out.is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::super::super::testkit::Log;
    use super::super::line::read;
    use super::super::tests::repository;
    use super::*;

    fn rule(log: &Log, command: &str) -> Option<&'static str> {
        let work = log.work();
        held(&work, &log.cwd, &read(&log.cwd, command)).map(|held| held.rule)
    }

    #[test]
    fn work_is_destroyed_only_when_it_exists_elsewhere_too() {
        let repo = repository();
        let log = &repo.log;
        for (command, state, expected) in [
            ("git reset --hard HEAD~1", "pushed", None),
            ("git reset --hard HEAD~1", "dirty", Some("05.8")),
            ("git checkout -- src/a.py", "dirty", Some("05.8")),
            ("git checkout .", "dirty", Some("05.8")),
            ("git restore src/a.py", "dirty", Some("05.8")),
            ("git restore --staged src/a.py", "dirty", None),
            ("git clean -fd", "ahead", Some("05.8")),
            ("git clean -nfd", "ahead", None),
            ("git stash drop", "ahead", Some("05.8")),
            ("git branch -D old", "ahead", Some("05.8")),
            ("rm -rf src", "ahead", Some("05.8")),
            ("rm -rf src", "pushed", None),
            ("rm -rf build node_modules", "dirty", None),
            ("rm -rf \"src/(web)\"", "web", Some("05.8")),
            ("cd src && rm -r ../src", "dirty", Some("05.8")),
            ("bash -c 'git reset --hard'", "dirty", Some("05.8")),
            ("ssh host 'git reset --hard'", "dirty", None),
            (
                "git branch -D old && git branch --show-current",
                "pushed",
                None,
            ),
            ("git reset --hard", "scratch only", None),
        ] {
            repo.put(state);
            assert_eq!(rule(log, command), expected, "{command} ({state})");
        }
        repo.put("dirty");
        repo.write(".cdeck/guard.toml", "allow_unpushed_destroy = true\n");
        assert_eq!(rule(log, "git reset --hard"), None);
    }

    #[test]
    fn a_repository_without_a_remote_is_safe_once_committed() {
        let repo = repository();
        repo.git(&["remote", "remove", "origin"]);
        assert_eq!(rule(&repo.log, "git reset --hard"), None);
        repo.write("src/a.py", "x = 2\n");
        assert_eq!(rule(&repo.log, "git reset --hard"), Some("05.8"));
    }

    #[test]
    fn a_force_push_is_never_made_and_a_branch_only_when_asked_for() {
        let mut log = Log::new();
        log.said("commit on the current branch");
        for command in [
            "git push --force origin dev",
            "git push -f",
            "git push -uf origin dev",
            "git push --force-with-lease=dev",
            "git push origin +dev",
            "git -C x push --mirror",
            "bash -c 'git push -f'",
            "ssh host git push -f",
        ] {
            assert_eq!(rule(&log, command), Some("05.9"), "{command}");
        }
        for command in [
            "git checkout -b feat/x",
            "git checkout -qb x",
            "git switch -c x",
            "git branch x",
            "git worktree add ../x",
            "git stash branch x",
        ] {
            assert_eq!(rule(&log, command), Some("05.1"), "{command}");
        }
        for command in [
            "git push origin dev",
            "git branch --show-current",
            "git branch -a",
            "git branch -u origin/dev",
            "git checkout dev",
            "git worktree list",
            "echo git push -f",
            "git commit -m 'never git checkout -b; never git push -f'",
            "git commit -F - <<'EOF'\ngit push -f\nEOF",
        ] {
            assert_eq!(rule(&log, command), None, "{command}");
        }
        log.said("Do it in a new branch.");
        assert_eq!(rule(&log, "git checkout -b feat/x"), None);
        std::fs::create_dir(log.cwd.join(".cdeck")).unwrap();
        std::fs::write(log.cwd.join(".cdeck/guard.toml"), "allow_branches = true\n").unwrap();
        log.said("never mind");
        assert_eq!(rule(&log, "git switch -c y"), None);
    }
}
