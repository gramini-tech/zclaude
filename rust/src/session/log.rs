//! A session's log: `<home>/sessions/<id>/log.jsonl`, one event a line. One process writes it,
//! which a lock on `writer.lock` holds; anybody may read it at any time. The number of an event
//! is given here and nowhere else.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::event::{Body, Event, Opened};
use super::ids::SessionId;
use super::pile::Piles;
use crate::harness::Place;
use crate::model::paths::Home;
use crate::model::pool;

pub const LOG: &str = "log.jsonl";
const LOCK: &str = "writer.lock";
/// Its process id. Windows lets nobody read a file that somebody else has locked.
const HOLDER: &str = "writer.pid";
/// The lock of the process that started the writer's container.
const OUTSIDE: &str = "outside.lock";
/// Where the writer shows the session, when that is not a worker of its own.
const PLACE: &str = "place";
/// Somebody waits for the session, to sit at it.
const WANTED: &str = "wanted";

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    /// Another process has the session open.
    #[error("session {id} is held by process {pid}")]
    Held { id: String, pid: String },
    #[error("there is no session {0}")]
    Missing(String),
    #[error("{0:?} cannot be a session's name")]
    BadName(String),
    #[error("the log of session {id} is broken at line {line}: {why}")]
    Broken { id: String, line: u64, why: String },
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// The folder of a session; the caller has checked the id or gets it from us.
pub fn dir_of(home: &Home, id: &SessionId) -> Result<PathBuf, LogError> {
    if id.is_safe() {
        Ok(home.sessions().join(&id.0))
    } else {
        Err(LogError::BadName(id.0.clone()))
    }
}

/// The one writer of a session.
#[derive(Debug)]
pub struct Writer {
    dir: PathBuf,
    file: File,
    next: u64,
    /// Held as long as the writer lives; the system drops it when the process ends, however.
    lock: File,
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.dir.join(PLACE));
        // Closing it is not enough: a process that is just being started has a copy of it.
        let _ = self.lock.unlock();
    }
}

impl Writer {
    /// Open the session named in `opened`, writing its first line if the log is new. Opening the
    /// same id again goes on with the log that is there.
    pub fn open(home: &Home, opened: Opened) -> Result<Self, LogError> {
        let dir = dir_of(home, &opened.id)?;
        make_private(&dir)?;
        let mut writer = Self::attach(dir, &opened.id)?;
        if writer.next == 1 {
            writer.append(Body::Opened(opened))?;
            writer.file.sync_data()?;
        }
        Ok(writer)
    }

    /// Go on with a session that exists.
    pub fn resume(home: &Home, id: &SessionId) -> Result<Self, LogError> {
        let dir = dir_of(home, id)?;
        if !dir.join(LOG).is_file() {
            return Err(LogError::Missing(id.0.clone()));
        }
        Self::attach(dir, id)
    }

    fn attach(dir: PathBuf, id: &SessionId) -> Result<Self, LogError> {
        let lock = private(&dir.join(LOCK))?;
        if !locked(&lock) {
            return Err(LogError::Held {
                id: id.0.clone(),
                pid: fs::read_to_string(dir.join(HOLDER)).unwrap_or_default(),
            });
        }
        // What the writer before this one left; it is gone when nobody sat there.
        let _ = fs::remove_file(dir.join(PLACE));
        let _ = fs::remove_file(dir.join(WANTED));
        let holder = private(&dir.join(HOLDER))?;
        holder.set_len(0)?;
        (&holder).write_all(std::process::id().to_string().as_bytes())?;
        let mut file = private(&dir.join(LOG))?;
        let next = drop_torn_line(&mut file, id)? + 1;
        file.seek(SeekFrom::End(0))?;
        Ok(Self {
            dir,
            file,
            next,
            lock,
        })
    }

    /// Write what happened. It is out of this process when this returns; [`Journal::settled`] waits
    /// for the disk.
    ///
    /// [`Journal::settled`]: super::journal::Journal::settled
    pub fn append(&mut self, body: Body) -> Result<Event, LogError> {
        self.append_timed(body, None)
    }

    pub fn append_timed(&mut self, body: Body, ms: Option<u64>) -> Result<Event, LogError> {
        self.append_at(crate::model::time::now_ms().unsigned_abs(), body, ms)
    }

