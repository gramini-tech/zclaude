//! What an agent says of its own accord, as posts: a message, a card, a paper, and what became of
//! the comments on one.

use super::known::Known;
use super::voice::{Voice, message};
use crate::agui::event::Role;
use crate::inbox::post::{By, Post, PostId, What};
use crate::session::event::Event;
use crate::session::word::{Became, Draft, Word};

impl Voice {
    /// The post of what is said, where something is.
    pub fn word(&self, event: &Event, word: &Word, known: &Known<'_>) -> Option<Post> {
        let content = word.content();
        let what = match (&word.paper, &word.card) {
            (Some(paper), _) => return Some(self.paper(event, (paper, word), known)),
            _ if content.is_empty() => return None,
            (None, Some(key)) => What::Card {
                key: key.clone(),
                blocks: content,
            },
            (None, None) => {
                let id = PostId::of_event(&self.opened.id, event.seq);
                let message = message(&id, Role::Assistant, &content);
                What::Message { message }
            }
        };
        Some(Post {
            quotes: word.quotes.clone(),
            ..self.post(event, self.agent(), what)
        })
    }

    /// A version of a paper stands in the thread of the first one.
    fn paper(&self, event: &Event, (paper, word): (&Draft, &Word), known: &Known<'_>) -> Post {
        let id = PostId::of_event(&self.opened.id, event.seq);
        let last = known.last_version(&paper.path, &(event.at_ms, id));
        let (before, version) = last.unzip();
        let what = What::Paper {
            kind: paper.kind,
            title: paper.title.clone(),
            summary: word.text.clone(),
            path: paper.path.clone(),
            version: version.unwrap_or_default() + 1,
            pile: paper.pile.clone(),
            before: before.clone(),
        };
        Post {
            quotes: word.quotes.clone(),
            thread: before.and_then(|before| Some(known.place(&before)?.1)),
            ..self.post(event, self.agent(), what)
        }
    }

    /// What became of the person's comments, each as a post of its own. `now` is the version that
    /// comes along, if one does.
    pub fn became(
        &self,
        event: &Event,
        (all, now): (&[Became], Option<u32>),
        known: &Known<'_>,
    ) -> Vec<Post> {
        let one = |(n, one): (usize, &Became)| {
            let Some((of, version)) = known.comment(&one.comment) else {
                tracing::warn!(comment = %one.comment, "nobody has made such a comment");
                return None;
            };
            let how = one.how.clone();
            let id = PostId::of_part(&self.opened.id, event.seq, n);
            let version = now.unwrap_or(version);
            let what = What::Became { of, version, how };
            Some(self.post_as(id, event, self.agent(), what))
        };
        all.iter().enumerate().filter_map(one).collect()
    }

    /// Nobody needs an answer to the question any more.
    pub fn withdrawn(&self, event: &Event, interrupt_id: String, why: Option<&str>) -> Post {
        let why = why.unwrap_or("Nobody waits for it any more.").to_owned();
        let what = What::Withdrawn { interrupt_id, why };
        self.post(event, By::Harness, what)
    }
}
