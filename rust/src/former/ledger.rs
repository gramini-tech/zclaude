//! The old version kept its ledger in one file and eight rotated ones. Their rows go to the days
//! they belong to, once, when the daemon starts: what was spent this month counts on.

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::router::ledger;

/// Move the old files' rows over; nothing where there are none, or another start did it.
pub fn take_in(home: &Path) -> io::Result<()> {
    let router = home.join("router");
    let old: Vec<PathBuf> = (1..=8)
        .rev()
        .map(|at| format!("ledger.jsonl.{at}"))
        .chain(["ledger.jsonl".to_owned()])
        .map(|name| router.join(name))
        .filter(|path| path.is_file())
        .collect();
    let folder = ledger::folder(home);
    if old.is_empty() {
        return Ok(());
    }
    if folder.exists() {
        // Someone went back to the old version and came again: what it wrote is newer than ours.
        let last = ledger::newest_first(home).next();
        let after = last.as_ref().map_or(0, ledger::at_of);
        for (name, text) in by_day(home, &old, after)? {
            ledger::open_append(&folder.join(name))?.write_all(text.as_bytes())?;
        }
    } else {
        // Made beside its place and renamed, so a start that is cut off begins again.
        let made = router.join("ledger.new");
        match std::fs::remove_dir_all(&made) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        ledger::make_private_dir(&made)?;
        for (name, text) in by_day(home, &old, 0)? {
            crate::model::store::write_text_atomic(&made.join(name), &text, 0o600)?;
        }
        std::fs::rename(&made, &folder)?;
    }
    old.iter().try_for_each(std::fs::remove_file)
}

/// The rows from after this time by the name of their day's file, in the order they were written.
fn by_day(
    home: &Path,
    old: &[PathBuf],
    after_ms: u64,
) -> io::Result<BTreeMap<std::ffi::OsString, String>> {
    let mut days: BTreeMap<std::ffi::OsString, String> = BTreeMap::new();
    for path in old {
        for line in std::fs::read_to_string(path)?.lines() {
            let Ok(row) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if ledger::at_of(&row) <= after_ms {
                continue;
            }
            let day = ledger::path_of(home, ledger::at_of(&row));
            let Some(name) = day.file_name() else {
                continue;
            };
            let text = days.entry(name.to_owned()).or_default();
            text.push_str(line);
            text.push('\n');
        }
    }
    Ok(days)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_files_rows_go_to_their_days_once() {
        const NOON: u64 = 1_798_200_000_000;
        const DAY: u64 = 86_400_000;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        take_in(home).unwrap();
        assert!(!home.join("router").exists());
        let router = home.join("router");
        std::fs::create_dir_all(router.join("ledger.new")).unwrap();
        std::fs::write(router.join("ledger.new/half"), "").unwrap();
        let rows = |all: &[u64]| -> String {
            let line = |at: &u64| format!("{{\"at\":{at}}}\n");
            all.iter().map(line).collect()
        };
        std::fs::write(router.join("ledger.jsonl.2"), rows(&[NOON - DAY, NOON])).unwrap();
        std::fs::write(router.join("ledger.jsonl"), rows(&[NOON + 1]) + "torn").unwrap();
        take_in(home).unwrap();
        let ats = || -> Vec<u64> {
            let all = ledger::since(home, 0, |_| true);
            all.iter().map(ledger::at_of).collect()
        };
        assert_eq!(ats(), [NOON - DAY, NOON, NOON + 1]);
        assert_eq!(std::fs::read_dir(&router).unwrap().count(), 1);
        // Cut off after the rename, or the old version ran again: what is there already is not
        // counted twice, and what is newer is taken.
        let again = rows(&[NOON, NOON + 1, NOON + 2, NOON + DAY]);
        std::fs::write(router.join("ledger.jsonl"), again).unwrap();
        take_in(home).unwrap();
        assert_eq!(ats(), [NOON - DAY, NOON, NOON + 1, NOON + 2, NOON + DAY]);
        assert!(!router.join("ledger.jsonl").exists());
    }
}
