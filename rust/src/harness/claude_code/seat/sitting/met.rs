//! The session as the daemon has it: orders come in on its line, and its words go out to the fleet.

use std::sync::Arc;

use futures_util::future::{BoxFuture, ready};
use tokio::time::Instant;

use super::{DAEMON, Order, Sitting};
use crate::harness::claude_code::seat::clerk::Desk;
use crate::harness::{self, Running};
use crate::model::router_state::RouterState;
use crate::native::speaker::Speaker;
use crate::native::team::Team;
use crate::session::block::Block;
use crate::session::ids::ItemId;
use crate::session::journal::Journal;
use crate::session::order::{self, Refused, What};
use crate::session::worker::{self, Attended, Dial};

impl Sitting {
    /// Be reachable through the daemon that runs now.
    pub(super) fn meet_daemon(&mut self) {
        self.ask_daemon = Instant::now() + DAEMON;
        let Some(state) = RouterState::read(&self.desk.home) else {
            return;
        };
        if self
            .attended
            .as_ref()
            .is_some_and(|met| met.0 == state.port)
        {
            return;
        }
        let dial = Dial {
            daemon: format!("http://127.0.0.1:{}", state.port),
            ticket: worker::ticket(&state.token, self.id()),
            socket: None,
            place: self.desk.hands.place(),
            idle_ms: None,
        };
        let running = Box::new(Reached {
            desk: self.desk.clone(),
            journal: Arc::clone(&self.journal),
        });
        let speaker = Speaker::unjudged(&self.journal, Team::speaking(&dial.models()));
        self.desk.speaks.is(Some(speaker));
        let attended = Attended::at(&dial, &self.journal, running);
        self.attended = Some((state.port, attended));
    }
}

/// The session as the deck reaches it.
struct Reached {
    desk: Desk,
    journal: Arc<Journal>,
}

impl Running for Reached {
    fn can_take(&self, order: &order::Order) -> Result<(), Refused> {
        let cannot = |why: &str| Err(Refused::Cannot(why.to_owned()));
        match &order.what {
            What::Say { content } if self.desk.hands.place() == harness::Place::Terminal => {
                if content.iter().any(|b| matches!(b, Block::Image { .. })) {
                    return cannot("A picture or a PDF can only be given in its own window.");
                }
                self.desk.hands.has_room()
            }
            What::Say { .. } | What::Compact { .. } => self.desk.hands.has_room(),
            // The log refuses what nobody knows.
            What::Answer { .. } | What::Note { .. } | What::Stop | What::Other(_) => Ok(()),
            What::End => cannot("It ends where it runs."),
            What::Set { .. }
            | What::Rewind { .. }
            | What::List { .. }
            | What::Run { .. }
            | What::Ran { .. } => cannot("Claude Code does that in its own window."),
        }
    }

    fn order<'a>(&'a mut self, order: &'a order::Order) -> BoxFuture<'a, Result<(), Refused>> {
        Box::pin(ready(self.pass_on(order)))
    }

    fn is_busy(&self) -> bool {
        true
    }
}

impl Reached {
    fn pass_on(&self, order: &order::Order) -> Result<(), Refused> {
        let order = match &order.what {
            What::Say { content } => Order::Say {
                id: ItemId(order.id.0.clone()),
                content: content.clone(),
                seq: self.journal.now().seq,
            },
            What::Answer { ask, value } => Order::Answer {
                ask: ask.clone(),
                value: value.clone(),
            },
            What::Compact { keep } => Order::Compact(keep.clone()),
            What::Note { text } => {
                self.desk.noted.add(text.clone());
                return Ok(());
            }
            _ => Order::Stop,
        };
        let id = self.journal.opened().id.clone();
        let sent = self.desk.orders.send((id, order));
        sent.map_err(|_| Refused::Cannot("It is not open there any more.".to_owned()))
    }
}
