//! The first and the last of a log, without reading what lies between them.

use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom};
use std::path::Path;

use super::{LogError, broken, log_in};
use crate::session::event::{Body, Event, Opened};

/// The first event and the last ones, from the log's two ends: enough to list a session without
/// reading all of it. The tail starts at the first whole line in the last `bytes`.
pub fn ends(dir: &Path, bytes: u64) -> Result<(Opened, Vec<Event>), LogError> {
    let path = log_in(dir)?;
    let mut file = File::open(&path)?;
    Ok((first_of(&file, &path)?, last_of(&mut file, bytes)?))
}

fn first_of(file: &File, path: &Path) -> Result<Opened, LogError> {
    let mut first = String::new();
    BufReader::new(file).read_line(&mut first)?;
    let first = serde_json::from_str::<Event>(&first);
    match first.map_err(|why| broken(path, 1, &why.to_string()))?.body {
        Body::Opened(opened) => Ok(opened),
        _ => Err(broken(path, 1, "it does not open the session")),
    }
}

/// The events within the last `bytes` of a log; a line that only ends in there is none of them.
fn last_of(file: &mut File, bytes: u64) -> io::Result<Vec<Event>> {
    let from = file.metadata()?.len().saturating_sub(bytes);
    file.seek(SeekFrom::Start(from))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    let lines = tail.split_inclusive(|b| *b == b'\n');
    let whole = lines
        .skip(usize::from(from > 0))
        .filter(|line| line.last() == Some(&b'\n'));
    Ok(whole
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect())
}

/// The number of the last event in the log of `dir`.
pub fn last_seq(dir: &Path) -> Result<u64, LogError> {
    let mut file = File::open(log_in(dir)?)?;
    let mut tails = ever_more(file.metadata()?.len()).map(|bytes| last_of(&mut file, bytes));
    let found = tails.find_map(|tail| tail.map(|events| number_of_the_last(&events)).transpose());
    Ok(found.transpose()?.unwrap_or_default())
}

/// How much of a log of `len` bytes is read for its last event, until one is found: a line can be
/// long, and the last one may not be whole yet.
fn ever_more(len: u64) -> impl Iterator<Item = u64> {
    std::iter::successors(Some(1 << 12), move |bytes| {
        (*bytes < len).then(|| bytes * 16)
    })
}

fn number_of_the_last(events: &[Event]) -> Option<u64> {
    events.last().map(|event| event.seq)
}
