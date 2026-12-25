//! How the house comes to work: the daemon looks for a project whose teams have gone quiet and
//! starts a process that does one run, and the person's `/remember`, `/rules` and `/house`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::{Duration, SystemTime};

use super::{HARNESS, House, IDLE_MS, Mind, Rig, budget_of, requests_of, sources};
use crate::harness::Place;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::time::now_ms;
use crate::native::boot::settings::json_file;
use crate::native::boot::taught::{Entry, Taught};
use crate::native::boot::{Places, project, root_of};
use crate::native::model::Model;
use crate::native::opinion::tally::Tally;
use crate::router::ledger;
use crate::router::sessions::Sessions;
use crate::session::event::{Body, Event};
use crate::session::log;
use crate::session::reading::{Glance, Reading as _, State, live};
use crate::session::worker::Dial;

/// The setting in `project.toml`: a percent of the project's tokens, or `false` for no house.
const SETTING: &str = "house";
const PERCENT: u64 = 1;
/// How often the daemon looks for a project that is due.
const LOOK: Duration = Duration::from_secs(60);
/// A project that nobody has worked on for this long was looked at, or never will be.
const RECENT_MS: u64 = 2 * super::look::DAY;
/// Read of a log's end, to know what its session does.
const TAIL: u64 = 64 * 1024;
/// Rows of the ledger that a budget is worked out from.
const ROWS: usize = 100_000;

fn clock() -> u64 {
    now_ms().unsigned_abs()
}

fn changed_ms(session: &Path) -> Option<u64> {
    let at = std::fs::metadata(session.join("log.jsonl"))
        .ok()?
        .modified()
        .ok()?;
    let since = at.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    u64::try_from(since.as_millis()).ok()
}

/// The repositories whose sessions have all been quiet for a while, and said something since the
/// house was last there.
#[must_use]
pub fn due(home: &Home, now_ms: u64) -> Vec<PathBuf> {
    let mut last: BTreeMap<PathBuf, u64> = BTreeMap::new();
    let mut sorts: BTreeSet<PathBuf> = BTreeSet::new();
    let is_told =
        |e: &Event, wanted: &str| matches!(&e.body, Body::Told { key, .. } if key == wanted);
    for dir in std::fs::read_dir(home.sessions())
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = dir.path();
        let Some(at) = changed_ms(&dir).filter(|at| now_ms.saturating_sub(*at) < RECENT_MS) else {
            continue;
        };
        let Ok((opened, tail)) = log::ends(&dir, TAIL) else {
            continue;
        };
        if opened.harness == HARNESS {
            let events = live(&tail);
            // The person waits for it. A run that got no answer is tried again after a while.
            let is_tried = events
                .iter()
                .rev()
                .take_while(|e| !is_told(e, "house.sort"))
                .any(|e| is_told(e, "house.did"));
            let rested = !is_tried || now_ms.saturating_sub(at) >= IDLE_MS;
            if rested && super::sort_wanted(&tail, now_ms).is_some() {
                sorts.insert(opened.cwd);
            }
            continue;
        }
        let Some(root) = root_of(&opened.cwd) else {
            continue;
        };
        let state = Glance::of(live(&tail)).out().state;
        let is_at_work = matches!(state, State::Working { .. }) && log::is_live(&dir);
        let at = if is_at_work { u64::MAX } else { at };
        let newest = last.entry(root.to_owned()).or_default();
        *newest = at.max(*newest);
    }
    let was_there = |root: &Path| {
        let log = log::dir_of(home, &House::id_of(root)).ok()?;
        changed_ms(&log)
    };
    last.retain(|root, at| {
        now_ms.saturating_sub(*at) >= IDLE_MS && was_there(root).is_none_or(|was| was < *at)
    });
    sorts.extend(last.into_keys());
    sorts.into_iter().collect()
}

/// For as long as the daemon runs: one project after the other. Blocking.
pub fn keep(home: &Home, env: &Env, daemon: &str, program: &Path, sessions: &Sessions) {
    loop {
        std::thread::sleep(LOOK);
        for root in due(home, clock()) {
            if percent(&Places::of(&root, home, env)).is_none() {
                continue;
            }
            let dial = Dial {
                daemon: daemon.to_owned(),
                ticket: sessions.ticket(&House::id_of(&root)),
                socket: None,
                place: Place::Headless,
                idle_ms: None,
            };
            if let Err(error) = run_in_a_process(program, &root, &dial) {
                tracing::warn!(project = %root.display(), %error, "the house did not finish");
            }
        }
    }
}

