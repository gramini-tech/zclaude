//! Going back. `edit` keeps what a file was; a command may change any file, so what git reports
//! as changed is kept before one runs, and what differs afterwards is what the command did. A
//! rewind puts back the first state of every file in the stretch it takes back, unless somebody
//! else has changed the file since: then the file stays and is named.
//!
//! Outside a git repository, and for files that git ignores, only what `edit` did goes back.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::files::{self, Stamp};
use super::gate::act::real;
use super::tools::shown_path;
use crate::model::proc;
use crate::session::event::{Body, Event, Touched, Was};
use crate::session::ids::PileId;
use crate::session::pile::Piles;

/// A larger file is not kept, and neither is what goes over the sum for one command.
const KEPT_MAX: u64 = 1024 * 1024;
const KEPT_ALL: u64 = 64 * 1024 * 1024;
/// More files than this from one command are not kept: it checked out another tree.
const FILES_MAX: usize = 200;
/// A repository that takes longer than this to report is not asked again in this session.
const SLOW: Duration = Duration::from_secs(3);

/// The states of a session's repository.
#[derive(Debug, Default)]
pub struct Undo {
    /// It is no repository, or one that takes too long.
    off: AtomicBool,
    /// What was kept of a file, by what it looked like then: it is not read twice.
    kept: Mutex<HashMap<PathBuf, (Stamp, PileId)>>,
}

/// A repository at one moment.
#[derive(Debug)]
pub struct State {
    root: PathBuf,
    head: String,
    /// What git reports: by path from the root, whether the last commit has it, its stamp, and
    /// what it was.
    changed: BTreeMap<String, One>,
}

#[derive(Debug, Clone)]
struct One {
    tracked: bool,
    stamp: Option<Stamp>,
    was: Was,
}

/// Git, without anything that the repository's own settings could make it run.
pub(crate) fn git(at: &Path, args: &[&str], limit: Duration) -> Option<Vec<u8>> {
    let mut command = Command::new("git");
    command
        .arg("--no-optional-locks")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(["-c", "diff.external=", "-C"])
        .arg(at)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    proc::output(&mut command, limit).ok()?
}

/// The top folder of the repository that `at` is in.
pub(crate) fn top(at: &Path) -> Option<PathBuf> {
    let root = git(at, &["rev-parse", "--show-toplevel"], SLOW)?;
    Some(PathBuf::from(String::from_utf8(root).ok()?.trim_end()))
}

impl Undo {
    /// The state before a command that may write; `None` where nothing can be told.
    pub fn state(&self, cwd: &Path, piles: &Piles) -> Option<State> {
        if self.off.load(Ordering::Relaxed) {
            return None;
        }
        let began = Instant::now();
        let read = self.read(cwd, piles);
        if read.is_none() || began.elapsed() > SLOW {
            self.off.store(true, Ordering::Relaxed);
        }
        read
    }

    fn read(&self, cwd: &Path, piles: &Piles) -> Option<State> {
        let root = top(cwd)?;
        let args = [
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "-uall",
            "--no-renames",
        ];
        let (head, listed) = parse(&String::from_utf8_lossy(&git(&root, &args, SLOW)?));
        let mut left = KEPT_ALL;
        let changed = listed
            .into_iter()
            .map(|(path, tracked)| {
                let at = root.join(&path);
                let stamp = Stamp::of(&at);
                let was = self.keep(&at, stamp, piles, &mut left);
                let one = One {
                    tracked,
                    stamp,
                    was,
                };
                (path, one)
            })
            .collect();
        Some(State {
            root,
            head,
            changed,
        })
    }

