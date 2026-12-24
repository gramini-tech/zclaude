//! The files of a session: what the model has seen of each, so that it learns when somebody else
//! changed one; and the one way in which a file is read to be changed, and written.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use similar::{ChangeTag, TextDiff};

/// A file larger than this is never changed by us, and read by range only.
pub const LARGE: u64 = 10 * 1024 * 1024;
/// The text of a file up to this size is remembered, to show what changed in it.
const REMEMBERED: u64 = 256 * 1024;
/// And of all files together: the oldest are forgotten first.
const REMEMBERED_ALL: usize = 4 * 1024 * 1024;
/// What is shown of one change at most.
const CHANGE_SHOWN: usize = 2 * 1024;

/// Whether a file could have changed since: its size and time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    len: u64,
    at: Option<SystemTime>,
}

impl Stamp {
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path)
            .ok()
            .filter(std::fs::Metadata::is_file)?;
        Some(Self {
            len: meta.len(),
            at: meta.modified().ok(),
        })
    }

    #[must_use]
    pub const fn size(&self) -> u64 {
        self.len
    }
}

#[derive(Debug)]
struct Seen {
    stamp: Option<Stamp>,
    /// Not kept for a large file, or one that was forgotten.
    text: Option<Arc<str>>,
    /// Which of them was seen last.
    turn: u64,
}

/// What the model has seen.
#[derive(Debug, Default)]
pub struct Files {
    seen: Mutex<BTreeMap<PathBuf, Seen>>,
    /// Those in which a replacement found nothing since they were seen.
    missed: Mutex<BTreeSet<PathBuf>>,
    /// Those that were read since somebody last asked.
    fresh: Mutex<BTreeSet<PathBuf>>,
}

/// How a file that was seen stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Since {
    NeverSeen,
    Same,
    /// The lines that changed, when what was seen is still known.
    Changed(Option<String>),
}

impl Files {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<PathBuf, Seen>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The model knows this file as it is now.
    pub fn saw(&self, path: &Path) {
        let stamp = Stamp::of(path);
        let text = stamp
            .filter(|s| s.len <= REMEMBERED)
            .and_then(|_| std::fs::read_to_string(path).ok())
            .map(Arc::from);
        let mut seen = self.lock();
        let turn = seen.values().map(|s| s.turn).max().unwrap_or(0) + 1;
        seen.insert(path.to_owned(), Seen { stamp, text, turn });
        self.missed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(path);
        self.fresh
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_owned());
        let size = |seen: &BTreeMap<PathBuf, Seen>| -> usize {
            seen.values()
                .filter_map(|s| Some(s.text.as_ref()?.len()))
                .sum()
        };
        while size(&seen) > REMEMBERED_ALL {
            let oldest = seen
                .values_mut()
                .filter(|s| s.text.is_some())
                .min_by_key(|s| s.turn);
            let Some(oldest) = oldest else { break };
            oldest.text = None;
        }
    }

    /// The files read since this was last called.
    pub fn fresh(&self) -> BTreeSet<PathBuf> {
        std::mem::take(&mut *self.fresh.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Note that a replacement in `path` found nothing. Whether that is the second time since the
    /// model saw it.
    pub fn missed_before(&self, path: &Path) -> bool {
        !self
            .missed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_owned())
    }

    /// Whether somebody changed `path` after the model saw it.
    #[must_use]
    pub fn since(&self, path: &Path) -> Since {
        let now = Stamp::of(path);
        let (stamp, text) = match self.lock().get(path) {
            None => return Since::NeverSeen,
            Some(seen) => (seen.stamp, seen.text.clone()),
        };
        if stamp == now {
            return Since::Same;
        }
        let Some(before) = text else {
            return Since::Changed(None);
        };
        let after = std::fs::read_to_string(path).unwrap_or_default();
        if *before == *after && now.is_some() {
            if let Some(seen) = self.lock().get_mut(path) {
                seen.stamp = now;
            }
            return Since::Same;
        }
        Since::Changed(Some(changed_lines(&before, &after)))
    }

    /// The files that changed since the model saw them, each with its changed lines. It knows
    /// them from here on.
    pub fn news(&self) -> Vec<(PathBuf, Option<String>)> {
        let paths: Vec<PathBuf> = self.lock().keys().cloned().collect();
        let mut news = Vec::new();
        for path in paths {
            if let Since::Changed(lines) = self.since(&path) {
                if path.exists() {
                    self.saw(&path);
                } else {
                    self.lock().remove(&path);
                }
                news.push((path, lines));
            }
        }
        news
    }
}

