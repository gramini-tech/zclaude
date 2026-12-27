//! The way between a session's worker and whoever watches it.

use std::collections::VecDeque;
use std::sync::Mutex;

use tokio::sync::{Notify, broadcast, oneshot, watch};

use super::{Given, door, lists, locked};
use crate::harness::Delta;
use crate::session::event::Author;
use crate::session::ids::AskId;
use crate::session::order::{Order, Refused};
use crate::session::worker::Queued;

/// What is known of a session while somebody has to do with it.
pub(super) struct Line {
    pub(super) queue: Mutex<Queue>,
    pub(super) has_orders: Notify,
    pub(super) grew: watch::Sender<u64>,
    pub(super) words: broadcast::Sender<Delta>,
    /// Whether a word of any reply has come.
    pub(super) spoke: watch::Sender<bool>,
    pub(super) starts: Mutex<Starts>,
    /// The state it was announced in, and the questions that were open then.
    pub(super) told: Mutex<(String, Vec<AskId>)>,
    pub(super) sign: Mutex<lists::Sign>,
}

pub(super) struct Queue {
    /// Numbers go on from the clock, so that what a worker settles for the daemon before this
    /// one is never taken for an order of this one.
    pub(super) last: u64,
    pub(super) waiting: VecDeque<Waiting>,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            last: crate::model::time::now_ms().unsigned_abs(),
            waiting: VecDeque::new(),
        }
    }
}

pub(super) struct Waiting {
    pub(super) queued: Queued,
    pub(super) taken: oneshot::Sender<Result<(), Refused>>,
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
            has_orders: Notify::new(),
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
    /// Put an order where the worker finds it, and hear what became of it.
    pub(super) fn give(&self, by: Author, given: Given) -> oneshot::Receiver<Result<(), Refused>> {
        let (taken, answer) = oneshot::channel();
        let mut queue = locked(&self.queue);
        queue.last += 1;
        let n = queue.last;
        queue.waiting.push_back(Waiting {
            queued: Queued {
                n,
                order: Order {
                    id: given.id,
                    by,
                    what: given.what,
                },
            },
            taken,
        });
        drop(queue);
        self.has_orders.notify_one();
        answer
    }

    /// The same where nobody listens; `false`: it waits there already.
    pub(super) fn leave(&self, by: Author, given: Given) -> bool {
        let is_it = |waiting: &Waiting| waiting.queued.order.id == given.id;
        if locked(&self.queue).waiting.iter().any(is_it) {
            return false;
        }
        drop(self.give(by, given));
        true
    }
}