    fn keep(&self, path: &Path, stamp: Option<Stamp>, piles: &Piles, room: &mut u64) -> Was {
        let Some(stamp) = stamp else {
            return Was::Absent;
        };
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((then, pile)) = kept.get(path)
            && *then == stamp
        {
            return Was::Kept(pile.clone());
        }
        if stamp.size() > KEPT_MAX || stamp.size() > *room {
            return Was::Lost;
        }
        *room -= stamp.size();
        match std::fs::read(path).and_then(|bytes| piles.keep(&bytes)) {
            Ok(pile) => {
                kept.insert(path.to_owned(), (stamp, pile.clone()));
                Was::Kept(pile)
            }
            Err(_) => Was::Lost,
        }
    }

    /// What has changed since `before`.
    pub fn since(&self, before: &State, cwd: &Path, piles: &Piles) -> Vec<Touched> {
        let Some(after) = self.state(&before.root, piles) else {
            return vec![];
        };
        let mut paths: Vec<String> = before.changed.keys().cloned().collect();
        paths.extend(after.changed.keys().cloned());
        if before.head != after.head && !before.head.starts_with('(') {
            let args = ["diff", "--name-only", "-z", "--no-renames", "--no-ext-diff"];
            let args: Vec<&str> = args
                .into_iter()
                .chain([&*before.head, &*after.head])
                .collect();
            let moved = git(&before.root, &args, SLOW).unwrap_or_default();
            paths.extend(
                String::from_utf8_lossy(&moved)
                    .split('\0')
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned),
            );
        }
        paths.sort();
        paths.dedup();
        let same = |path: &String| match (before.changed.get(path), after.changed.get(path)) {
            (Some(a), Some(b)) => a.stamp == b.stamp,
            _ => false,
        };
        paths.retain(|path| !same(path));
        if paths.len() > FILES_MAX {
            return vec![Touched {
                path: format!("{} files", paths.len()),
                before: Was::Lost,
                after: Was::Lost,
            }];
        }
        let mut room = KEPT_ALL;
        let mut touched = Vec::new();
        for path in paths {
            let at = before.root.join(&path);
            let was = match (before.changed.get(&path), after.changed.get(&path)) {
                (Some(one), _) => one.was.clone(),
                // It was as the last commit has it.
                (None, one) if one.is_none_or(|o| o.tracked) => {
                    let object = format!("{}:{path}", before.head);
                    match git(&before.root, &["cat-file", "--filters", &object], SLOW) {
                        Some(bytes) if bytes.len() as u64 <= KEPT_MAX => {
                            piles.keep(&bytes).map_or(Was::Lost, Was::Kept)
                        }
                        Some(_) => Was::Lost,
                        None => Was::Absent,
                    }
                }
                (None, _) => Was::Absent,
            };
            let now = match after.changed.get(&path) {
                Some(one) => one.was.clone(),
                None => self.keep(&at, Stamp::of(&at), piles, &mut room),
            };
            if was != now || was == Was::Lost {
                touched.push(Touched {
                    path: shown_path(cwd, &at),
                    before: was,
                    after: now,
                });
            }
        }
        touched
    }
}

/// The last commit, and each path git reports with whether a commit has it.
fn parse(status: &str) -> (String, BTreeMap<String, bool>) {
    let mut head = String::new();
    let mut paths = BTreeMap::new();
    for line in status.split('\0') {
        let mut words = line.splitn(2, ' ');
        let (kind, rest) = (
            words.next().unwrap_or_default(),
            words.next().unwrap_or_default(),
        );
        // How many fields stand before the path.
        let fields = match kind {
            "#" => {
                if let Some(oid) = rest.strip_prefix("branch.oid ") {
                    oid.clone_into(&mut head);
                }
                continue;
            }
            "1" => 7,
            "u" => 9,
            "?" => {
                paths.entry(rest.to_owned()).or_insert(false);
                continue;
            }
            _ => continue,
        };
        let is_submodule = rest
            .split(' ')
            .nth(1)
            .is_some_and(|sub| sub.starts_with('S'));
        if let Some(path) = rest.splitn(fields + 1, ' ').nth(fields)
            && !is_submodule
        {
            paths.insert(path.to_owned(), true);
        }
    }
    (head, paths)
}