/// The lines that differ, as `12- old` and `12+ new`, numbered in the file as it is now.
#[must_use]
pub fn changed_lines(before: &str, after: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let mut line = 1;
    let diff = TextDiff::from_lines(before, after);
    let mut left = 0;
    for change in diff.iter_all_changes() {
        let sign = match change.tag() {
            ChangeTag::Equal => {
                line += 1;
                continue;
            }
            ChangeTag::Delete => '-',
            ChangeTag::Insert => '+',
        };
        if out.len() < CHANGE_SHOWN {
            let text: String = change.value().trim_end().chars().take(200).collect();
            let _ = writeln!(out, "{line}{sign} {text}");
        } else {
            left += 1;
        }
        if sign == '+' {
            line += 1;
        }
    }
    if left > 0 {
        let _ = writeln!(out, "[{left} more changed lines]");
    }
    out
}

/// How many lines were added and removed.
#[must_use]
pub fn counts(before: &str, after: &str) -> (u32, u32) {
    let diff = TextDiff::from_lines(before, after);
    diff.iter_all_changes()
        .fold((0, 0), |(added, removed), change| match change.tag() {
            ChangeTag::Insert => (added + 1, removed),
            ChangeTag::Delete => (added, removed + 1),
            ChangeTag::Equal => (added, removed),
        })
}

/// A file's text with what an editor keeps apart from it: a mark at its start, and line ends of
/// two bytes. Both are put back when it is written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Text {
    pub text: String,
    mark: bool,
    crlf: bool,
}

impl Text {
    /// `None` when it is not UTF-8.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        let (mark, text) = match text.strip_prefix('\u{feff}') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let pairs = text.matches("\r\n").count();
        // One with both kinds of line ends is taken as it is.
        let crlf = pairs > 0 && pairs == text.matches('\n').count();
        Some(Self {
            text: if crlf {
                text.replace("\r\n", "\n")
            } else {
                text.to_owned()
            },
            mark,
            crlf,
        })
    }

    #[must_use]
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = String::new();
        if self.mark {
            out.push('\u{feff}');
        }
        if self.crlf {
            out.push_str(&self.text.replace("\r\n", "\n").replace('\n', "\r\n"));
        } else {
            out.push_str(&self.text);
        }
        out.into_bytes()
    }
}

/// Replace `path` by `bytes` in one step: nobody ever reads half of it. What it may be used for
/// (its mode) stays.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let staged = folder.join(format!(".{name}.cdeck-{}", std::process::id()));
    let result = std::fs::write(&staged, bytes)
        .and_then(|()| match std::fs::metadata(path) {
            Ok(meta) => std::fs::set_permissions(&staged, meta.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| std::fs::rename(&staged, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_by_somebody_else_is_told_once_with_its_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let files = Files::default();
        assert_eq!(files.since(&path), Since::NeverSeen);
        files.saw(&path);
        assert_eq!(files.since(&path), Since::Same);
        assert_eq!(files.news(), vec![]);
        std::fs::write(&path, "one\n2\nthree\nfour\n").unwrap();
        let lines = "2- two\n2+ 2\n4+ four\n".to_owned();
        assert_eq!(files.news(), vec![(path.clone(), Some(lines))]);
        assert_eq!(files.news(), vec![]);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(files.news().len(), 1);
        assert_eq!(files.news(), vec![]);
    }

    #[test]
    fn what_an_editor_keeps_apart_comes_back() {
        for bytes in ["\u{feff}a\r\nb\r\n", "a\nb", "a\r\nb\n", ""] {
            assert_eq!(
                Text::of(bytes.as_bytes()).unwrap().bytes(),
                bytes.as_bytes()
            );
        }
        assert_eq!(Text::of("a\r\nb\r\n".as_bytes()).unwrap().text, "a\nb\n");
        assert!(Text::of(&[0xff, 0xfe]).is_none());
    }
}
