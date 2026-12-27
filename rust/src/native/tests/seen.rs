//! What a rig shows of what has happened.

use super::*;

impl Rig {
    /// Wait until nothing is left to do and `seen` requests were made.
    pub(super) async fn quiet(&self, seen: usize) {
        let until = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let is_quiet = self.journal.unanswered().is_empty()
                && !self.running.as_ref().unwrap().is_busy()
                && self.seen.lock().unwrap().len() >= seen;
            if is_quiet {
                return;
            }
            assert!(std::time::Instant::now() < until, "{:#?}", self.bodies());
        }
    }

    pub(super) fn bodies(&self) -> Vec<Body> {
        let events = self.journal.events().unwrap();
        events.into_iter().map(|e| e.body).collect()
    }

    /// The requests of the conversation as they were sent, without their cache marks.
    pub(super) fn requests(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        let plain = |r: &Seen| r.body.replace(window::MARK, "}");
        let is_ours = |r: &&Seen| {
            let is_daemons = [CHILDREN, PLACES].iter().any(|at| r.target.contains(at));
            !is_daemons && !r.body.contains(CHECK)
        };
        let ours = seen.iter().filter(is_ours);
        ours.map(plain).collect()
    }

    /// The words of the last request's messages.
    pub(super) fn last_words(&self) -> String {
        let request: Value = serde_json::from_str(self.requests().last().unwrap()).unwrap();
        request["messages"].to_string()
    }

    pub(super) fn seq_of(&self, said: &str) -> u64 {
        let events = self.journal.events().unwrap();
        let has = |e: &&Event| matches!(&e.body, Body::Said { content, .. } if content == &[Block::text(said)]);
        events.iter().find(has).unwrap().seq
    }

    pub(super) fn end(&self) -> TurnEnd {
        let ends = self.bodies().into_iter().rev();
        ends.into_iter()
            .find_map(|b| match b {
                Body::Ended { how, .. } => Some(how),
                _ => None,
            })
            .unwrap()
    }
}