/// What a file was, and where that is kept.
pub type Side<'a> = (&'a Was, &'a Piles);

/// What a rewind did to the files.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Back {
    pub touched: Vec<Touched>,
    pub left: Vec<String>,
}

/// A change to a file, as the log says it that `piles` belong to.
#[derive(Clone, Copy)]
pub struct Change<'a> {
    at_ms: u64,
    touched: &'a Touched,
    piles: &'a Piles,
}

/// The changes to files in `events`, by a session that keeps what they were in `piles`.
pub fn changes<'a>(
    events: impl IntoIterator<Item = &'a Event>,
    piles: &'a Piles,
) -> impl Iterator<Item = Change<'a>> {
    events.into_iter().flat_map(move |event| {
        let touched = match &event.body {
            Body::Ran { touched, .. } | Body::Rewound { touched, .. } => touched.as_slice(),
            _ => &[],
        };
        touched.iter().map(move |touched| Change {
            at_ms: event.at_ms,
            touched,
            piles,
        })
    })
}

/// What each file was before the first of `changes`, and what the last of them left.
#[must_use]
pub fn spans(mut changes: Vec<Change<'_>>) -> BTreeMap<&str, (Side<'_>, Side<'_>)> {
    changes.sort_by_key(|change| change.at_ms);
    let mut spans: BTreeMap<&str, (Side<'_>, Side<'_>)> = BTreeMap::new();
    for one in changes {
        let after = (&one.touched.after, one.piles);
        spans
            .entry(&one.touched.path)
            .and_modify(|(_, last)| *last = after)
            .or_insert(((&one.touched.before, one.piles), after));
    }
    spans
}

/// What a file was: `None` where that was not kept, and `Some(None)` where there was none.
#[must_use]
pub fn bytes((was, piles): Side<'_>) -> Option<Option<Vec<u8>>> {
    match was {
        Was::Kept(pile) => std::fs::read(piles.path(pile)?).ok().map(Some),
        Was::Absent => Some(None),
        Was::Lost => None,
    }
}