    /// Write what happened at `at_ms`, which may be long ago: what another program's record says.
    pub fn append_at(
        &mut self,
        at_ms: u64,
        body: Body,
        ms: Option<u64>,
    ) -> Result<Event, LogError> {
        let event = Event {
            seq: self.next,
            at_ms,
            ms,
            body,
        };
        let mut line = serde_json::to_vec(&event).map_err(io::Error::other)?;
        line.push(b'\n');
        let start = self.file.stream_position()?;
        if let Err(error) = self.file.write_all(&line) {
            // A full disk may leave half a line: take it back, so that the log stays whole and the
            // event did not happen.
            let _ = self.file.set_len(start);
            let _ = self.file.seek(SeekFrom::Start(start));
            return Err(error.into());
        }
        self.next += 1;
        Ok(event)
    }

    /// The log itself, for whoever waits until it is on the disk.
    pub fn file(&self) -> Result<File, LogError> {
        Ok(self.file.try_clone()?)
    }

    /// Say that the session is at work in `place`, until this writer is gone.
    pub fn sits_in(&self, place: Place) -> Result<(), LogError> {
        let word = serde_json::to_vec(&place).map_err(io::Error::other)?;
        Ok(private(&self.dir.join(PLACE))?.write_all(&word)?)
    }

    /// Whether to let go of the session as soon as nothing is going on in it.
    #[must_use]
    pub fn is_wanted(&self) -> bool {
        self.dir.join(WANTED).is_file()
    }