fn run_in_a_process(program: &Path, root: &Path, dial: &Dial) -> std::io::Result<()> {
    let mut child = std::process::Command::new(program)
        .args(["house", "--run"])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(serde_json::to_string(dial)?.as_bytes())?;
    }
    let status = child.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("it ended with {status}")))
    }
}

/// What the house may spend here; `None` where it is switched off.
fn percent(at: &Places) -> Option<u64> {
    match project::find(at, SETTING).as_deref() {
        Some("false") => None,
        Some(number) => Some(number.parse().unwrap_or(PERCENT)),
        None => Some(PERCENT),
    }
}

/// `cdeck house --run <root>`: one run, with who to dial on standard input.
pub fn main(root: &Path, env: &Env) -> ExitCode {
    match run(root, env) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(project = %root.display(), "{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(root: &Path, env: &Env) -> anyhow::Result<()> {
    let mut said = String::new();
    std::io::stdin().read_to_string(&mut said)?;
    let dial: Dial = serde_json::from_str(&said)?;
    let home = Home::from_env(env)?;
    let places = Places::of(root, &home, env);
    let Some(percent) = percent(&places) else {
        return Ok(());
    };
    let house = House::new(places.clone(), home.clone());
    let sources = sources(&home, &places.root, env);
    let rows = ledger::read_recent(home.root(), ROWS);
    let requests = requests_of(sources.iter().flat_map(|s| &s.events));
    let since = house.last_run_ms()?;
    let mut rig = Rig::here(Model::new(dial.models()), &places, env);
    rig.budget =
        budget_of(&rows, &requests, since, percent).saturating_sub(house.cost(&rows, since)?);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(house.run(&rig, &sources))?;
    Ok(())
}

impl<M: Mind> Rig<M> {
    /// What is known here, with nothing to spend.
    #[must_use]
    pub fn here(mind: M, at: &Places, env: &Env) -> Self {
        let mut git = std::process::Command::new("git");
        git.current_dir(&at.root).args(["config", "user.name"]);
        let name = crate::model::proc::run(&mut git, None, Duration::from_secs(5));
        let name = name.map(|ran| ran.stdout.trim().to_owned()).ok();
        let login = env.pick("USER").or_else(|| env.pick("USERNAME"));
        let home = env.pick("HOME").or_else(|| env.pick("USERPROFILE"));
        let path = env.pick("PATH").map(std::env::split_paths);
        Self {
            mind,
            now_ms: clock(),
            budget: 0,
            trusted: at.is_trusted(),
            machine: gethostname::gethostname().to_string_lossy().into_owned(),
            homes: home
                .map(PathBuf::from)
                .into_iter()
                .chain([at.home.clone()])
                .collect(),
            names: login.map(str::to_owned).into_iter().chain(name).collect(),
            projects: other_projects(at),
            path: path.into_iter().flatten().collect(),
        }
    }
}

/// The names of the projects that Claude Code or cdeck has seen here, without this one's.
fn other_projects(at: &Places) -> Vec<String> {
    let logins = json_file(&at.login_file).ok().flatten();
    let known = logins.as_ref().and_then(|l| l.get("projects")?.as_object());
    let theirs = known
        .into_iter()
        .flatten()
        .map(|(path, _)| PathBuf::from(path));
    let sessions = std::fs::read_dir(at.home.join("sessions"));
    let ours = sessions.into_iter().flatten().flatten();
    let ours = ours.filter_map(|dir| Some(log::ends(&dir.path(), 1).ok()?.0.cwd));
    let mut names: Vec<String> = theirs
        .chain(ours)
        .filter(|path| !path.starts_with(&at.root) && !at.root.starts_with(path))
        .filter_map(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The person's word to the house: the answer, or `None` when it is no word of this kind.
/// Blocking.
#[must_use]
pub fn command(line: &str, at: &Places, env: &Env) -> Option<Result<String, String>> {
    let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim();
    let house = House::new(at.clone(), Home::at(&at.home));
    let answer = match (name, rest.split_once(char::is_whitespace)) {
        ("remember", _) => {
            let kept = house.remember(rest, &Rig::here((), at, env));
            kept.map(|change| format!("Remembered: {}", change.what))
        }
        ("house", Some(("undo", id))) => house.undo(id.trim()).map(|change| change.what),
        ("house", None) if rest.is_empty() => report(&house),
        ("house", None) if rest == "sort" => {
            if percent(at).is_none() {
                return Some(Err("The house is switched off here.".to_owned()));
            }
            house.want_sort(&Rig::here((), at, env))
        }
        ("rules", None) if rest.is_empty() => Ok(rules(at, env)),
        ("house", _) => {
            return Some(Err(
                "Say `house`, `house sort`, or `house undo <id>`.".to_owned()
            ));
        }
        ("rules", _) => return Some(Err("`rules` takes nothing more.".to_owned())),
        _ => return None,
    };
    Some(answer.map_err(|fault| fault.what))
}

/// What the person says in a session: the house's answer when it is for the house. A standing
/// word in anything else is remembered at once. Blocking.
#[must_use]
pub fn hear(text: &str, at: &Places, env: &Env) -> Option<String> {
    if let Some(line) = text.trim().strip_prefix('/') {
        return command(line, at, env).map(|answer| answer.unwrap_or_else(|why| why));
    }
    if percent(at).is_some() && !super::learn::standing_in(text).is_empty() {
        let house = House::new(at.clone(), Home::at(&at.home));
        if let Err(fault) = house.heard(text, &Rig::here((), at, env)) {
            tracing::warn!(why = fault.what, "a standing word was not remembered");
        }
    }
    None
}

fn report(house: &House) -> Result<String, crate::session::event::Fault> {
    let changes = house.changes()?;
    let questions = house.questions(clock())?;
    if changes.is_empty() && questions.is_empty() {
        return Ok("The house has changed nothing here yet.".to_owned());
    }
    let mut out = String::new();
    for change in &changes {
        let undone = if change.undone { " (undone)" } else { "" };
        let _ = writeln!(out, "- {}: {}{undone}", change.id, change.what);
    }
    if !questions.is_empty() {
        let _ = writeln!(out, "\nFor you to say:");
        out.extend(questions.iter().map(|q| format!("- {q}\n")));
    }
    let _ = write!(
        out,
        "\n{} weighted tokens so far. `house undo <id>` takes one back.",
        house.cost(&ledger::read_recent(house.home.root(), ROWS), 0)?
    );
    Ok(out)
}

/// The project's rules, and how often each built-in one fired in its sessions.
fn rules(at: &Places, env: &Env) -> String {
    let taught = Taught::read(&at.own());
    let mut out = String::new();
    let line = |entry: &Entry| {
        let when = entry.when.as_ref().map(|w| format!(" (when: {w})"));
        format!(
            "- {}: {}{}\n",
            entry.name,
            entry.about,
            when.unwrap_or_default()
        )
    };
    if taught.rules.is_empty() && taught.silent.is_empty() {
        out.push_str("This project has taught no rule yet.\n");
    }
    out.extend(taught.rules.iter().map(line));
    let held = |rule: &Entry| format!("{} Held by its sign alone.\n", line(rule).trim_end());
    out.extend(taught.silent.iter().map(held));
    let mut tally = Tally::default();
    for source in sources(&Home::at(&at.home), &at.root, env) {
        source.events.iter().for_each(|event| tally.take(event));
    }
    let _ = write!(out, "\n```\n{}```", tally.out().say(clock()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::boot::testkit::scratch;
    use crate::session::block::Block;
    use crate::session::event::{Author, Opened};
    use crate::session::log::{Writer, testkit};

    const NOW: u64 = 1_800_000_000_000;

    /// A session whose log was last written so many minutes ago.
    fn session(home: &Home, id: &str, cwd: &Path, harness: &str, minutes: u64) -> Writer {
        let opened = Opened {
            cwd: cwd.to_owned(),
            harness: harness.to_owned(),
            ..testkit::opened(id)
        };
        let mut writer = Writer::open(home, opened).unwrap();
        let said = Body::Said {
            id: "p".into(),
            by: Author::Owner { at: "test".into() },
            content: vec![Block::text("go")],
        };
        writer.append(said).unwrap();
        touch(home, id, minutes);
        writer
    }

    fn touch(home: &Home, id: &str, minutes: u64) {
        let log = home.sessions().join(id).join("log.jsonl");
        let at = SystemTime::UNIX_EPOCH + Duration::from_millis(NOW - minutes * 60_000);
        let file = std::fs::OpenOptions::new().append(true).open(log).unwrap();
        file.set_modified(at).unwrap();
    }

    #[test]
    fn a_project_is_due_once_its_teams_are_quiet_and_something_is_new() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        let project = |name: &str| {
            let root = dir.path().join(name);
            std::fs::create_dir_all(root.join(".git")).unwrap();
            std::fs::create_dir_all(root.join("deep")).unwrap();
            root
        };
        let [quiet, fresh, busy, old] = ["quiet", "fresh", "busy", "old"].map(project);
        drop(session(&home, "a", &quiet.join("deep"), "native", 11));
        drop(session(&home, "b", &quiet, "native", 40));
        drop(session(&home, "c", &fresh, "native", 40));
        drop(session(&home, "d", &fresh, "native", 5));
        let held = session(&home, "e", &busy, "native", 60);
        drop(session(&home, "f", &old, "native", 3 * 24 * 60));
        drop(session(&home, "g", dir.path(), "native", 11));
        assert_eq!(due(&home, NOW), std::slice::from_ref(&quiet));
        // Its process is gone, so nobody is at work on it any more.
        // (A child that another test is starting holds the lock too, until it is another program.)
        drop(held);
        while log::is_live(&home.sessions().join("e")) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(due(&home, NOW), [busy.clone(), quiet.clone()]);
        // The house was there, and then somebody went on.
        let id = House::id_of(&quiet);
        drop(session(&home, id.as_str(), &quiet, HARNESS, 10));
        assert_eq!(due(&home, NOW - 1), std::slice::from_ref(&busy));
        touch(&home, id.as_str(), 30);
        assert_eq!(due(&home, NOW), [busy, quiet]);
    }

    #[test]
    fn a_sort_that_was_said_yes_to_is_due_at_once_and_after_a_failure_in_a_while() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("home"));
        let root = dir.path().join("p");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let id = House::id_of(&root);
        let told = |key: &str| Body::Told {
            key: key.to_owned(),
            value: serde_json::json!(5),
            text: String::new(),
            quoted: None,
        };
        let mut house = session(&home, id.as_str(), &root, HARNESS, 0);
        let now = clock();
        assert_eq!(due(&home, now), Vec::<PathBuf>::new());
        house.append(told("house.sort")).unwrap();
        assert_eq!(due(&home, now), std::slice::from_ref(&root));
        house.append(told("house.did")).unwrap();
        assert_eq!(due(&home, now), Vec::<PathBuf>::new());
        assert_eq!(due(&home, now + IDLE_MS + 60_000), [root]);
        house.append(told("house.sorted")).unwrap();
        assert_eq!(due(&home, now + IDLE_MS + 60_000), Vec::<PathBuf>::new());
    }

    #[test]
    fn what_is_said_to_the_house_is_done_and_can_be_taken_back() {
        let at = scratch("");
        let (places, env) = (&at.places, Env::default());
        let say = |line: &str| hear(line, places, &env);
        assert_eq!(say("Fix the form."), None);
        assert_eq!(say("/plan the export"), None, "a skill's");
        assert_eq!(say("Never commit the lock file."), None);
        let path = places.own().join("rules/never-commit-the-lock-file.md");
        assert!(path.is_file());
        let listed = say("/rules").unwrap();
        assert!(listed.contains("never-commit-the-lock-file"), "{listed}");
        assert!(listed.contains("overruled"), "{listed}");
        assert!(
            say("/remember Exports run nightly.")
                .unwrap()
                .contains("exports-run-nightly")
        );
        assert!(places.own().join("memory/exports-run-nightly.md").is_file());
        let changes = say("/house").unwrap();
        let id = changes.split(['-', ' ']).nth(2).unwrap().to_owned() + "-1";
        assert!(
            say(&format!("/house undo {id}"))
                .unwrap()
                .contains("undone"),
            "{changes}"
        );
        assert!(!path.exists());
        assert!(say("/house undo 99-1").unwrap().contains("no change 99-1"));
        assert!(say("/house sort").unwrap().contains("no notes"));
        assert!(say("/house now").unwrap().contains("house undo <id>"));
        assert!(say("/remember").unwrap().contains("nothing to remember"));
        // Switched off, it learns nothing by itself and still does what it is told.
        project::set(&places.own(), SETTING, "false").unwrap();
        assert_eq!(percent(places), None);
        say("Always squash.");
        assert!(!places.own().join("rules/always-squash.md").exists());
        assert!(
            say("/remember Always squash.")
                .unwrap()
                .contains("always-squash")
        );
    }
}