/// Put back the files that `changes` made different, by however many sessions; what it takes to
/// undo that is kept in `piles`. A file that is not as the last of them left it was changed by
/// somebody else: it stays.
#[must_use]
pub fn back(changes: Vec<Change<'_>>, cwd: &Path, piles: &Piles) -> Back {
    let keep = |bytes: &Option<Vec<u8>>| match bytes {
        None => Was::Absent,
        Some(bytes) => piles.keep(bytes).map_or(Was::Lost, Was::Kept),
    };
    let mut back = Back::default();
    for (path, (first, last)) in spans(changes) {
        let at = real(&cwd.join(path));
        let now = std::fs::read(&at).ok();
        let (Some(first_bytes), Some(last_bytes)) = (bytes(first), bytes(last)) else {
            back.left
                .push(format!("{path}: its earlier content was not kept"));
            continue;
        };
        if first_bytes == now {
            continue;
        }
        if last_bytes != now {
            back.left
                .push(format!("{path}: somebody else has changed it since"));
            continue;
        }
        let put = match &first_bytes {
            Some(bytes) => files::write(&at, bytes),
            None => files::remove(&at),
        };
        match put {
            Ok(()) => back.touched.push(Touched {
                path: path.to_owned(),
                before: keep(&last_bytes),
                after: keep(&first_bytes),
            }),
            Err(error) => back.left.push(format!("{path}: {error}")),
        }
    }
    back
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::event::RunEnd;

    struct Rig {
        dir: tempfile::TempDir,
        cwd: PathBuf,
        piles: Piles,
        undo: Undo,
        events: Vec<Event>,
    }

    impl Rig {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let cwd = crate::model::spelling::real(dir.path())
                .unwrap()
                .join("work");
            std::fs::create_dir_all(cwd.join("sub")).unwrap();
            let rig = Self {
                piles: Piles::of(&dir.path().join("session")),
                dir,
                cwd,
                undo: Undo::default(),
                events: vec![],
            };
            rig.sh("git init -q . && git config user.email a@b && git config user.name n && printf 'ignored\n' > .gitignore && echo clean > 'a clean' && echo gone > sub/gone && git add -A && git commit -qm one && echo dirty > dirty");
            rig
        }

        fn sh(&self, run: &str) {
            let ran = Command::new(crate::native::shell_env::bash())
                .args(["-c", run])
                .current_dir(&self.cwd)
                .env("HOME", self.dir.path())
                .status()
                .unwrap();
            assert!(ran.success(), "{run}");
        }

        fn command(&mut self, run: &str) -> Vec<Touched> {
            let before = self.undo.state(&self.cwd, &self.piles).unwrap();
            self.sh(run);
            let touched = self.undo.since(&before, &self.cwd, &self.piles);
            self.push(Body::Ran {
                call: "c".into(),
                how: RunEnd::Ok,
                shown: vec![],
                full: None,
                touched: touched.clone(),
            });
            touched
        }

        fn push(&mut self, body: Body) {
            self.events.push(Event {
                seq: 1,
                at_ms: 0,
                ms: None,
                body,
            });
        }

        fn all(&self) -> String {
            let list = Command::new(crate::native::shell_env::bash())
                .args(["-c", "for f in $(git ls-files -co --exclude-standard | tr ' ' '~' | sort); do f=${f//\\~/ }; [ -e \"$f\" ] && echo \"$f=$(cat \"$f\")\"; done; true"])
                .current_dir(&self.cwd)
                .output()
                .unwrap();
            String::from_utf8(list.stdout).unwrap()
        }
    }

    #[test]
    fn everything_a_command_did_goes_back_also_over_a_commit_and_forth_again() {
        let mut rig = Rig::new();
        let before = rig.all();
        let touched = rig.command("echo new > 'sub/new one'; echo x >> 'a clean'; rm sub/gone; echo y >> dirty; echo z > ignored");
        let names: Vec<&str> = touched.iter().map(|t| t.path.as_str()).collect();
        assert_eq!(names, ["a clean", "dirty", "sub/gone", "sub/new one"]);
        rig.command("git add -A && git commit -qm two && echo more > sub/more");
        rig.command("echo third > dirty");
        let after = rig.all();
        let there = back(
            changes(&rig.events, &rig.piles).collect(),
            &rig.cwd,
            &rig.piles,
        );
        assert_eq!(there.left, Vec::<String>::new());
        assert_eq!(rig.all(), before);
        rig.push(Body::Rewound {
            to: 0,
            touched: there.touched,
            left: vec![],
        });
        let last = rig.events.split_off(3);
        assert_eq!(
            back(changes(&last, &rig.piles).collect(), &rig.cwd, &rig.piles).left,
            Vec::<String>::new()
        );
        assert_eq!(rig.all(), after, "and the rewind itself can be taken back");
    }

    #[test]
    fn what_somebody_else_changed_since_stays() {
        let mut rig = Rig::new();
        rig.command("echo mine > dirty; echo mine > 'a clean'");
        rig.sh("echo theirs > dirty");
        let back = back(
            changes(&rig.events, &rig.piles).collect(),
            &rig.cwd,
            &rig.piles,
        );
        assert_eq!(back.left, ["dirty: somebody else has changed it since"]);
        assert!(rig.all().contains("a clean=clean") && rig.all().contains("dirty=theirs"));
    }

    #[test]
    fn a_command_that_changes_nothing_touches_nothing_and_no_repository_is_no_error() {
        let mut rig = Rig::new();
        assert_eq!(rig.command("git add -A; ls"), vec![]);
        let undo = Undo::default();
        assert!(undo.state(rig.dir.path(), &rig.piles).is_none());
    }
}
