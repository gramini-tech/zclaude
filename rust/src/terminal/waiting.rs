//! Who waits for the holder of a terminal: pages until it serves them, and questions until it answers.

use std::collections::HashMap;
use std::sync::Mutex;

use tokio::sync::oneshot;
use tonic::Streaming;

use super::locked;
use crate::wire::made::{Done, Drawn, Typed};

/// Somebody who looks: what they type, and where what is drawn goes.
pub(super) type Page = (Streaming<Typed>, oneshot::Sender<Streaming<Drawn>>);

#[derive(Default)]
pub(super) struct Waiting(Mutex<Waits>);

#[derive(Default)]
struct Waits {
    /// The last number that a page or a line got.
    last: u64,
    /// Those who look, by terminal and number.
    pages: HashMap<(String, u64), Page>,
    /// The questions, by terminal and their own id.
    asked: HashMap<(String, String), oneshot::Sender<Done>>,
}

impl Waiting {
    pub(super) fn next_number(&self) -> u64 {
        let mut waits = locked(&self.0);
        waits.last += 1;
        waits.last
    }

    /// Somebody looks at the terminal `id`: their number, and where what is drawn comes.
    pub(super) fn looks(
        &self,
        id: &str,
        typed: Streaming<Typed>,
    ) -> (u64, oneshot::Receiver<Streaming<Drawn>>) {
        let (to, comes) = oneshot::channel();
        let number = self.next_number();
        let page = (id.to_owned(), number);
        locked(&self.0).pages.insert(page, (typed, to));
        (number, comes)
    }

    /// The page with that number, which waits no longer.
    pub(super) fn page(&self, id: &str, number: u64) -> Option<Page> {
        locked(&self.0).pages.remove(&(id.to_owned(), number))
    }

    /// The question `ask` goes to the terminal `id`: where its answer comes.
    pub(super) fn asks(&self, id: &str, ask: &str) -> oneshot::Receiver<Done> {
        let (answer, answered) = oneshot::channel();
        let ask = (id.to_owned(), ask.to_owned());
        locked(&self.0).asked.insert(ask, answer);
        answered
    }

    /// Whoever asked that, who waits no longer.
    pub(super) fn has_asked(&self, id: &str, ask: &str) -> Option<oneshot::Sender<Done>> {
        let ask = (id.to_owned(), ask.to_owned());
        locked(&self.0).asked.remove(&ask)
    }
}
