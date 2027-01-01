//! Which session to go into: the main agents of every machine, found by a name or picked from a list.

use std::path::Path;

use crate::link::roster::{self, Machine, Session};
use crate::model::api::{ApiError, Client};
use crate::model::cli::CliError;
use crate::model::time::{now_ms, span};
use crate::model::view::Marks;
use crate::ops::table::fit;
use crate::session::called::{Called, meant, slug};
use crate::session::ids::SessionId;
use crate::ui::pick::{Pick, Row};
use crate::ui::prompt::{Io, run};

/// The widest that a column becomes.
const TITLE: usize = 48;
const PROJECT: usize = 18;
const MACHINE: usize = 24;

/// Where a session is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Way {
    /// The machine that it works on, when that is another one.
    pub machine: Option<String>,
    pub id: SessionId,
}

/// A main agent that can be gone to.
#[derive(Debug)]
struct Main {
    called: Called,
    machine: String,
    machine_id: String,
    is_here: bool,
    /// Why nobody can go there now.
    away: Option<String>,
    /// It works in the folder that is asked from.
    is_near: bool,
    title: String,
    project: String,
    state: String,
    at_ms: i64,
}

/// How long ago something was, where that is known.
fn since(at_ms: i64, now_ms: i64) -> Option<String> {
    let ago = now_ms.saturating_sub(at_ms).max(0);
    (at_ms > 0).then(|| span(ago.unsigned_abs()))
}

fn away(machine: &Machine, now_ms: i64) -> Option<String> {
    let seen = machine.seen_ms.and_then(|at| since(at, now_ms));
    let seen = seen.map_or_else(
        || "has not been reached yet".to_owned(),
        |since| format!("has been away for {since}"),
    );
    let away = format!("{} {seen}, and the session works there.", machine.label);
    (!machine.up).then_some(away)
}

impl Main {
    /// One in which nothing was said is nothing to go back to.
    fn of(machine: &Machine, session: &Session, near: &Path, now_ms: i64) -> Option<Self> {
        let Session { opened, now } = session;
        let project = opened.cwd.file_name().unwrap_or_default();
        (!now.title.is_empty()).then(|| Self {
            called: Called::of(opened.id.clone(), &now.title),
            machine: machine.label.clone(),
            machine_id: machine.id.clone(),
            is_here: machine.me,
            away: away(machine, now_ms),
            is_near: machine.me && opened.cwd == near,
            title: now.title.lines().next().unwrap_or_default().to_owned(),
            project: project.to_string_lossy().into_owned(),
            state: now.state.clone(),
            at_ms: now.at_ms,
        })
    }

    fn is_on(&self, machine: &str) -> bool {
        self.machine.eq_ignore_ascii_case(machine) || self.machine_id == machine
    }

    fn way(&self) -> Way {
        Way {
            machine: (!self.is_here).then(|| self.machine.clone()),
            id: self.called.id.clone(),
        }
    }

    /// As it is named where only one is meant.
    fn whole_name(&self) -> String {
        format!("{}/{}", self.machine, self.called.id)
    }
}

fn wide(all: &[Main], of: fn(&Main) -> &str, most: usize) -> usize {
    let cells = all.iter().map(|main| of(main).chars().count());
    cells.max().unwrap_or_default().min(most)
}

/// The main agents, those of this folder first and then by their last sign of life.
pub(super) struct Listed(Vec<Main>);

impl Listed {
    /// As the daemon here knows them, without the session `own`.
    pub(super) fn read(
        client: &Client,
        near: &Path,
        own: Option<&SessionId>,
    ) -> Result<Self, ApiError> {
        let mut all = Self::of(&roster::of(&client.get("machines")?), near, now_ms());
        all.0.retain(|main| Some(&main.called.id) != own);
        Ok(all)
    }

