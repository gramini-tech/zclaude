//! This machine's copy of the inbox: the books of all machines, and the conversations that they
//! come to. A post is on the disk before anybody hears of it.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{broadcast, watch};

use super::book::Book;
use super::books::Books;
use super::is::Is;
use super::post::{Post, PostId, RoomId};
use super::room::{Place, Room};
use crate::session::pile::Piles;

pub struct Chat {
    pub(super) dir: PathBuf,
    since: u64,
    fleet: String,
    books: Mutex<Books>,
    /// Wakes whenever anything is new here.
    grew: watch::Sender<()>,
    /// Each post as it comes.
    new: broadcast::Sender<Arc<Post>>,
}

impl Chat {
    /// Read what is in `dir`. `me` of the fleet `fleet` writes here from now on, in a book of its
    /// own for each month.
    ///
    /// # Errors
    ///
    /// The disk does not give it.
    pub fn open(dir: PathBuf, me: &str, fleet: &str) -> io::Result<Self> {
        let is = Is::of(&dir, me, fleet)?;
        let books = Books::of(&dir, me)?;
        Ok(Self {
            dir,
            since: is.since,
            fleet: fleet.to_owned(),
            books: Mutex::new(books),
            grew: watch::channel(()).0,
            new: broadcast::channel(256).0,
        })
    }

    pub(super) fn books(&self) -> MutexGuard<'_, Books> {
        self.books.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The pictures and files in it, each once.
    #[must_use]
    pub fn piles(&self) -> Piles {
        Piles::of(&self.dir)
    }

    /// Since when it is kept.
    #[must_use]
    pub const fn since(&self) -> u64 {
        self.since
    }

    /// The id of the fleet whose chat it is.
    #[must_use]
    pub fn fleet(&self) -> &str {
        &self.fleet
    }

    #[must_use]
    pub fn grew(&self) -> watch::Receiver<()> {
        self.grew.subscribe()
    }

    /// Every post from now on.
    #[must_use]
    pub fn new_ones(&self) -> broadcast::Receiver<Arc<Post>> {
        self.new.subscribe()
    }

    pub(super) fn tell(&self, posts: Vec<Post>) {
        for post in posts {
            // With nobody there it is told to nobody.
            let _ = self.new.send(Arc::new(post));
        }
        self.grew.send_replace(());
    }

    /// Write `posts` down. One that is there already changes nothing; how many were new.
    ///
    /// # Errors
    ///
    /// The disk did not take them all; those before the first that failed are there.
    pub fn post(&self, posts: Vec<Post>) -> io::Result<usize> {
        let mut new = Vec::new();
        let mut books = self.books();
        for post in posts {
            if books.of.contains_key(&post.id) {
                continue;
            }
            let written = books.write(&post);
            if written.is_ok() {
                new.push(post);
            } else {
                drop(books);
                self.tell(new);
                return written.map(|()| 0);
            }
        }
        drop(books);
        let count = new.len();
        if count > 0 {
            self.tell(new);
        }
        Ok(count)
    }

    /// The files in which it lies.
    #[must_use]
    pub fn paths(&self) -> Vec<PathBuf> {
        let books = self.books();
        books
            .all
            .values()
            .map(|book| book.path().to_owned())
            .collect()
    }

    /// What `read` makes of the conversation `id`.
    pub fn room<T>(&self, id: &RoomId, read: impl FnOnce(&Room) -> T) -> Option<T> {
        self.books().rooms.get(id).map(read)
    }

    /// The conversation that the post `id` is in.
    #[must_use]
    pub fn room_of(&self, id: &PostId) -> Option<RoomId> {
        self.books().of.get(id).map(|(room, _)| room.clone())
    }

    /// The post `id`, as it was written.
    ///
    /// # Errors
    ///
    /// The disk does not give it.
    pub fn one(&self, id: &PostId) -> io::Result<Option<Post>> {
        let books = self.books();
        let known = books.of.get(id);
        known.map_or(Ok(None), |(_, place)| books.at(place))
    }

    /// The post at `place`.
    ///
    /// # Errors
    ///
    /// The disk does not give it.
    pub fn at(&self, place: &Place) -> io::Result<Option<Post>> {
        self.books().at(place)
    }

    /// How much of the disk its words take.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.books().all.values().map(Book::bytes).sum()
    }
}
