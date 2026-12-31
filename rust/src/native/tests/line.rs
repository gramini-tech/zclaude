//! The other end of a session's line: a daemon that takes notes and says yes.

use futures_util::StreamExt as _;
use tokio::task::JoinSet;

use super::*;
use crate::session::daemon::Daemon;
use crate::session::wired::{self, unpacked};
use crate::wire::made::{Children, Started, down, up};

/// What it was asked about children: where, and with what.
type Posted = Vec<(String, Value)>;

#[derive(Default)]
pub(super) struct Line {
    posted: Arc<Mutex<Posted>>,
    /// What comes of the next commands, and after how long.
    pub(super) comes: Arc<Mutex<VecDeque<(Duration, &'static str)>>>,
    /// Ended with this: whoever listens holds the log.
    ends: JoinSet<()>,
}

impl Line {
    pub(super) fn to(&mut self, journal: &Arc<Journal>) -> Daemon {
        let (daemon, _) = Daemon::of(Arc::clone(journal));
        let (of, posted, comes) = (
            daemon.clone(),
            Arc::clone(&self.posted),
            Arc::clone(&self.comes),
        );
        self.ends.spawn(async move {
            let mut ups = Box::pin(of.heard_by_a_test().await);
            let mut answers = JoinSet::new();
            while let Some(up) = ups.next().await {
                let (after, answer) = answer(up.is.unwrap(), &posted, &comes);
                let of = of.clone();
                answers.spawn(async move {
                    tokio::time::sleep(after).await;
                    if let Some(answer) = answer {
                        of.told_by_a_test(answer);
                    }
                });
            }
        });
        daemon
    }

    pub(super) fn ends(&mut self) {
        self.ends = JoinSet::new();
    }

    pub(super) fn posted(&self) -> Posted {
        self.posted.lock().unwrap().clone()
    }
}

fn answer(
    up: up::Is,
    posted: &Mutex<Posted>,
    comes: &Mutex<VecDeque<(Duration, &'static str)>>,
) -> (Duration, Option<down::Is>) {
    let mut after = Duration::ZERO;
    let answer = match up {
        up::Is::Child(child) => {
            let brief = unpacked(&child.brief).unwrap();
            posted.lock().unwrap().push((String::new(), brief));
            down::Is::Started(Started {
                session: child.id.clone(),
                id: child.id,
                said: "{}".into(),
                refused: None,
            })
        }
        up::Is::Order(order) => {
            let what = json!(wired::what_of(&order).unwrap());
            let is_run = what["do"] == "run";
            let next = is_run.then(|| comes.lock().unwrap().pop_front());
            let shown = next.flatten().map(|(late, shown)| {
                after = late;
                Block::text(shown)
            });
            let shown = shown.into_iter().collect();
            let at = format!("/{}", order.session);
            posted.lock().unwrap().push((at, what));
            let done = wired::Done { since: 0, shown };
            down::Is::Outcome(wired::outcome(&order.id, &Ok(done)))
        }
        up::Is::Look(look) => down::Is::Children(Children {
            id: look.id,
            children: vec![],
        }),
        up::Is::Fed(_) | up::Is::Outcome(_) => return (after, None),
    };
    (after, Some(answer))
}
