//! What a turn leaves outside git, for a project that has said what is due then: `at_turn_end`
//! below `[git]` in its `.cdeck/project.toml`.

use std::path::Path;
use std::time::Duration;

use super::clean::{is_commit, own};
use super::{Work, is_scratch};
use crate::native::boot::project;
use crate::native::command::parts;
use crate::native::gate::word::PLANS;
use crate::native::undo::{git, top};

/// Under what it is told.
pub const KEY: &str = "kept";
/// Whoever runs this guard of the kit has it told by that.
pub const GUARD: &str = "push_reminder.py";
const LIMIT: Duration = Duration::from_secs(10);
const NAMED: usize = 4;

/// What is due at the end of a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Due {
    /// The person is told what is left.
    Report,
    /// The session's changes are committed.
    Commit,
    /// And pushed.
    Push,
}

impl Due {
    fn of(top: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(top.join(".cdeck").join(project::FILE)).ok()?;
        let git = project::table(&text, Some("git"))?;
        let (_, value) = git.into_iter().find(|(key, _)| key == "at_turn_end")?;
        match project::text(&value).as_str() {
            "report" => Some(Self::Report),
            "commit" => Some(Self::Commit),
            "push" => Some(Self::Push),
            _ => None,
        }
    }
}

/// What this session has done and git, or its remote, does not have.
struct Left {
    due: Due,
    uncommitted: Option<String>,
    unpushed: Option<String>,
}

impl Left {
    /// `None` where nothing is due, or the turn has changed nothing.
    fn of(work: &Work<'_>) -> Option<Self> {
        let mut now = work.now().flat_map(|step| step.touched);
        let has_changed =
            now.any(|t| !is_scratch(&t.path)) || work.now().any(|s| commits(s.command()));
        let top = has_changed.then(|| top(work.cwd)).flatten()?;
        Some(Self {
            due: Due::of(&top)?,
            uncommitted: uncommitted(work, &top, |_| true),
            unpushed: unpushed(work, &top),
        })
    }

    fn words(&self) -> Option<String> {
        let both = [&self.uncommitted, &self.unpushed];
        let words: Vec<&str> = both.into_iter().flatten().map(String::as_str).collect();
        (!words.is_empty()).then(|| words.join(", and "))
    }
}

fn commits(command: Option<&str>) -> bool {
    command.is_some_and(|command| parts(command).iter().any(|part| is_commit(part)))
}

fn uncommitted(work: &Work<'_>, top: &Path, is_meant: fn(&str) -> bool) -> Option<String> {
    let args = [
        "status",
        "--porcelain",
        "-z",
        "--no-renames",
        "--untracked-files=all",
    ];
    let listed = git(top, &args, LIMIT)?;
    let listed = String::from_utf8_lossy(&listed);
    let own = own(work, top);
    let left = listed.split('\0').filter_map(|line| line.get(3..));
    let left: Vec<&str> = left
        .filter(|path| own.contains(*path) && !is_scratch(path) && is_meant(path))
        .collect();
    let named = left.get(..NAMED).unwrap_or(&left).join(", ");
    match left.len() {
        0 => None,
        1 => Some(format!("{named} is not committed")),
        n if n > NAMED => Some(format!("{named} and {} more are not committed", n - NAMED)),
        _ => Some(format!("{named} are not committed")),
    }
}

/// Of a session that has committed something: what was there before is not its own.
fn unpushed(work: &Work<'_>, top: &Path) -> Option<String> {
    if !work.steps().iter().any(|step| commits(step.command())) {
        return None;
    }
    let ask = |args: &[&str]| {
        let said = git(top, args, LIMIT)?;
        Some(String::from_utf8_lossy(&said).trim().to_owned())
    };
    match ask(&["rev-list", "--count", "@{upstream}..HEAD"]).as_deref() {
        Some("0") => None,
        Some("1") => Some("1 commit is not pushed".to_owned()),
        Some(n) => Some(format!("{n} commits are not pushed")),
        None => ask(&["remote"])
            .filter(|remote| !remote.is_empty())
            .map(|_| "the branch has no upstream, so none of it is pushed".to_owned()),
    }
}

