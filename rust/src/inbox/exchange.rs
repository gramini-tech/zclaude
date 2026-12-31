//! What two machines give each other of their copies: the lines that one has and the other lacks.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::Arc;

use super::book;
use super::books::Books;
use super::chat::Chat;
use super::post::Post;
use super::room::{Place, Writer};
use crate::wire::made::{Row, Seen};

/// The most that goes in one message; the rest follows in the next.
const MOST: u64 = 1 << 20;

impl Chat {
    /// How far each book is known here.
    #[must_use]
    pub fn have(&self) -> Vec<Seen> {
        let books = self.books();
        let seen = books.all.iter().map(|(writer, book)| Seen {
            machine: writer.machine.clone(),
            born: writer.born,
            n: book.len(),
        });
        seen.collect()
    }

    /// What another machine lacks that has `have`, as much as fits a message; `have` goes on. The
    /// machines `but` tell it themselves what they wrote.
    ///
    /// # Errors
    ///
    /// The disk does not give it.
    pub fn beyond(&self, have: &mut BTreeMap<Writer, u64>, but: &[String]) -> io::Result<Vec<Row>> {
        let books = self.books();
        let mut left = MOST;
        let mut rows = Vec::new();
        let told = books.all.iter();
        for (writer, book) in told.filter(|(writer, _)| !but.contains(&writer.machine)) {
            let upto = have.entry(writer.clone()).or_default();
            if *upto >= book.len() || left == 0 {
                continue;
            }
            for line in book.lines(*upto + 1, left)? {
                *upto += 1;
                left = left.saturating_sub(line.len() as u64 + 1);
                rows.push(Row {
                    machine: writer.machine.clone(),
                    born: writer.born,
                    n: *upto,
                    what: String::new(),
                    value: line.into(),
                });
            }
        }
        Ok(rows)
    }

    /// Take what another machine has; how many posts were new.
    ///
    /// # Errors
    ///
    /// The disk did not take it.
    pub fn take(&self, rows: Vec<Row>) -> io::Result<usize> {
        let mut new = Vec::new();
        let mut books = self.books();
        let mut done = Ok(());
        for row in rows {
            match books.copy(&self.dir, &row) {
                Ok(post) => new.extend(post),
                Err(error) => {
                    done = Err(error);
                    break;
                }
            }
        }
        drop(books);
        let count = new.len();
        if count > 0 {
            self.tell(new);
        }
        done.map(|()| count)
    }
}

impl Books {
    /// Copy one line of another machine's book, if it is the next one; its post, if that is news.
    pub fn copy(&mut self, dir: &Path, row: &Row) -> io::Result<Option<Post>> {
        if !book::is_name(&row.machine) {
            return Ok(None);
        }
        let writer = Writer {
            machine: row.machine.clone(),
            born: row.born,
        };
        // It is one line, whatever somebody sends.
        let line: Vec<u8> = row.value.iter().copied().filter(|b| *b != b'\n').collect();
        let is_next = self.book(dir, &writer)?.follows(row.n, &line)?;
        let post = serde_json::from_slice::<Post>(&line).ok();
        Ok(post
            .filter(|_| is_next)
            .and_then(|post| self.learns(post, writer, row.n)))
    }

    /// `post`, if nobody had told it here.
    fn learns(&mut self, post: Post, writer: Writer, n: u64) -> Option<Post> {
        if writer.machine == self.me {
            // It lost that one, with a disk that was set back.
            self.newest = self.newest.max(writer.born);
        }
        let is_known = self.of.contains_key(&post.id);
        let writer = Arc::new(writer);
        self.know(&post, Place { writer, n });
        (!is_known).then_some(post)
    }
}