    fn of(machines: &[Machine], near: &Path, now_ms: i64) -> Self {
        let all = machines.iter().flat_map(|machine| {
            let mains = machine.is.mains();
            mains.filter_map(move |session| Main::of(machine, session, near, now_ms))
        });
        let mut all: Vec<Main> = all.collect();
        all.sort_by_key(|main| (!main.is_near, std::cmp::Reverse(main.at_ms)));
        Self(all)
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The session that `word` means: as much of what it works on or of its id as tells it from the
    /// others, behind its machine where somebody likes. `None`: none of them.
    pub(super) fn named(&self, word: &str) -> Result<Option<Way>, CliError> {
        let (machine, name) = word
            .split_once('/')
            .map_or((None, word), |(machine, name)| (Some(machine.trim()), name));
        let mut fits = meant(&self.0, |main| &main.called, &slug(name));
        fits.retain(|main| machine.is_none_or(|machine| main.is_on(machine)));
        match fits.as_slice() {
            [] => Ok(None),
            [one] => match &one.away {
                Some(why) => Err(CliError::usage(why.as_str())),
                None => Ok(Some(one.way())),
            },
            many => {
                let all: Vec<String> = many.iter().map(|main| main.whole_name()).collect();
                let more = format!("{word} may be {}.", all.join(" or "));
                Err(CliError::usage(more))
            }
        }
    }

    /// Each in its columns; `marks` says how a cut is shown.
    pub(super) fn rows(&self, marks: &Marks, now_ms: i64) -> Vec<Row> {
        let titles = wide(&self.0, |main| &main.title, TITLE);
        let projects = wide(&self.0, |main| &main.project, PROJECT);
        let machines = wide(&self.0, |main| &main.machine, MACHINE);
        let row = |main: &Main| {
            let since = since(main.at_ms, now_ms).unwrap_or_default();
            Row {
                text: format!(
                    "{}  {}  {}  {:<7}  {since}",
                    fit(&main.title, titles, marks),
                    fit(&main.project, projects, marks),
                    fit(&main.machine, machines, marks),
                    main.state,
                ),
                short: main.title.clone(),
                locked: main.away.clone(),
            }
        };
        self.0.iter().map(row).collect()
    }

    /// The one that the person picks; `None` when they leave it.
    pub(super) fn picked(&self, io: &mut Io<'_>, marks: &Marks) -> Option<Way> {
        let mut pick = Pick::new("Which session?", self.rows(marks, now_ms()));
        let taken = run(&mut pick, io).ok().flatten()?;
        self.0.get(taken).map(Main::way)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::model::view::ASCII;

    const NOW: i64 = 1_800_000_000_000;

    fn session(id: &str, title: &str, cwd: &str, minutes: i64) -> Value {
        json!({
            "opened": { "format": 1, "version": "1", "id": id, "root": id, "machine": "m",
                "cwd": cwd, "harness": "native" },
            "now": { "state": "idle", "title": title, "at_ms": NOW - minutes * 60_000 },
        })
    }

    fn listed() -> Listed {
        let mut child = session("cccc1", "Look for dates", "/w/parser", 1);
        child["opened"]["parent"] = json!("aaaa1");
        let here = [
            session("aaaa1", "Read dates", "/w/parser", 90),
            session("aaaa2", "", "/w/parser", 1),
            session("aaaa3", "Count words", "/w/site", 5),
            child,
        ];
        let there = [session("bbbb1", "Read dates", "/x/site", 3)];
        let off = [session("dddd1", "Train it", "/x/model", 200)];
        let all = json!({ "machines": [
            { "id": "1", "label": "den", "me": true, "up": true, "is": { "teams": here } },
            { "id": "2", "label": "lab", "up": true, "is": { "teams": there } },
            { "id": "3", "label": "hall", "up": false, "seen_ms": NOW - 3 * 3_600_000,
              "is": { "teams": off } },
        ]});
        Listed::of(&roster::of(&all), Path::new("/w/parser"), NOW)
    }

    #[test]
    fn this_folder_s_sessions_come_first_and_then_every_machine_s_by_their_last_sign() {
        let rows = listed().rows(&ASCII, NOW);
        let text: Vec<&str> = rows.iter().map(|row| row.text.as_str()).collect();
        let expected = [
            "Read dates   parser  den   idle     90 min",
            "Read dates   site    lab   idle     3 min",
            "Count words  site    den   idle     5 min",
            "Train it     model   hall  idle     3 h",
        ];
        assert_eq!(text, expected);
        let locked: Vec<&Row> = rows.iter().filter(|row| row.locked.is_some()).collect();
        assert_eq!(locked.len(), 1);
        let why = "hall has been away for 3 h, and the session works there.";
        assert_eq!(locked[0].locked.as_deref(), Some(why));
    }

    #[test]
    fn a_name_means_one_session_or_says_which_it_may_be() {
        let all = listed();
        let way = |machine: Option<&str>, id: &str| Way {
            machine: machine.map(str::to_owned),
            id: id.into(),
        };
        let named = |word: &str| all.named(word).map_err(|error| error.message);
        assert_eq!(named("count"), Ok(Some(way(None, "aaaa3"))));
        assert_eq!(named("Count words"), Ok(Some(way(None, "aaaa3"))));
        assert_eq!(named("LAB/read"), Ok(Some(way(Some("lab"), "bbbb1"))));
        assert_eq!(named("bbbb"), Ok(Some(way(Some("lab"), "bbbb1"))));
        assert_eq!(named("cccc1"), Ok(None), "a child belongs to its lead");
        assert_eq!(named("lab/count"), Ok(None));
        let two = "read may be den/aaaa1 or lab/bbbb1.";
        assert_eq!(named("read"), Err(two.to_owned()));
        let off = "hall has been away for 3 h, and the session works there.";
        assert_eq!(named("train"), Err(off.to_owned()));
    }
}
