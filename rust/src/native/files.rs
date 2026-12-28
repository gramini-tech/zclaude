//! The files of a session: what the model has seen of each, so that it learns when somebody else
//! changed one; and the one way in which a file is read to be changed, and written.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use similar::algorithms::myers;
use similar::algorithms::{DiffHook, Replace};

/// A file larger than this is never changed by us, and read by range only.
pub const LARGE: u64 = 10 * 1024 * 1024;
/// The text of a file up to this size is remembered, to show what changed in it.
const REMEMBERED: u64 = 256 * 1024;
/// And of all files together: the oldest are forgotten first.
const REMEMBERED_ALL: usize = 4 * 1024 * 1024;
/// What is shown of one change at most.
const CHANGE_SHOWN: usize = 2 * 1024;
/// How long two texts are compared before the rest counts as rewritten.
const DIFF_LIMIT: Duration = Duration::from_millis(500);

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
    /// Those that a command of the session wrote to since they were seen.
    ours: Mutex<BTreeSet<PathBuf>>,
}

/// A file that changed since the model saw it.
#[derive(Debug, PartialEq, Eq)]
pub struct News {
    pub path: PathBuf,
    /// The changed lines, when what was seen is still known.
    pub lines: Option<String>,
    /// Whether a command of the session did it.
    pub is_ours: bool,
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

    /// The one file of those seen that has `text` in it now.
    #[must_use]
    pub fn only_with(&self, text: &str) -> Option<PathBuf> {
        if text.trim().is_empty() {
            return None;
        }
        let paths: Vec<PathBuf> = self.lock().keys().cloned().collect();
        let mut with = paths.into_iter().filter(|path| {
            Stamp::of(path).is_some_and(|stamp| stamp.len <= REMEMBERED)
                && std::fs::read_to_string(path).is_ok_and(|all| all.contains(text))
        });
        with.next().filter(|_| with.next().is_none())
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

    /// A command of the session ran since `start`: what is different from what was seen, and was
    /// written in that time or is gone, is its work.
    pub fn ran_since(&self, start: SystemTime) {
        // Linux stamps a file with the time of the last clock tick.
        let start = start - Duration::from_millis(20);
        let seen = self.lock();
        let changed = seen.iter().filter(|(path, seen)| {
            let now = Stamp::of(path);
            now != seen.stamp && now.is_none_or(|n| n.at.is_none_or(|at| at >= start))
        });
        let changed = changed.map(|(path, _)| path.clone());
        self.ours
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(changed);
    }

    /// The files that changed since the model saw them, each with its changed lines. It knows
    /// them from here on.
    pub fn news(&self) -> Vec<News> {
        let ours = std::mem::take(&mut *self.ours.lock().unwrap_or_else(PoisonError::into_inner));
        let paths: Vec<PathBuf> = self.lock().keys().cloned().collect();
        let mut news = Vec::new();
        for path in paths {
            if let Since::Changed(lines) = self.since(&path) {
                if path.exists() {
                    self.saw(&path);
                } else {
                    self.lock().remove(&path);
                }
                let is_ours = ours.contains(&path);
                news.push(News {
                    path,
                    lines,
                    is_ours,
                });
            }
        }
        news
    }
}

/// A line that only one of two texts has.
pub(crate) struct Changed<'a> {
    pub text: &'a str,
    pub is_new: bool,
    /// Where it is, or was, counted in the new text from 1.
    pub line: usize,
}

/// Collects what differs, as indexes into the lines of either text.
#[derive(Default)]
struct Differs(Vec<(bool, usize, usize)>);

impl DiffHook for Differs {
    type Error = std::convert::Infallible;

    fn delete(&mut self, old: usize, len: usize, new: usize) -> Result<(), Self::Error> {
        self.0.extend((old..old + len).map(|n| (false, n, new + 1)));
        Ok(())
    }

    fn insert(&mut self, _: usize, new: usize, len: usize) -> Result<(), Self::Error> {
        self.0.extend((new..new + len).map(|n| (true, n, n + 1)));
        Ok(())
    }
}

/// One algorithm on numbered lines: the crate's own way to compare texts brings all of them
/// along, a third of a megabyte.
pub(crate) fn differs<'a>(before: &'a str, after: &'a str) -> Vec<Changed<'a>> {
    let mut known: HashMap<&str, u32> = HashMap::new();
    let mut numbered = |text: &'a str| -> (Vec<&'a str>, Vec<u32>) {
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let numbers = lines.iter().map(|line| {
            let next = u32::try_from(known.len()).unwrap_or(u32::MAX);
            *known.entry(line).or_insert(next)
        });
        let numbers = numbers.collect();
        (lines, numbers)
    };
    let (old, old_numbers) = numbered(before);
    let (new, new_numbers) = numbered(after);
    // What stands for something else comes right after it.
    let mut found = Replace::new(Differs::default());
    let Ok(()) = myers::diff_deadline_raw(
        &mut found,
        &*old_numbers,
        0..old.len(),
        &*new_numbers,
        0..new.len(),
        Some(Instant::now() + DIFF_LIMIT),
    );
    let changed = found
        .into_inner()
        .0
        .into_iter()
        .filter_map(|(is_new, n, line)| {
            let text = if is_new { new.get(n) } else { old.get(n) };
            Some(Changed {
                text: text?,
                is_new,
                line,
            })
        });
    changed.collect()
}

