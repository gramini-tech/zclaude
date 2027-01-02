//! Work that goes from one folder to another, as git has it on both ends.

use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::*;
use crate::router::sessions::projects;
use crate::router::sessions::projects::tests::{git_in, repository};
use crate::session::ids::SessionId;

/// Two people's folders in one, the first with a clone of the project.
struct Two {
    dir: TempDir,
}

impl Two {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let two = Self { dir };
        std::fs::create_dir_all(two.home("a")).unwrap();
        std::fs::create_dir_all(two.home("b")).unwrap();
        repository(&two.home("a"));
        two
    }

    fn home(&self, who: &str) -> PathBuf {
        self.dir.path().join(who)
    }

    fn shop(&self, who: &str) -> PathBuf {
        self.home(who).join("work/shop")
    }

    fn env(&self, who: &str) -> Env {
        Env::from_pairs([("HOME", self.home(who).to_str().unwrap())])
    }

    /// Bring the work of `from` in the folder `left` to the project's of `to`.
    fn brings(&self, (from, left): (&str, &Path), to: &str, id: &str) -> Result<Lies, ApiError> {
        self.brings_where(&|_| false, (from, left), to, id)
    }

    fn brings_where(
        &self,
        is_busy: &dyn Fn(&Path) -> bool,
        (from, left): (&str, &Path),
        to: &str,
        id: &str,
    ) -> Result<Lies, ApiError> {
        let way = tempfile::tempdir().unwrap();
        let packed = pack(&self.env(from), left, way.path())?;
        let project = projects::of(left, &self.env(from)).unwrap();
        let goes = Goes {
            work: &packed.work,
            file: packed.file.as_deref(),
            root: &self.shop(to),
            from: project.from.as_ref(),
            id: &SessionId::from(id),
        };
        lay(&self.env(to), &goes, is_busy, &way.path().join("list"))
    }
}

/// What git says in `at`.
fn says(at: &Path, args: &[&str]) -> String {
    let tree = Tree::at(&Env::from_pairs([("HOME", "/nowhere")]), at);
    tree.git(args).unwrap()
}

/// A commit that is not pushed, on a branch of its own, and every kind of change beside it.
fn work_in(shop: &Path) {
    git_in(shop, &["checkout", "--quiet", "-b", "counter"]);
    std::fs::write(shop.join("gone.txt"), "x").unwrap();
    std::fs::write(shop.join("count.rs"), "one").unwrap();
    git_in(shop, &["add", "."]);
    git_in(shop, &["commit", "--quiet", "-m", "two"]);
    std::fs::write(shop.join("count.rs"), "two").unwrap();
    std::fs::write(shop.join("a new one.txt"), "new").unwrap();
    std::fs::remove_file(shop.join("gone.txt")).unwrap();
    std::fs::write(shop.join(".gitignore"), ".env\n").unwrap();
    std::fs::write(shop.join(".env"), "KEY=1").unwrap();
}

/// How a folder stands: its branch, last commit, and what differs from that.
fn stands(at: &Path) -> [String; 3] {
    [
        says(at, &["symbolic-ref", "--short", "HEAD"]),
        says(at, &["rev-parse", "HEAD"]),
        says(
            at,
            &["status", "--short", "--branch", "--untracked-files=all"],
        ),
    ]
}

#[test]
fn commits_and_changes_arrive_as_they_were_and_the_folder_they_left_is_untouched() {
    let two = Two::new();
    let shop = two.shop("a");
    work_in(&shop);
    git_in(&shop, &["add", "count.rs"]);
    let before = stands(&shop);
    let lies = two.brings(("a", &shop), "b", "s1").unwrap();
    assert_eq!((lies.at.clone(), lies.is_new), (two.shop("b"), true));
    assert_eq!(stands(&shop), before, "also what was chosen for a commit");
    let there = stands(&lies.at);
    assert_eq!(there[..2], before[..2]);
    assert_eq!(
        there[2],
        "## counter\n M count.rs\n D gone.txt\n?? .gitignore\n?? \"a new one.txt\""
    );
    let text = |name: &str| std::fs::read_to_string(lies.at.join(name)).ok();
    assert_eq!(text("count.rs").as_deref(), Some("two"));
    assert_eq!(text("a new one.txt").as_deref(), Some("new"));
    assert_eq!((text("gone.txt"), text(".env")), (None, None));
}

#[test]
fn what_git_ignores_stays_and_is_named_and_what_the_remote_has_is_not_brought() {
    let two = Two::new();
    let shop = two.shop("a");
    let way = tempfile::tempdir().unwrap();
    let packed = pack(&two.env("a"), &shop, way.path()).unwrap();
    assert!(packed.file.is_none() && packed.stays.is_none());
    assert_eq!(packed.work.head.as_ref(), Some(&packed.work.all));
    work_in(&shop);
    let packed = pack(&two.env("a"), &shop, way.path()).unwrap();
    assert!(packed.file.is_some());
    assert_eq!(packed.stays.as_deref(), Some(".env"));
}

