//! The way between a session's worker and whoever watches it.

use std::collections::VecDeque;
use std::sync::Mutex;

use tokio::sync::{broadcast, oneshot, watch};

use super::{Given, door, lists, locked};
use crate::session::event::Author;
use crate::session::live::Delta;
use crate::session::order::{Order, Refused};

/// What is known of a session while somebody has to do with it.
pub(super) struct Line {
    pub(super) queue: Mutex<VecDeque<Waiting>>,
    /// Its worker, as its stream has it; also told when there is an order for it.
    pub(super) worker: watch::Sender<Worker>,
    pub(super) grew: watch::Sender<u64>,
    pub(super) words: broadcast::Sender<Delta>,
    /// Whether a word of any reply has come.
    pub(super) spoke: watch::Sender<bool>,
    pub(super) starts: Mutex<Starts>,
    /// The state it was announced in, and the questions that were open then.
    pub(super) told: Mutex<(String, Vec<String>)>,
    pub(super) sign: Mutex<lists::Sign>,
}

/// What became of an order: the last event before it, or why it had no effect.
pub type Settled = Result<u64, Refused>;

/// An order that nobody has carried out yet.
pub(super) struct Waiting {
    pub(super) order: Order,
    /// The stream that it went down on last; a newer one gets it again.
    pub(super) sent_on: u64,
    pub(super) taken: oneshot::Sender<Settled>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Worker {
    /// The number of its stream. Each new one takes the place of the one before.
    pub(super) stream: u64,
    pub(super) is_there: bool,
    /// Something runs that need not say a word for hours.
    pub(super) is_busy: bool,
}

#[derive(Default)]
pub(super) struct Starts {
    /// A worker was started and has not ended.
    pub(super) running: bool,
    /// The log's size at the last start, and how many starts in a row found it so.
    pub(super) size: u64,
    pub(super) in_a_row: u32,
    pub(super) began: door::Began,
}

impl Default for Line {
    fn default() -> Self {
        Self {
            queue: Mutex::default(),
            worker: watch::Sender::default(),
            grew: watch::Sender::new(0),
            words: broadcast::channel(1024).0,
            spoke: watch::Sender::new(false),
            starts: Mutex::default(),
            told: Mutex::default(),
            sign: Mutex::default(),
        }
    }
}

impl Line {
    /// A worker has come; the number of its stream.
    pub(super) fn comes(&self) -> u64 {
        self.worker.send_modify(|worker| {
            *worker = Worker {
                stream: worker.stream + 1,
                is_there: true,
                // Its first word says whether that is so still.
                is_busy: worker.is_busy,
            }
        });
        self.worker.borrow().stream
    }

    pub(super) fn goes(&self, stream: u64) {
        self.worker.send_if_modified(|worker| {
            let is_it = worker.stream == stream;
            worker.is_there &= !is_it;
            is_it
        });
    }

    /// The orders that `stream` has not had, which has them from here on.
    pub(super) fn unsent(&self, stream: u64) -> Vec<Order> {
        let mut queue = locked(&self.queue);
        let unsent = queue.iter_mut().filter(|one| one.sent_on != stream);
        let sent = unsent.map(|one| {
            one.sent_on = stream;
            one.order.clone()
        });
        sent.collect()
    }

    /// Say what became of an order to all who wait for it: it may have been given twice.
    pub(super) fn settle(&self, id: &str, how: &Settled) {
        let mut queue = locked(&self.queue);
        let (settled, left) = std::mem::take(&mut *queue)
            .into_iter()
            .partition(|one| one.order.id.as_str() == id);
        *queue = left;
        drop(queue);
        let settled: VecDeque<Waiting> = settled;
        for one in settled {
            let _ = one.taken.send(how.clone());
        }
    }

    /// Put an order where the worker finds it, and hear what became of it.
    pub(super) fn give(&self, by: Author, given: Given) -> oneshot::Receiver<Settled> {
        let (taken, answer) = oneshot::channel();
        let order = Order {
            id: given.id,
            by,
            what: given.what,
        };
        locked(&self.queue).push_back(Waiting {
            order,
            sent_on: 0,
            taken,
        });
        self.worker.send_modify(|_| {});
        answer
    }

    /// The same where nobody listens; `false`: it waits there already.
    pub(super) fn leave(&self, by: Author, given: Given) -> bool {
        let is_it = |waiting: &Waiting| waiting.order.id == given.id;
        if locked(&self.queue).iter().any(is_it) {
            return false;
        }
        drop(self.give(by, given));
        true
    }
}