/// The lines that differ, as `12- old` and `12+ new`, numbered in the file as it is now.
#[must_use]
pub fn changed_lines(before: &str, after: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let mut left = 0;
    for change in differs(before, after) {
        if out.len() < CHANGE_SHOWN {
            let text: String = change.text.trim_end().chars().take(200).collect();
            let sign = if change.is_new { '+' } else { '-' };
            let _ = writeln!(out, "{}{sign} {text}", change.line);
        } else {
            left += 1;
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
    let changed = differs(before, after);
    let added = changed.iter().filter(|c| c.is_new).count();
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    (count(added), count(changed.len() - added))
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
/// (its mode) stays. `path` has its links resolved; a folder on the way that has become a link
/// since is not followed.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    place::write(path, bytes)
}

/// Remove `path`, with the same care.
pub fn remove(path: &Path) -> io::Result<()> {
    place::remove(path)
}

#[cfg(unix)]
mod place {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io::{self, Write as _};
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};

    use nix::fcntl::{OFlag, open, openat, renameat};
    use nix::sys::stat::Mode;
    use nix::unistd::{UnlinkatFlags, unlinkat};

    /// The folder of `path`, held open: what is done in it happens there, whatever its name
    /// leads to by then.
    fn folder_of(path: &Path) -> io::Result<(File, &OsStr)> {
        let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidInput, why.to_owned());
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(bad("this is no file"));
        };
        let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let opened = File::from(open(folder, flags, Mode::empty())?);
        let is_there = where_is(&opened)?;
        if is_there.as_os_str().eq_ignore_ascii_case(folder) {
            Ok((opened, name))
        } else {
            Err(bad(&format!("its folder leads to {}", is_there.display())))
        }
    }

    #[cfg(target_vendor = "apple")]
    fn where_is(folder: &File) -> io::Result<PathBuf> {
        let mut path = PathBuf::new();
        nix::fcntl::fcntl(folder, nix::fcntl::FcntlArg::F_GETPATH(&mut path))?;
        Ok(path)
    }

    #[cfg(not(target_vendor = "apple"))]
    fn where_is(folder: &File) -> io::Result<PathBuf> {
        use std::os::fd::AsRawFd as _;
        std::fs::read_link(format!("/proc/self/fd/{}", folder.as_raw_fd()))
    }

    pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
        let (folder, name) = folder_of(path)?;
        let mut staged = OsStr::new(".").to_owned();
        staged.push(name);
        staged.push(format!(".cdeck-{}", std::process::id()));
        let _ = unlinkat(&folder, &*staged, UnlinkatFlags::NoRemoveDir);
        let flags = OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_CLOEXEC;
        let mode = Mode::from_bits_truncate(0o666);
        let mut file = File::from(openat(&folder, &*staged, flags, mode)?);
        let as_before = std::fs::metadata(path).map(|meta| meta.permissions().mode());
        let written = file
            .write_all(bytes)
            .and_then(|()| match as_before {
                Ok(mode) => file.set_permissions(std::fs::Permissions::from_mode(mode)),
                Err(_) => Ok(()),
            })
            .and_then(|()| Ok(renameat(&folder, &*staged, &folder, name)?));
        if written.is_err() {
            let _ = unlinkat(&folder, &*staged, UnlinkatFlags::NoRemoveDir);
        }
        written
    }

    pub fn remove(path: &Path) -> io::Result<()> {
        let (folder, name) = folder_of(path)?;
        Ok(unlinkat(&folder, name, UnlinkatFlags::NoRemoveDir)?)
    }
}

#[cfg(not(unix))]
mod place {
    use std::io;
    use std::path::Path;

    pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
        let mut staged = path.as_os_str().to_owned();
        staged.push(format!(".cdeck-{}", std::process::id()));
        let result = std::fs::write(&staged, bytes).and_then(|()| std::fs::rename(&staged, path));
        if result.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        result
    }

    pub fn remove(path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }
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
        let lines = "2- two\n2+ 2\n4+ four\n";
        let told = |lines: &str, is_ours| News {
            path: path.clone(),
            lines: Some(lines.to_owned()),
            is_ours,
        };
        assert_eq!(files.news(), vec![told(lines, false)]);
        assert_eq!(files.news(), vec![]);
        let start = crate::model::time::system();
        std::fs::write(&path, "one\n2\nthree\n").unwrap();
        files.ran_since(start + Duration::from_secs(9));
        assert_eq!(files.news(), vec![told("4- four\n", false)]);
        std::fs::write(&path, "one\n2\n").unwrap();
        files.ran_since(start - Duration::from_secs(9));
        assert_eq!(files.news(), vec![told("3- three\n", true)]);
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

    #[cfg(unix)]
    #[test]
    fn a_folder_that_became_a_link_is_not_followed() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let dir = tempfile::tempdir().unwrap();
        let base = crate::model::spelling::real(dir.path()).unwrap();
        let path = base.join("in/deep/a");
        write(&path, b"1").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
        write(&path, b"2").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o750);
        // Between the look and the write, somebody puts a link in the folder's place.
        std::fs::rename(base.join("in"), base.join("out")).unwrap();
        symlink(base.join("out"), base.join("in")).unwrap();
        assert!(write(&path, b"3").is_err() && remove(&path).is_err());
        assert_eq!(std::fs::read(base.join("out/deep/a")).unwrap(), b"2");
        // A link in the place of the file itself is replaced, and what it names stays.
        symlink(base.join("out/deep/a"), base.join("link")).unwrap();
        write(&base.join("link"), b"4").unwrap();
        assert_eq!(std::fs::read(base.join("out/deep/a")).unwrap(), b"2");
        remove(&base.join("link")).unwrap();
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 2);
    }
}
