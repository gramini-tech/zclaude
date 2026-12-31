//! The posts that one machine wrote, a line each, numbered from 1. A machine writes only in its
//! own book and keeps a copy of every other, line for line: how many lines it has says what it
//! lacks. A line that was taken out stays as an empty one, so that the numbers hold.

mod measure;

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use super::room::Writer;
use crate::model::store::{make_private_dir, there, write_atomic};

const END: &str = "jsonl";

/// One book on the disk.
#[derive(Debug)]
pub struct Book {
    path: PathBuf,
    /// Where each line begins, and after them where the next one will.
    ends: Vec<u64>,
}

/// The books in `dir`, by their writers.
///
/// # Errors
///
/// The folder is not read.
pub fn all(dir: &Path) -> io::Result<Vec<Writer>> {
    let mut found = Vec::new();
    let machines = there(std::fs::read_dir(dir))?;
    for machine in machines.into_iter().flatten().flatten() {
        let Ok(name) = machine.file_name().into_string() else {
            continue;
        };
        for book in std::fs::read_dir(machine.path()).into_iter().flatten() {
            let path = book?.path();
            let is_book = path.extension().is_some_and(|end| end == END);
            let born = path
                .file_stem()
                .and_then(|stem| stem.to_str()?.parse().ok());
            found.extend(born.filter(|_| is_book).map(|born| Writer {
                machine: name.clone(),
                born,
            }));
        }
    }
    Ok(found)
}

/// Take the book of `writer` out of `dir`.
///
/// # Errors
///
/// The disk did not let it go.
pub fn remove(dir: &Path, writer: &Writer) -> io::Result<()> {
    std::fs::remove_file(path_of(dir, writer))
}

fn path_of(dir: &Path, writer: &Writer) -> PathBuf {
    dir.join(&writer.machine)
        .join(format!("{}.{END}", writer.born))
}

fn piece(path: &Path, start: u64, len: u64) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(len).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Whether a machine's name can be that of a folder.
#[must_use]
pub fn is_name(machine: &str) -> bool {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    !machine.is_empty() && machine.chars().all(is_plain)
}

impl Book {
    /// Open that of `writer`, giving each of its lines to `read` with its number.
    ///
    /// # Errors
    ///
    /// The disk does not give it.
    pub fn open(dir: &Path, writer: &Writer, mut read: impl FnMut(u64, &[u8])) -> io::Result<Self> {
        make_private_dir(&dir.join(&writer.machine))?;
        let path = path_of(dir, writer);
        let mut book = Self {
            path,
            ends: vec![0],
        };
        let file = there(File::open(&book.path))?;
        file.map_or(Ok(()), |file| book.reads(file, &mut read))?;
        Ok(book)
    }

