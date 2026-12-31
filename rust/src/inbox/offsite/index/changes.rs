//! What changes in the lists.

use super::{Index, Part, Volume};
use crate::inbox::books::month;
use crate::inbox::chat::Chat;
use crate::session::ids::PileId;

impl Index {
    fn volume(&mut self, month: String) -> &mut Volume {
        self.changed.insert(month.clone());
        let volume = self.volumes.entry(month.clone()).or_default();
        volume.month = month;
        volume
    }

    /// Take in what was read. Two leaders may both have begun a month: it becomes one.
    pub(in crate::inbox::offsite) fn takes(&mut self, volume: Volume) {
        let month = volume.month.clone();
        let Some(into) = self.volumes.get_mut(&month) else {
            self.volumes.insert(month, volume);
            return;
        };
        into.parts.extend(volume.parts);
        for (pile, files) in volume.piles {
            into.piles.entry(pile).or_insert(files);
        }
        self.changed.insert(month);
        self.out.extend(volume.file);
    }

    /// `part` lies in `file`, in the place of those in `old`.
    pub(in crate::inbox::offsite) fn puts(&mut self, file: String, part: Part, old: &[String]) {
        let volume = self.volume(month(part.born));
        volume.parts.retain(|file, _| !old.contains(file));
        volume.parts.insert(file, part);
        self.out.extend_from_slice(old);
        self.made += 1;
    }

    pub(in crate::inbox::offsite) fn puts_pile(
        &mut self,
        month: String,
        pile: PileId,
        files: Vec<String>,
    ) {
        self.made += files.len();
        self.volume(month).piles.insert(pile, files);
    }

    /// Leave out the pictures of which `is_out` says so.
    pub(in crate::inbox::offsite) fn leaves_out(
        &mut self,
        is_out: impl Fn(&PileId, &[String]) -> bool,
    ) {
        for (month, volume) in &mut self.volumes {
            let before = volume.piles.len();
            volume.piles.retain(|pile, files| {
                let is_out = is_out(pile, files);
                if is_out {
                    self.out.append(files);
                }
                !is_out
            });
            if volume.piles.len() != before {
                self.changed.insert(month.clone());
            }
        }
    }

    /// Leave out the pictures and files that no post of `chat` shows any more.
    pub fn leaves_out_unseen(&mut self, chat: &Chat) {
        let shown = chat.shown_files();
        self.leaves_out(|pile, _| !shown.contains(pile));
    }

    /// `file` is not there any more.
    pub(in crate::inbox::offsite) fn loses(&mut self, file: &String) {
        for (month, volume) in &mut self.volumes {
            if volume.parts.remove(file).is_some() {
                self.changed.insert(month.clone());
            }
        }
        self.leaves_out(|_, files| files.contains(file));
    }
}
