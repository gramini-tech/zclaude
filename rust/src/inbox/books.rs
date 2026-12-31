//! All books together, and the conversations that their posts come to.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Datelike as _};

use super::book::{self, Book};
use super::post::{Post, PostId, RoomId, What};
use super::room::{Place, Room, Writer};

#[derive(Debug, Default)]
pub(super) struct Books {
    /// The machine that writes here.
    pub me: String,
    /// The book that it writes in: none until it has something to say. A daemon that starts begins
    /// a new one, since its disk may have been set back behind what others have of the last.
    own: Option<Writer>,
    /// When its newest one was begun.
    pub newest: u64,
    pub all: BTreeMap<Writer, Book>,
    pub rooms: HashMap<RoomId, Room>,
    /// Each post: its conversation, and where it lies.
    pub of: HashMap<PostId, (RoomId, Place)>,
    /// The places of those that a second machine wrote down as well.
    twice: HashMap<PostId, Vec<Place>>,
}

/// The month in which something happened, by the clock of Greenwich.
fn month(at_ms: u64) -> Option<(i32, u32)> {
    let at = DateTime::from_timestamp_millis(i64::try_from(at_ms).ok()?)?;
    Some((at.year(), at.month()))
}

impl Books {
    /// Those in `dir`, where the machine `me` writes from now on.
    pub fn of(dir: &Path, me: &str) -> io::Result<Self> {
        let writers = book::all(dir)?;
        let own = writers.iter().filter(|writer| writer.machine == me);
        let mut books = Self {
            me: me.to_owned(),
            newest: own.map(|writer| writer.born).max().unwrap_or_default(),
            ..Self::default()
        };
        for writer in writers {
            books.read(dir, writer)?;
        }
        Ok(books)
    }

    pub fn read(&mut self, dir: &Path, writer: Writer) -> io::Result<()> {
        let shared = Arc::new(writer.clone());
        let mut posts = Vec::new();
        let book = Book::open(dir, &writer, |n, line| {
            // One of a later version that is not even a post is kept, and passed on.
            if let Ok(post) = serde_json::from_slice::<Post>(line) {
                let writer = Arc::clone(&shared);
                posts.push((post, Place { writer, n }));
            }
        })?;
        self.all.insert(writer, book);
        for (post, place) in posts {
            self.know(&post, place);
        }
        Ok(())
    }

    pub(super) fn know(&mut self, post: &Post, place: Place) {
        if let What::Removed { of } = &post.what {
            self.forget(of);
        }
        if self.of.contains_key(&post.id) {
            let twice = self.twice.entry(post.id.clone()).or_default();
            twice.push(place.clone());
        } else {
            let known = (post.room.clone(), place.clone());
            self.of.insert(post.id.clone(), known);
        }
        let room = self.rooms.entry(post.room.clone()).or_default();
        room.take(post, place);
    }

    /// Take the words of a post out of the copy that is here.
    fn forget(&mut self, id: &PostId) {
        let first = self.of.get(id).map(|(_, place)| place);
        for place in first
            .into_iter()
            .chain(self.twice.get(id).into_iter().flatten())
        {
            let book = self.all.get_mut(place.writer.as_ref());
            if let Some(Err(error)) = book.map(|book| book.take_out(|n| n == place.n)) {
                tracing::warn!(%error, "a post that was removed is still on the disk");
            }
        }
    }

    pub fn write(&mut self, dir: &Path, post: &Post) -> io::Result<()> {
        let writer = self.own_for(dir, post.at_ms)?;
        let line = serde_json::to_vec(post).map_err(io::Error::other)?;
        let book = self.all.get_mut(&writer);
        let n = book.ok_or(io::ErrorKind::NotFound)?.append(&line)?;
        let writer = Arc::new(writer);
        self.know(post, Place { writer, n });
        Ok(())
    }

    /// The book of this machine for what is said at `at_ms`; a new one for a new month.
    fn own_for(&mut self, dir: &Path, at_ms: u64) -> io::Result<Writer> {
        let is_right = |own: &Writer| at_ms <= own.born || month(own.born) == month(at_ms);
        match self.own.clone().filter(is_right) {
            Some(own) => Ok(own),
            None => self.begins(dir, at_ms),
        }
    }

    fn begins(&mut self, dir: &Path, at_ms: u64) -> io::Result<Writer> {
        self.newest = at_ms.max(self.newest + 1);
        let own = Writer {
            machine: self.me.clone(),
            born: self.newest,
        };
        self.book(dir, &own)?;
        self.own = Some(own.clone());
        Ok(own)
    }

    /// The book of `writer`, which is begun where there is none.
    pub(super) fn book(&mut self, dir: &Path, writer: &Writer) -> io::Result<&mut Book> {
        let place = self.all.entry(writer.clone());
        Ok(match place {
            Entry::Occupied(book) => book.into_mut(),
            Entry::Vacant(place) => place.insert(Book::open(dir, writer, |_, _| ())?),
        })
    }

    pub fn at(&self, place: &Place) -> io::Result<Option<Post>> {
        let book = self.all.get(place.writer.as_ref());
        let line = book.map(|book| book.line(place.n)).transpose()?;
        Ok(line.and_then(|line| serde_json::from_slice(&line).ok()))
    }
}
