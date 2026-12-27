//! A prompt that a hook refused is taken back, and nothing that was said after it.

use super::Journal;
use crate::session::event::{Body, TurnEnd};
use crate::session::log::LogError;

impl Journal {
    /// End the turn over a refused prompt and take that back, from event `to` on. What was said after
    /// event `upto` nobody has looked at: it is said again. One step, so that no prompt falls in
    /// between and is taken back with it.
    pub fn refuse(&self, to: u64, upto: u64, how: TurnEnd) -> Result<(), LogError> {
        let mut inner = self.lock();
        let later = inner.log.read()?.into_iter();
        let later = later.filter(|event| event.seq > upto).filter_map(|event| {
            let Body::Said { id, .. } = &event.body else {
                return None;
            };
            Some((id.clone(), event.body))
        });
        let (ids, later): (Vec<_>, Vec<_>) = later.unzip();
        let mut said = inner.glance.unanswered().to_vec();
        said.retain(|id| !ids.contains(id));
        let back = Body::Rewound {
            to,
            touched: vec![],
            left: vec![],
        };
        for body in [Body::Ended { said, how }, back].into_iter().chain(later) {
            inner.append(body, None)?;
        }
        let last = inner.log.last();
        drop(inner);
        self.grew.send_replace(last);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::session::block::Block;
    use crate::session::event::{Author, Body, Fault, TurnEnd};
    use crate::session::journal::Journal;
    use crate::session::journal::tests::journal;

    fn say(journal: &Journal, id: &str) -> u64 {
        let said = Body::Said {
            id: id.into(),
            by: Author::Owner { at: "deck".into() },
            content: vec![Block::text(id)],
        };
        journal.append(said).unwrap().seq
    }

    #[test]
    fn what_is_said_while_a_prompt_is_refused_is_not_taken_back_with_it() {
        let (_dir, journal) = journal();
        say(&journal, "before");
        let refused = say(&journal, "refused");
        say(&journal, "after");
        let how = TurnEnd::Failed(Fault::new("no such thing"));
        journal.refuse(refused, refused, how).unwrap();
        // Nobody has answered the first one either.
        assert_eq!(journal.unanswered(), ["before".into(), "after".into()]);
        let events = journal.events().unwrap();
        let ended = events.iter().find_map(|event| match &event.body {
            Body::Ended { said, .. } => Some(said.clone()),
            _ => None,
        });
        assert_eq!(ended, Some(vec!["before".into(), "refused".into()]));
    }
}
