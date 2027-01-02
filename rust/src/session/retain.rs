//! How long a session is kept: its log and what its files were for 90 days after its last event,
//! what its commands printed for 7. Run when the daemon starts and when a session is opened.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::container::Room;
use super::event::Opened;
use super::log;
use super::pile::Piles;
use crate::model::paths::Home;

const DAY: Duration = Duration::from_hours(24);
/// A log, and what rewinding needs.
pub const LOGS: Duration = DAY.saturating_mul(90);
/// The whole of what a command printed. What was shown of it stays in the log.
pub const OUTPUTS: Duration = DAY.saturating_mul(7);

/// What went.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Gone {
    pub sessions: usize,
    pub outputs: usize,
    /// Where the sessions worked.
    pub folders: Vec<PathBuf>,
}

/// How long ago something was written to the file; `None` where that cannot be told, so that it stays.
fn age(path: &Path, now: SystemTime) -> Option<Duration> {
    let at = fs::metadata(path).ok()?.modified().ok()?;
    now.duration_since(at).ok()
}

/// The sessions' folders.
fn folders(home: &Home) -> Vec<PathBuf> {
    let all = fs::read_dir(home.sessions())
        .into_iter()
        .flatten()
        .flatten();
    all.map(|entry| entry.path())
        .filter(|path| path.join(log::LOG).is_file())
        .collect()
}

/// Whether the log is one the house keeps of a project: what a person undid there is not to be
/// learned again, however long ago it was.
fn is_house(opened: &Opened) -> bool {
    opened.harness == crate::house::HARNESS
}

/// Remove what is older than it is kept. A session at work stays, whatever its age.
pub fn prune(home: &Home, now: SystemTime) -> Gone {
    let mut gone = Gone::default();
    for dir in folders(home) {
        let is_old = age(&dir.join(log::LOG), now).is_some_and(|age| age > LOGS);
        let opened = log::ends(&dir, 0).ok().map(|(opened, _)| opened);
        if is_old && !log::is_live(&dir) && !opened.as_ref().is_some_and(is_house) {
            match fs::remove_dir_all(&dir) {
                Ok(()) => {
                    gone.sessions += 1;
                    gone.folders.extend(opened.map(|opened| opened.cwd));
                    let id = dir.file_name().unwrap_or_default().to_string_lossy();
                    Room::forget(home, &id.as_ref().into());
                }
                Err(error) => tracing::warn!(%error, "an old session could not be removed"),
            }
            continue;
        }
        let old = |path: &Path| age(path, now).is_some_and(|age| age > OUTPUTS);
        match Piles::of(&dir).forget_outputs(old) {
            Ok(outputs) => gone.outputs += outputs,
            Err(error) => tracing::warn!(%error, "old outputs could not be removed"),
        }
    }
    gone
}

/// The bytes that all sessions take.
#[must_use]
pub fn size(home: &Home) -> u64 {
    fn of(dir: &Path) -> io::Result<u64> {
        let mut sum = 0;
        for entry in fs::read_dir(dir)?.flatten() {
            let kind = entry.file_type()?;
            sum += if kind.is_dir() {
                of(&entry.path()).unwrap_or(0)
            } else {
                entry.metadata().map_or(0, |m| m.len())
            };
        }
        Ok(sum)
    }
    of(&home.sessions()).unwrap_or(0)
}

/// The number of an output, which is its file's name.
#[must_use]
pub(super) fn number(name: &OsStr) -> Option<u64> {
    name.to_str()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use serde_json::json;

    use super::*;
    use crate::session::log::Writer;

    fn begin(home: &Home, id: &str, harness: &str) -> Writer {
        let opened: Opened = serde_json::from_value(json!({
            "format": 1, "version": "1", "id": id, "root": id, "machine": "here",
            "cwd": "/work", "harness": harness,
        }))
        .unwrap();
        Writer::open(home, opened).unwrap()
    }

    fn aged(path: &Path, days: u32) {
        let at = crate::model::time::system() - DAY * days;
        let file = fs::File::options().append(true).open(path).unwrap();
        file.set_modified(at).unwrap();
    }

    #[test]
    fn old_sessions_go_and_those_at_work_or_of_the_house_stay() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        for (id, harness, days) in [
            ("old", "native", 91),
            ("new", "native", 89),
            ("house", crate::house::HARNESS, 400),
            ("busy", "native", 400),
        ] {
            let writer = begin(&home, id, harness);
            aged(&writer.dir().join(log::LOG), days);
        }
        let busy = Writer::resume(&home, &"busy".into()).unwrap();
        aged(&busy.dir().join(log::LOG), 400);
        // The record of a running program lies beside the folders.
        fs::write(home.sessions().join("77.json"), "{}").unwrap();
        let gone = prune(&home, crate::model::time::system());
        assert_eq!((gone.sessions, gone.outputs), (1, 0));
        let mut left: Vec<String> = fs::read_dir(home.sessions())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["77.json", "busy", "house", "new"]);
    }

    #[test]
    fn an_old_output_goes_its_number_is_not_given_again_and_file_versions_stay() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let writer = begin(&home, "s", "native");
        let piles = writer.piles();
        let version = piles.keep(b"what a file was").unwrap();
        aged(&piles.path(&version).unwrap(), 8);
        for days in [8, 6, 8] {
            let (pile, mut file) = piles.grow().unwrap();
            file.write_all(b"printed").unwrap();
            aged(&piles.path(&pile).unwrap(), days);
        }
        assert_eq!(size(&home), {
            let log = fs::metadata(writer.dir().join(log::LOG)).unwrap().len();
            let lock = fs::metadata(writer.dir().join("writer.pid")).unwrap().len();
            log + lock + 15 + 3 * 7
        });
        assert_eq!(prune(&home, crate::model::time::system()).outputs, 2);
        assert!(piles.read(&"1".into(), 0, 9).is_err());
        assert_eq!(piles.read(&"2".into(), 0, 9).unwrap(), b"printed");
        assert_eq!(piles.read(&version, 0, 99).unwrap(), b"what a file was");
        // What the log calls #3 is gone, and must never be something else.
        assert_eq!(piles.grow().unwrap().0.as_str(), "4");
        assert_eq!(prune(&home, crate::model::time::system()).outputs, 0);
    }
}