    /// The number of the last event.
    #[must_use]
    pub const fn last(&self) -> u64 {
        self.next - 1
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    #[must_use]
    pub fn piles(&self) -> Piles {
        Piles::of(&self.dir)
    }

    /// Everything so far.
    pub fn read(&self) -> Result<Vec<Event>, LogError> {
        read_file(&self.dir.join(LOG), 0)
    }
}

/// Lock it. It can be taken for an instant by who looks whether the session is open, and by a
/// process that was just being started when the last writer was killed; neither is a writer.
fn locked(lock: &File) -> bool {
    for _ in 0..20 {
        if lock.try_lock().is_ok() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

/// Whether some process has the session open now. A dead process holds no lock, so this needs
/// no record that could be stale.
#[must_use]
pub fn is_live(dir: &Path) -> bool {
    [LOCK, OUTSIDE].iter().any(|name| {
        File::open(dir.join(name))
            .is_ok_and(|lock| matches!(lock.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
    })
}

/// Where the session is at work, or would be when something is said to it.
#[must_use]
pub fn place_of(dir: &Path) -> Place {
    let place = || serde_json::from_slice(&fs::read(dir.join(PLACE)).ok()?).ok();
    let place = if is_live(dir) { place() } else { None };
    place.unwrap_or(Place::Headless)
}

/// Whether the last writer sat with a person and did not leave as one does.
#[must_use]
pub fn was_left(dir: &Path) -> bool {
    dir.join(PLACE).is_file() && !is_live(dir)
}

/// Ask the writer of a session to let go of it when it has nothing to do.
pub fn want(home: &Home, id: &SessionId) -> Result<(), LogError> {
    private(&dir_of(home, id)?.join(WANTED))?;
    Ok(())
}

/// Hold a session whose writer is in a container, for as long as the file is kept.
pub fn hold_outside(home: &Home, id: &SessionId) -> Result<File, LogError> {
    let lock = private(&dir_of(home, id)?.join(OUTSIDE))?;
    lock.try_lock().map_err(|_| LogError::Held {
        id: id.0.clone(),
        pid: "of its container".to_owned(),
    })?;
    Ok(lock)
}

/// The events after number `after`, oldest first.
pub fn read(home: &Home, id: &SessionId, after: u64) -> Result<Vec<Event>, LogError> {
    let path = dir_of(home, id)?.join(LOG);
    if !path.is_file() {
        return Err(LogError::Missing(id.0.clone()));
    }
    read_file(&path, after)
}

fn read_file(path: &Path, after: u64) -> Result<Vec<Event>, LogError> {
    pool::holds_its_thread();
    let mut tail = Tail::after(path.to_owned(), after)?;
    let mut events = Vec::new();
    while let Some(event) = tail.event()? {
        events.push(event);
    }
    Ok(events)
}

/// Follows a log from any point: every whole line once, in order, also while it grows.
#[derive(Debug)]
pub struct Tail {
    path: PathBuf,
    reader: BufReader<File>,
    /// The last line taken.
    seq: u64,
    /// Where the next line starts.
    at: u64,
}

impl Tail {
    /// The lines after event `after` of session `id`.
    pub fn of(home: &Home, id: &SessionId, after: u64) -> Result<Self, LogError> {
        let path = dir_of(home, id)?.join(LOG);
        if path.is_file() {
            Self::after(path, after)
        } else {
            Err(LogError::Missing(id.0.clone()))
        }
    }

    fn after(path: PathBuf, after: u64) -> Result<Self, LogError> {
        let reader = BufReader::with_capacity(256 * 1024, File::open(&path)?);
        let mut tail = Self {
            path,
            reader,
            seq: 0,
            at: 0,
        };
        // Line n is event n, so what the caller has already is passed over without being parsed.
        while tail.seq < after && tail.line()?.is_some() {}
        Ok(tail)
    }

    /// The lines after the first `seq`, which take `at` bytes.
    pub fn from(path: &Path, seq: u64, at: u64) -> Result<Self, LogError> {
        let mut reader = BufReader::with_capacity(256 * 1024, File::open(path)?);
        reader.seek(SeekFrom::Start(at))?;
        Ok(Self {
            path: path.to_owned(),
            reader,
            seq,
            at,
        })
    }

    /// Where the next line starts.
    #[must_use]
    pub const fn at(&self) -> u64 {
        self.at
    }

    /// The last event taken.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        self.seq
    }

    /// The next line as it is in the file, without its end; `None` when there is no whole one yet.
    pub fn line(&mut self) -> Result<Option<Vec<u8>>, LogError> {
        let mut line = Vec::new();
        let read = self.reader.read_until(b'\n', &mut line)?;
        if line.pop() != Some(b'\n') {
            // The end, or a line that is not finished (and may be taken back): from its start again.
            if read > 0 {
                self.reader.seek(SeekFrom::Start(self.at))?;
            }
            return Ok(None);
        }
        self.at += read as u64;
        self.seq += 1;
        Ok(Some(line))
    }

    pub fn event(&mut self) -> Result<Option<Event>, LogError> {
        let Some(line) = self.line()? else {
            return Ok(None);
        };
        let event: Event = serde_json::from_slice(&line)
            .map_err(|error| broken(&self.path, self.seq, &error.to_string()))?;
        if event.seq == self.seq {
            Ok(Some(event))
        } else {
            Err(broken(
                &self.path,
                self.seq,
                &format!("it is numbered {}", event.seq),
            ))
        }
    }
}

fn broken(path: &Path, line: u64, why: &str) -> LogError {
    let id = path
        .parent()
        .and_then(Path::file_name)
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    LogError::Broken {
        id,
        line,
        why: why.to_owned(),
    }
}

/// The first event and the last ones, from the log's two ends: enough to list a session without
/// reading all of it. The tail starts at the first whole line in the last `bytes`.
pub fn ends(dir: &Path, bytes: u64) -> Result<(Opened, Vec<Event>), LogError> {
    let path = dir.join(LOG);
    let mut file = File::open(&path)?;
    let mut first = String::new();
    BufReader::new(&file).read_line(&mut first)?;
    let opened: Event =
        serde_json::from_str(&first).map_err(|e| broken(&path, 1, &e.to_string()))?;
    let Body::Opened(opened) = opened.body else {
        return Err(broken(&path, 1, "it does not open the session"));
    };
    let len = file.metadata()?.len();
    let from = len.saturating_sub(bytes);
    file.seek(SeekFrom::Start(from))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    let whole = if from == 0 {
        tail.as_slice()
    } else {
        let start = tail
            .iter()
            .position(|b| *b == b'\n')
            .map_or(tail.len(), |at| at + 1);
        tail.get(start..).unwrap_or_default()
    };
    let events = whole
        .split_inclusive(|b| *b == b'\n')
        .filter(|line| line.last() == Some(&b'\n'))
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect();
    Ok((opened, events))
}

/// Drop a last line that a killed writer did not finish. Answers how many lines are left.
fn drop_torn_line(file: &mut File, id: &SessionId) -> Result<u64, LogError> {
    file.seek(SeekFrom::Start(0))?;
    let mut lines = 0u64;
    let (mut end, mut at) = (0u64, 0u64);
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        for (offset, byte) in buffer.iter().take(read).enumerate() {
            if *byte == b'\n' {
                lines += 1;
                end = at + offset as u64 + 1;
            }
        }
        at += read as u64;
    }
    if end < at {
        tracing::warn!(session = %id, bytes = at - end, "dropped an unfinished last line");
        file.set_len(end)?;
    }
    Ok(lines)
}

pub(super) fn make_private(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// A file only its owner can read, made if it is not there.
pub(super) fn private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
pub(crate) mod testkit {
    use super::super::event::FORMAT;
    use super::*;

    /// What opens session `id` in a test.
    pub fn opened(id: &str) -> Opened {
        Opened {
            format: FORMAT,
            version: "test".into(),
            id: id.into(),
            parent: None,
            root: id.into(),
            moved_from: None,
            machine: "here".into(),
            cwd: "/work".into(),
            harness: "native".into(),
            profile: None,
            tier: None,
            image: None,
            path: None,
            begun: None,
            room: None,
            laid: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::opened;
    use super::*;
    use crate::session::block::Block;
    use crate::session::event::Author;

    fn home() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        (dir, home)
    }

    fn said(text: &str) -> Body {
        Body::Said {
            id: text.into(),
            by: Author::Harness,
            content: vec![Block::text(text)],
        }
    }

    #[test]
    fn who_looks_whether_a_session_is_open_keeps_nobody_from_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        drop(Writer::open(&home, opened("s")).unwrap());
        let look = private(&dir_of(&home, &"s".into()).unwrap().join(LOCK)).unwrap();
        look.try_lock_shared().unwrap();
        let looker = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            drop(look);
        });
        Writer::resume(&home, &"s".into()).unwrap();
        looker.join().unwrap();
    }

    #[test]
    fn events_are_numbered_from_one_and_read_from_any_point() {
        let (_dir, home) = home();
        let mut log = Writer::open(&home, opened("s")).unwrap();
        for n in 0..3 {
            log.append(said(&n.to_string())).unwrap();
        }
        assert_eq!(log.last(), 4);
        let all = read(&home, &"s".into(), 0).unwrap();
        assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(read(&home, &"s".into(), 3).unwrap(), all[3..]);
        assert_eq!(read(&home, &"s".into(), 4).unwrap(), vec![]);
    }

    #[test]
    fn a_session_says_where_it_sits_and_who_waits_for_it() {
        let (_dir, home) = home();
        let log = Writer::open(&home, opened("s")).unwrap();
        let dir = log.dir().to_owned();
        assert_eq!(place_of(&dir), Place::Headless);
        log.sits_in(Place::Terminal).unwrap();
        assert_eq!(place_of(&dir), Place::Terminal);
        assert!(!log.is_wanted());
        want(&home, &"s".into()).unwrap();
        assert!(log.is_wanted());
        drop(log);
        assert!(!was_left(&dir), "it was left as one does");
        // The next one sits elsewhere, and nobody waits for it any more.
        let log = Writer::resume(&home, &"s".into()).unwrap();
        assert!(!log.is_wanted());
        log.sits_in(Place::Terminal).unwrap();
        std::mem::forget(log);
        assert!(!was_left(&dir), "it still holds it");
    }

    #[test]
    fn a_second_writer_is_refused_and_a_dead_one_holds_nothing() {
        let (_dir, home) = home();
        let first = Writer::open(&home, opened("s")).unwrap();
        assert!(is_live(first.dir()));
        let error = Writer::open(&home, opened("s")).unwrap_err();
        assert!(
            matches!(&error, LogError::Held { pid, .. } if *pid == std::process::id().to_string()),
            "{error}"
        );
        let dir = first.dir().to_owned();
        // A process that is being started at that moment has a copy of the lock.
        let copy = first.lock.try_clone().unwrap();
        drop(first);
        assert!(!is_live(&dir));
        drop(copy);
        let mut again = Writer::open(&home, opened("s")).unwrap();
        assert_eq!(
            again.append(said("x")).unwrap().seq,
            2,
            "one first line only"
        );
    }

    #[test]
    fn an_unfinished_last_line_is_dropped_and_its_number_used_again() {
        let (_dir, home) = home();
        let mut log = Writer::open(&home, opened("s")).unwrap();
        log.append(said("a")).unwrap();
        let path = log.dir().join(LOG);
        drop(log);
        let mut bytes = fs::read(&path).unwrap();
        bytes.extend_from_slice(b"{\"seq\":3,\"at_ms\":1,\"ev");
        fs::write(&path, bytes).unwrap();
        assert_eq!(read(&home, &"s".into(), 0).unwrap().len(), 2);
        let mut log = Writer::resume(&home, &"s".into()).unwrap();
        assert_eq!(log.append(said("b")).unwrap().seq, 3);
        assert_eq!(read(&home, &"s".into(), 0).unwrap().len(), 3);
    }

    #[test]
    fn a_follower_gets_each_line_once_and_never_half_of_one() {
        let (_dir, home) = home();
        let mut log = Writer::open(&home, opened("s")).unwrap();
        let mut tail = Tail::of(&home, &"s".into(), 1).unwrap();
        assert_eq!(tail.event().unwrap(), None);
        // Half a line, taken back by the next writer.
        let whole = log.file.stream_position().unwrap();
        log.file.write_all(b"{\"seq\":2,\"at").unwrap();
        assert_eq!(tail.event().unwrap(), None);
        log.file.set_len(whole).unwrap();
        log.file.seek(SeekFrom::Start(whole)).unwrap();
        let a = log.append(said("a")).unwrap();
        let b = log.append(said("b")).unwrap();
        assert_eq!(tail.event().unwrap(), Some(a));
        assert_eq!(tail.event().unwrap(), Some(b));
        assert_eq!((tail.event().unwrap(), tail.seq()), (None, 3));
    }

    #[test]
    fn a_log_whose_numbers_do_not_follow_is_refused_with_its_line() {
        let (_dir, home) = home();
        let mut log = Writer::open(&home, opened("s")).unwrap();
        log.append(said("a")).unwrap();
        let path = log.dir().join(LOG);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("\"seq\":2", "\"seq\":7")).unwrap();
        let error = read(&home, &"s".into(), 0).unwrap_err().to_string();
        assert!(error.contains("broken at line 2"), "{error}");
    }

    #[test]
    fn a_name_that_is_a_path_opens_nothing() {
        let (_dir, home) = home();
        for name in ["../x", "a/b", ""] {
            assert!(matches!(
                Writer::open(&home, opened(name)),
                Err(LogError::BadName(_))
            ));
        }
        assert!(matches!(
            Writer::resume(&home, &"none".into()),
            Err(LogError::Missing(_))
        ));
    }

    #[test]
    fn the_two_ends_list_a_long_session() {
        let (_dir, home) = home();
        let mut log = Writer::open(&home, opened("s")).unwrap();
        for n in 0..200 {
            log.append(said(&format!("message {n}"))).unwrap();
        }
        let (first, tail) = ends(log.dir(), 1024).unwrap();
        assert_eq!(first.id.as_str(), "s");
        assert_eq!(tail.last().unwrap().seq, 201);
        assert!(tail.len() < 20, "only the end is read");
        assert_eq!(ends(log.dir(), 1 << 20).unwrap().1.len(), 201);
    }

    /// 300 ms is the budget of an optimised build; this one has room for a slow machine.
    #[test]
    fn a_long_log_replays_in_time() {
        let (_dir, home) = home();
        let log = Writer::open(&home, opened("s")).unwrap();
        let mut text = fs::read_to_string(log.dir().join(LOG)).unwrap();
        for seq in 2..=50_000u64 {
            let body = said("some words of an ordinary length, as a prompt or a result has them");
            let event = Event {
                seq,
                at_ms: seq,
                ms: None,
                body,
            };
            text.push_str(&serde_json::to_string(&event).unwrap());
            text.push('\n');
        }
        fs::write(log.dir().join(LOG), text).unwrap();
        let start = std::time::Instant::now();
        assert_eq!(read(&home, &"s".into(), 0).unwrap().len(), 50_000);
        let took = start.elapsed();
        assert!(took.as_secs() < 5, "{took:?}");
    }
}
