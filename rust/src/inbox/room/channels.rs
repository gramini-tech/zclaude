//! What of a conversation stands in a channel as well.

use super::asks::Settled;
use super::seen::Seen;
use super::{Room, Sort};
use crate::inbox::channels::Channel;
use crate::inbox::post::PostId;

impl Room {
    /// Whether the person has decided the question that `id` asks, or looked `id` through.
    pub(super) fn is_decided(&self, id: &PostId) -> bool {
        let became = self.marks.get(id).and_then(|marks| marks.became.as_ref());
        became.is_some()
    }

    fn decided(&self) -> impl Iterator<Item = &PostId> {
        let asked = self.questions.values().filter_map(|question| {
            let (post, ..) = question.asked.as_ref()?;
            let settled = question.settled();
            let is_yours = matches!(settled, Settled::Answered { .. } | Settled::Changed { .. });
            is_yours.then_some(post)
        });
        asked.chain(self.papers().filter(|id| self.is_decided(id)))
    }

    /// Those that no newer version stands for.
    fn newest_papers(&self) -> impl Iterator<Item = &PostId> {
        let is_last = |id: &&PostId| self.marks.get(*id).is_none_or(|marks| marks.next.is_none());
        self.papers().filter(is_last)
    }

    fn troubles(&self) -> impl Iterator<Item = &PostId> {
        let lines = self.lines.iter();
        let troubles = lines.filter(|(_, line)| line.sort == Sort::Trouble);
        troubles.map(|(id, _)| id)
    }

    /// The posts that `channel` shows of this conversation, from `after` on.
    #[must_use]
    pub fn seen_in(&self, channel: Channel, after: u64) -> Vec<Seen> {
        let seen = |ids: &mut dyn Iterator<Item = &PostId>| {
            let seen = ids.filter_map(|id| self.one_seen(id));
            seen.filter(|seen| seen.at_ms >= after).collect()
        };
        match channel {
            Channel::Decisions => seen(&mut self.decided()),
            Channel::Papers => seen(&mut self.newest_papers()),
            Channel::Trouble => seen(&mut self.troubles()),
            Channel::All | Channel::Memory | Channel::UserNotes => Vec::new(),
        }
    }
}
