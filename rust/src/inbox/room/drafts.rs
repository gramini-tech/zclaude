//! The papers of a conversation: which version came after which, and what the person has said of
//! their passages.

use std::collections::BTreeMap;

use super::{Rank, Room, name_of};
use crate::inbox::post::{By, Post, PostId, What};

/// What its agent has shown of one document, each version by the post that brought it.
type Versions = BTreeMap<Rank, u32>;

#[derive(Debug, Clone, Default)]
pub(super) struct Drafts {
    /// By who wrote it and its path.
    versions: BTreeMap<(String, String), Versions>,
    /// Each comment, and what it is about.
    comments: BTreeMap<Rank, PostId>,
}

impl Drafts {
    /// The versions of the document that `post` brought one of.
    fn of(&self, post: &PostId) -> Option<&Versions> {
        let mut all = self.versions.values();
        all.find(|versions| versions.keys().any(|(_, id)| id == post))
    }
}

impl Room {
    /// Every version of every paper.
    pub(super) fn papers(&self) -> impl Iterator<Item = &PostId> {
        let all = self.drafts.versions.values();
        all.flat_map(|versions| versions.keys().map(|(_, id)| id))
    }

    pub(super) fn drafts(&mut self, post: &Post, rank: &Rank) {
        if let What::Paper { path, version, .. } = &post.what {
            let of = (name_of(&post.by), path.clone());
            let versions = self.drafts.versions.entry(of).or_default();
            versions.insert(rank.clone(), *version);
        }
        if let Some(of) = post.comments_on() {
            self.drafts.comments.insert(rank.clone(), of.clone());
        }
    }

    /// The version of `path` that `by` had shown before `rank`.
    #[must_use]
    pub fn last_version(&self, by: &By, path: &str, rank: &Rank) -> Option<(PostId, u32)> {
        let of = (name_of(by), path.to_owned());
        let versions = self.drafts.versions.get(&of)?;
        let ((_, id), version) = versions.range(..rank).next_back()?;
        Some((id.clone(), *version))
    }

    /// The comment whose id begins with `start`, and the version that its document has now.
    #[must_use]
    pub fn comment(&self, start: &str) -> Option<(PostId, u32)> {
        let mut all = self.drafts.comments.iter();
        let is_it = |((_, id), _): &(&Rank, &PostId)| !start.is_empty() && id.0.starts_with(start);
        let ((_, id), of) = all.find(is_it)?;
        let last = self.drafts.of(of).and_then(|all| all.values().next_back());
        Some((id.clone(), last.copied().unwrap_or(1)))
    }

    /// The comments on `draft` that its agent has not got yet.
    #[must_use]
    pub fn unsent(&self, draft: &PostId) -> Vec<PostId> {
        let looked = self
            .marks
            .get(draft)
            .and_then(|marks| marks.became.as_ref());
        let looked = looked.map(|(rank, ..)| rank);
        let of = self.drafts.comments.iter().filter(|(_, of)| *of == draft);
        let new = of.filter(|(rank, _)| looked.is_none_or(|looked| *rank > looked));
        let new = new.map(|((_, id), _)| id).filter(|id| !self.is_gone(id));
        new.cloned().collect()
    }
}
