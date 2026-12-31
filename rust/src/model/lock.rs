//! Directory locks, the protocol Node's cdeck, `proper-lockfile` and Claude
//! Code share (src/credentials/locks.js): `mkdir` is the mutex; a holder
//! touches the directory's mtime every 3 s; a lock older than its staleness is
//! taken over; a live one is waited for, never stolen.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// Touch faster than the smallest staleness any peer uses (the usage lock goes stale at 5 s).
const TOUCH: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_millis(250);

/// The locks cdeck takes, with Node's staleness and wait (formats spec 0.4).
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub stale: Duration,
    pub timeout: Duration,
}

impl Policy {
    /// `credentials.lock`: around every token refresh and its fan-out write.
    pub const CREDENTIALS: Self = Self {
        stale: Duration::from_secs(60),
        timeout: Duration::from_secs(9),
    };
    /// `usage.json.lock`: around the usage cache's read-modify-write.
    pub const USAGE: Self = Self {
        stale: Duration::from_secs(5),
        timeout: Duration::from_secs(2),
    };
    /// `fleet/lock`: around each change of this machine's copy of the store.
    pub const STORE: Self = Self {
        stale: Duration::from_secs(20),
        timeout: Duration::from_secs(10),
    };
    /// `fleet/mirror.lock`: while this machine's accounts and the store are made the same.
    pub const MIRROR: Self = Self {
        stale: Duration::from_secs(120),
        timeout: Duration::from_secs(30),
    };
    /// `sync/lock`: one sync round.
    pub const SYNC: Self = Self {
        stale: Duration::from_secs(120),
        timeout: Duration::from_secs(30),
    };
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("{0} is held by another process; try again in a moment")]
    Busy(PathBuf),
    #[error("could not take {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
}

/// A held lock: touched while it lives, removed when dropped.
#[derive(Debug)]
pub struct Lock {
    dir: PathBuf,
    stop: Arc<AtomicBool>,
    toucher: Option<thread::JoinHandle<()>>,
}

impl Lock {
    pub fn acquire(dir: &Path, policy: Policy) -> Result<Self, LockError> {
        let io = |source| LockError::Io {
            path: dir.to_owned(),
            source,
        };
        let deadline = Instant::now() + policy.timeout;
        let mut made_parent = false;
        loop {
            match fs::create_dir(dir) {
                Ok(()) => break,
                Err(error) if error.kind() == io::ErrorKind::NotFound && !made_parent => {
                    made_parent = true;
                    if let Some(parent) = dir.parent() {
                        fs::create_dir_all(parent).map_err(io)?;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if age(dir).is_some_and(|age| age > policy.stale) {
                        tracing::warn!(dir = %dir.display(), "taking over a stale lock");
                        let _ = fs::remove_dir_all(dir);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(LockError::Busy(dir.to_owned()));
                    }
                    thread::sleep(RETRY);
                }
                Err(error) => return Err(io(error)),
            }
        }
        let stop = Arc::new(AtomicBool::new(false));
        let toucher = {
            let (dir, stop) = (dir.to_owned(), Arc::clone(&stop));
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    thread::park_timeout(TOUCH);
                    if !stop.load(Ordering::Relaxed) {
                        touch(&dir);
                    }
                }
            })
        };
        Ok(Self {
            dir: dir.to_owned(),
            stop,
            toucher: Some(toucher),
        })
    }
}

/// Whether someone holds the lock at `dir` now (one gone stale is nobody's).
#[must_use]
pub fn held(dir: &Path, policy: Policy) -> bool {
    age(dir).is_some_and(|age| age <= policy.stale)
}

impl Drop for Lock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(toucher) = self.toucher.take() {
            toucher.thread().unpark();
            let _ = toucher.join();
        }
        if let Err(error) = fs::remove_dir_all(&self.dir) {
            tracing::warn!(dir = %self.dir.display(), %error, "lock not removed");
        }
    }
}

fn age(dir: &Path) -> Option<Duration> {
    let modified = fs::metadata(dir).ok()?.modified().ok()?;
    crate::model::time::system().duration_since(modified).ok()
}

fn touch(dir: &Path) {
    let _ = changed_at(dir, crate::model::time::system());
}

/// Say when a folder last changed.
fn changed_at(dir: &Path, when: SystemTime) -> io::Result<()> {
    #[cfg(unix)]
    let folder = fs::File::open(dir)?;
    // Windows opens a folder only when it is told that one is meant, and changes its times only
    // through what was opened for that.
    #[cfg(windows)]
    let folder = {
        use std::os::windows::fs::OpenOptionsExt as _;
        const WRITE_ATTRIBUTES: u32 = 0x0100;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let mut options = fs::OpenOptions::new();
        options.access_mode(WRITE_ATTRIBUTES);
        options.custom_flags(BACKUP_SEMANTICS).open(dir)?
    };
    folder.set_modified(when)
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUICK: Policy = Policy {
        stale: Duration::from_secs(60),
        timeout: Duration::from_millis(300),
    };

    #[test]
    fn excludes_a_second_holder_until_the_first_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("deep/usage.json.lock");
        let held = Lock::acquire(&lock, QUICK).unwrap();
        assert!(
            lock.is_dir(),
            "the parent was made and the lock is a directory"
        );
        assert!(matches!(
            Lock::acquire(&lock, QUICK),
            Err(LockError::Busy(_))
        ));
        drop(held);
        assert!(!lock.exists(), "released on drop");
        assert!(Lock::acquire(&lock, QUICK).is_ok());
    }

    #[test]
    fn takes_over_a_lock_older_than_its_staleness() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("credentials.lock");
        fs::create_dir(&lock).unwrap();
        let old = crate::model::time::system() - Duration::from_secs(120);
        changed_at(&lock, old).unwrap();
        assert!(
            Lock::acquire(&lock, QUICK).is_ok(),
            "a dead holder's lock is taken over"
        );
    }

    #[test]
    fn keeps_its_own_lock_fresh_while_held() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("l");
        let _held = Lock::acquire(&lock, QUICK).unwrap();
        let old = crate::model::time::system() - Duration::from_secs(30);
        changed_at(&lock, old).unwrap();
        thread::sleep(TOUCH + Duration::from_millis(400));
        assert!(
            age(&lock).unwrap() < Duration::from_secs(2),
            "touched within the interval"
        );
    }
}