/// The plans that this session wrote and git neither has nor ignores.
fn plans(work: &Work<'_>) -> Option<String> {
    let is_plan = |path: &str| Path::new(path).starts_with(PLANS);
    let mut now = work.now().flat_map(|step| step.touched);
    let has_changed = now.any(|t| !is_scratch(&t.path));
    let top = has_changed.then(|| top(work.cwd)).flatten()?;
    let what = uncommitted(work, &top, is_plan)?;
    Some(format!(
        "{what}. A plan belongs to the repository, with what the user asked for and decided: commit it by itself, or say in your answer why it stays out."
    ))
}

/// What sends the model back.
#[must_use]
pub fn missing(work: &Work<'_>) -> Option<String> {
    due(work).or_else(|| plans(work))
}

fn due(work: &Work<'_>) -> Option<String> {
    let left = Left::of(work)?;
    let (what, then) = match left.due {
        Due::Report => return None,
        Due::Commit => (left.uncommitted?, "Commit it"),
        Due::Push => (left.words()?, "Commit it, push it"),
    };
    Some(format!(
        "In this project a turn ends with its work in git, and {what}. {then} on the branch that is checked out and by the project's own rules, or say in your answer why it stays out."
    ))
}

/// What is left all the same, for the person.
#[must_use]
pub fn left(work: &Work<'_>) -> Option<String> {
    let what = Left::of(work)?.words()?;
    Some(format!("As this turn ended, {what}."))
}

#[cfg(test)]
mod tests {
    use super::super::testkit::Log;
    use super::*;

    fn run(log: &Log, args: &[&str]) {
        let mut git = std::process::Command::new("git");
        git.args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-C"]);
        assert!(git.arg(&log.cwd).args(args).status().unwrap().success());
    }

    /// A session that wrote `a.py` in a project where `due` is due.
    fn session(due: &str) -> Log {
        let mut log = Log::new();
        std::fs::create_dir(log.cwd.join(".cdeck")).unwrap();
        let settings = format!("[git]\nat_turn_end = \"{due}\"\n");
        std::fs::write(log.cwd.join(".cdeck/project.toml"), settings).unwrap();
        run(&log, &["init", "-q"]);
        run(&log, &["add", "."]);
        run(&log, &["commit", "-qm", "first"]);
        log.said("Write a.py");
        std::fs::write(log.cwd.join("a.py"), "x = 1\n").unwrap();
        log.edit("a.py", None, "x = 1\n");
        log
    }

    #[test]
    fn a_turn_is_sent_back_for_what_its_project_wants_in_git() {
        for (due, sends_back, is_told) in [
            ("push", true, true),
            ("commit", true, true),
            ("report", false, true),
            ("other", false, false),
        ] {
            let log = session(due);
            let missing = missing(&log.work());
            assert_eq!(missing.is_some(), sends_back, "{due}: {missing:?}");
            assert_eq!(left(&log.work()).is_some(), is_told, "{due}");
        }
    }

    #[test]
    fn a_plan_goes_into_the_repository_unless_the_project_ignores_it() {
        let mut log = session("nothing");
        assert_eq!(missing(&log.work()), None);
        std::fs::create_dir(log.cwd.join("plans")).unwrap();
        std::fs::write(log.cwd.join("plans/0001-dates.md"), "# Dates\n").unwrap();
        log.edit("plans/0001-dates.md", None, "# Dates\n");
        let why = missing(&log.work()).unwrap();
        assert!(
            why.starts_with("plans/0001-dates.md is not committed"),
            "{why}"
        );
        std::fs::write(log.cwd.join(".gitignore"), "/plans/\n").unwrap();
        assert_eq!(missing(&log.work()), None);
    }

    #[test]
    fn somebody_elses_files_and_commits_are_not_the_sessions_to_bring_in() {
        let mut log = session("push");
        std::fs::write(log.cwd.join("theirs.py"), "x = 1\n").unwrap();
        assert!(!missing(&log.work()).unwrap().contains("theirs"));
        run(&log, &["add", "a.py"]);
        run(&log, &["commit", "-qm", "Write a.py"]);
        assert_eq!(missing(&log.work()), None);
        log.shell("git add a.py && git commit -qm 'Write a.py'", 0, "");
        assert_eq!(missing(&log.work()), None, "there is nowhere to push to");
        run(&log, &["remote", "add", "origin", "/nowhere"]);
        assert!(missing(&log.work()).unwrap().contains("no upstream"));
        log.ended();
        log.said("Thanks");
        assert_eq!(missing(&log.work()), None);
    }
}
