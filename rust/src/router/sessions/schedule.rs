//! The one timer for all lists. A session at work looks after its own; this one looks after those
//! that nobody works in: a lead whose process is gone goes on where its log ends, and what a child
//! did meanwhile reaches it. It asks no model, and of a session in which nothing has changed since
//! the last round it reads the time of one file.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::StreamExt as _;

use super::Sessions;
use super::resume::changed;
use crate::native::crew::keeper::TICK_MS;
use crate::session::ids::SessionId;
use crate::session::log;

/// When the log of each session had changed last, of those in which nothing was to be done.
#[derive(Debug, Default)]
pub(super) struct Rounds {
    quiet: HashMap<SessionId, SystemTime>,
}

impl Sessions {
    /// Look after them for as long as the daemon runs.
    pub(super) async fn go_the_rounds(self: Arc<Self>) {
        let ticks = futures_util::stream::repeat(());
        let round = |rounds, ()| async {
            tokio::time::sleep(Duration::from_millis(TICK_MS)).await;
            self.beside(move |all| all.go_round(&rounds)).await
        };
        ticks.fold(Rounds::default(), round).await;
    }

    pub(super) fn go_round(self: &Arc<Self>, last: &Rounds) -> Rounds {
        let recent = self.folders();
        let recent = recent.filter_map(|(id, dir)| Some((changed(&dir)?, id, dir)));
        let quiet = recent.filter(|(at, id, dir)| {
            last.quiet.get(id) == Some(at) || (!log::is_live(dir) && !self.take_up(id))
        });
        Rounds {
            quiet: quiet.map(|(at, id, _)| (id, at)).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::env::Env;
    use crate::model::paths::Home;
    use crate::session::block::Block;
    use crate::session::event::{Author, Body, TurnEnd};
    use crate::session::log::{Writer, testkit::opened};
    use std::sync::Mutex;

    #[tokio::test]
    async fn a_lead_that_broke_off_goes_on_and_one_that_ended_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let said = |id: &str| Body::Said {
            id: id.into(),
            by: Author::Owner { at: "t".into() },
            content: vec![Block::text("go")],
        };
        for name in ["broken", "ended"] {
            let mut log = Writer::open(&home, opened(name)).unwrap();
            log.append(said("s")).unwrap();
            if name == "ended" {
                log.append(Body::Ended {
                    said: vec!["s".into()],
                    how: TurnEnd::Stopped,
                })
                .unwrap();
            }
        }
        let started = Arc::new(Mutex::new(Vec::new()));
        let to = Arc::clone(&started);
        let sessions = Arc::new(Sessions::new(
            home,
            Env::from_pairs([]),
            "key".into(),
            Box::new(move |id, _| {
                to.lock().unwrap().push(id.0);
                Box::pin(std::future::pending())
            }),
            Box::new(|_| {}),
        ));
        let rounds = sessions
            .beside(|all| all.go_round(&Rounds::default()))
            .await;
        assert_eq!(rounds.quiet.len(), 1, "one had nothing to do");
        let rounds = sessions.beside(move |all| all.go_round(&rounds)).await;
        tokio::task::yield_now().await;
        assert_eq!(rounds.quiet.len(), 1);
        assert_eq!(*started.lock().unwrap(), ["broken"], "once");
    }
}