    fn reads(&mut self, file: File, read: &mut impl FnMut(u64, &[u8])) -> io::Result<()> {
        let len = file.metadata()?.len();
        let mut lines = BufReader::new(file);
        let mut line = Vec::new();
        let mut end = 0;
        while lines.read_until(b'\n', &mut line)? > 0 && line.ends_with(b"\n") {
            read(self.ends.len() as u64, line.trim_ascii_end());
            end += line.len() as u64;
            self.ends.push(end);
            line.clear();
        }
        if len > end {
            // The machine stopped in the middle of a line, which nobody has had yet.
            let book = OpenOptions::new().write(true).open(&self.path)?;
            book.set_len(end)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn end(&self) -> u64 {
        self.ends.last().copied().unwrap_or_default()
    }

    /// The number of its last line.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.ends.len() as u64 - 1
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How much of the disk it takes.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.end()
    }

    /// Write one more line.
    ///
    /// # Errors
    ///
    /// The disk did not take it; the book is as before.
    pub fn append(&mut self, line: &[u8]) -> io::Result<u64> {
        let mut file = OpenOptions::new();
        let mut file = file.create(true).append(true).open(&self.path)?;
        let whole = [line, b"\n"].concat();
        if let Err(error) = file.write_all(&whole) {
            file.set_len(self.end())?;
            return Err(error);
        }
        self.ends.push(self.end() + whole.len() as u64);
        Ok(self.len())
    }

    /// Write `line` where it is number `n`, the next one; whether it was.
    ///
    /// # Errors
    ///
    /// The disk did not take it; the book is as before.
    pub fn follows(&mut self, n: u64, line: &[u8]) -> io::Result<bool> {
        let is_next = n == self.len() + 1;
        if is_next {
            self.append(line)?;
        }
        Ok(is_next)
    }

    /// The lines from number `from` on, as many as fit in `most` bytes, but at least one.
    ///
    /// # Errors
    ///
    /// The disk does not give them.
    pub fn lines(&self, from: u64, most: u64) -> io::Result<Vec<Vec<u8>>> {
        let at = usize::try_from(from.max(1) - 1).unwrap_or(usize::MAX);
        let Some(ends) = self.ends.get(at..).filter(|ends| ends.len() > 1) else {
            return Ok(Vec::new());
        };
        let start = ends.first().copied().unwrap_or_default();
        let fit = ends.partition_point(|end| end - start <= most).max(2);
        let ends = ends.get(..fit).unwrap_or(ends);
        let len = ends.last().copied().unwrap_or(start) - start;
        let bytes = piece(&self.path, start, len)?;
        let lines = bytes.split_inclusive(|byte| *byte == b'\n');
        Ok(lines.map(|line| line.trim_ascii_end().to_vec()).collect())
    }

    /// Line `n`; empty where it was taken out.
    ///
    /// # Errors
    ///
    /// The disk does not give it.
    pub fn line(&self, n: u64) -> io::Result<Vec<u8>> {
        let mut lines = self.lines(n, 0)?;
        Ok(lines.pop().unwrap_or_default())
    }

    /// Take out the lines that `is_out` says; whether any was there still.
    ///
    /// # Errors
    ///
    /// The disk did not take it; the book is as before.
    pub fn take_out(&mut self, is_out: impl Fn(u64) -> bool) -> io::Result<bool> {
        let mut whole = Vec::new();
        let mut ends = vec![0];
        let mut is_other = false;
        for (at, line) in self.lines(1, u64::MAX)?.into_iter().enumerate() {
            let is_out = !line.is_empty() && is_out(at as u64 + 1);
            is_other |= is_out;
            if !is_out {
                whole.extend_from_slice(&line);
            }
            whole.push(b'\n');
            ends.push(whole.len() as u64);
        }
        if is_other {
            write_atomic(&self.path, &whole, 0o600)?;
            self.ends = ends;
        }
        Ok(is_other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn writer() -> Writer {
        Writer {
            machine: "den".into(),
            born: 7,
        }
    }

    fn written(dir: &Path, lines: [&str; 3]) -> Book {
        let mut book = Book::open(dir, &writer(), |_, _| ()).unwrap();
        for line in lines {
            book.append(line.as_bytes()).unwrap();
        }
        book
    }

    #[test]
    fn a_book_is_read_as_it_was_written_and_a_line_cut_short_is_none() {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path(), ["one", "two", "three"]);
        let path = dir.path().join("den/7.jsonl");
        let mut whole = std::fs::read(&path).unwrap();
        whole.extend_from_slice(b"fou");
        std::fs::write(&path, whole).unwrap();
        let mut read = Vec::new();
        let mut book = Book::open(dir.path(), &writer(), |n, line| {
            read.push((n, String::from_utf8_lossy(line).into_owned()));
        })
        .unwrap();
        let all = [(1, "one"), (2, "two"), (3, "three")];
        assert_eq!(read, all.map(|(n, line)| (n, line.to_owned())));
        assert_eq!(book.append(b"four").unwrap(), 4);
        assert_eq!(book.line(4).unwrap(), b"four");
        assert_eq!(all_of(dir.path()), [writer()]);
    }

    fn all_of(dir: &Path) -> Vec<Writer> {
        super::all(dir).unwrap()
    }

    #[test]
    fn lines_come_in_pieces_and_what_is_taken_out_leaves_its_number() {
        let dir = tempfile::tempdir().unwrap();
        let mut book = written(dir.path(), ["aaaa", "bbbb", "cccc"]);
        assert_eq!(book.lines(1, 10).unwrap(), [b"aaaa", b"bbbb"]);
        assert_eq!(book.lines(2, 1).unwrap(), [b"bbbb"], "at least one");
        assert_eq!(book.lines(4, 10).unwrap(), Vec::<Vec<u8>>::new());
        assert!(book.take_out(|n| n == 2).unwrap());
        assert!(!book.take_out(|n| n == 2).unwrap(), "it is out already");
        assert_eq!(book.line(2).unwrap(), b"");
        assert_eq!(book.line(3).unwrap(), b"cccc");
        assert_eq!(book.append(b"dddd").unwrap(), 4);
        let mut read = 0;
        Book::open(dir.path(), &writer(), |_, _| read += 1).unwrap();
        assert_eq!(read, 4);
    }
}