#[test]
fn it_comes_back_into_the_folder_it_left_when_nobody_worked_there_since() {
    let two = Two::new();
    let shop = two.shop("a");
    work_in(&shop);
    let there = two.brings(("a", &shop), "b", "s1").unwrap().at;
    std::fs::write(there.join("count.rs"), "three").unwrap();
    std::fs::remove_file(there.join("a new one.txt")).unwrap();
    git_in(&there, &["add", "count.rs"]);
    git_in(&there, &["commit", "--quiet", "-m", "three"]);
    let back = two.brings(("b", &there), "a", "s2").unwrap();
    assert_eq!((back.at, back.is_new), (shop.clone(), false));
    assert_eq!(stands(&shop), stands(&there));
    assert!(!shop.join("a new one.txt").exists() && shop.join(".env").exists());

    // And once more, to where it was meanwhile.
    std::fs::write(shop.join("count.rs"), "four").unwrap();
    assert_eq!(two.brings(("a", &shop), "b", "s3").unwrap().at, there);
    assert_eq!(
        std::fs::read_to_string(there.join("count.rs")).unwrap(),
        "four"
    );
}

#[test]
fn a_folder_with_work_of_its_own_or_somebody_in_it_is_left_alone() {
    let two = Two::new();
    let shop = two.shop("a");
    work_in(&shop);
    let there = two.brings(("a", &shop), "b", "s1").unwrap().at;
    std::fs::write(there.join("count.rs"), "theirs").unwrap();
    std::fs::write(shop.join("count.rs"), "mine").unwrap();
    let beside = |id: &str| crate::session::ground::beside(&there, &SessionId::from(id));
    let lies = two.brings(("a", &shop), "b", "s2").unwrap();
    assert_eq!((lies.at.clone(), lies.is_new), (beside("s2"), true));
    let text = |at: &Path| std::fs::read_to_string(at.join("count.rs")).unwrap();
    assert_eq!(
        (text(&there).as_str(), text(&lies.at).as_str()),
        ("theirs", "mine")
    );

    // A commit in the branch that is not in what comes.
    git_in(&there, &["add", "."]);
    git_in(&there, &["commit", "--quiet", "-m", "theirs"]);
    assert_eq!(
        two.brings(("a", &shop), "b", "s3").unwrap().at,
        beside("s3")
    );
    // And what has nothing of its own, where somebody works.
    git_in(&there, &["checkout", "--quiet", "main"]);
    git_in(&there, &["branch", "--quiet", "-D", "counter"]);
    let lies = two.brings_where(&|at| at == there, ("a", &shop), "b", "s4");
    assert_eq!(lies.unwrap().at, beside("s4"));
    assert_eq!(two.brings(("a", &shop), "b", "s5").unwrap().at, there);
}

#[test]
fn work_without_a_remote_brings_its_whole_history_and_never_goes_into_something_else() {
    let two = Two::new();
    let shop = two.shop("a");
    git_in(&shop, &["remote", "remove", "origin"]);
    work_in(&shop);
    let lies = two.brings(("a", &shop), "b", "s1").unwrap();
    assert_eq!(stands(&lies.at)[1], stands(&shop)[1]);
    assert_eq!(says(&lies.at, &["rev-list", "--count", "HEAD"]), "2");
    // Nothing was committed yet, and another project lies where it would go.
    let bare = two.home("a").join("notes");
    std::fs::create_dir(&bare).unwrap();
    git_in(&bare, &["init", "--quiet", "-b", "main"]);
    std::fs::write(bare.join("a.txt"), "x").unwrap();
    let lies = two.brings(("a", &bare), "b", "s2").unwrap();
    assert!(lies.is_new && lies.at != two.shop("b"));
    let status = says(&lies.at, &["status", "--porcelain", "--branch"]);
    assert_eq!(status, "## No commits yet on main\n?? a.txt");
}

#[test]
fn a_branch_that_is_gone_from_the_remote_is_brought_along() {
    let two = Two::new();
    let shop = two.shop("a");
    work_in(&shop);
    git_in(&shop, &["push", "--quiet", "origin", "counter"]);
    let remote = two.home("a").join("remote.git");
    git_in(&remote, &["branch", "--quiet", "-D", "counter"]);
    // This clone still believes that it is there.
    let known = says(&shop, &["for-each-ref", "refs/remotes/origin/counter"]);
    assert_ne!(known, "");
    let lies = two.brings(("a", &shop), "b", "s1").unwrap();
    assert_eq!(stands(&lies.at)[1], stands(&shop)[1]);
}

#[test]
fn what_cannot_go_is_refused_and_says_what_to_do() {
    let two = Two::new();
    let refused = |folder: &Path| may_go(&two.env("a"), folder).unwrap_err();
    let plain = two.home("a").join("plain");
    std::fs::create_dir(&plain).unwrap();
    assert!(refused(&plain).message.contains("not under git"));
    let shop = two.shop("a");
    assert_eq!(may_go(&two.env("a"), &shop.join("web")), Ok(()));
    std::fs::write(
        shop.join(".git/MERGE_HEAD"),
        says(&shop, &["rev-parse", "HEAD"]),
    )
    .unwrap();
    assert!(refused(&shop).hint.unwrap().contains("--abort"));
}
