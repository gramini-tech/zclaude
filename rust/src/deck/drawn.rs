//! The live rows, put together: what goes on, what is asked and typed, and the bar under it.

use std::time::Instant;

use super::asks::Panel;
use super::compose::Focus;
use super::{Deck, LIVE_ROWS, Team};
use crate::host::bar::{Bar, Segment};
use crate::ui::markdown::{self, clean};

impl Deck {
    /// What stands right over the draft.
    fn over_draft(&self, now: Instant) -> Vec<String> {
        let mut rows = self.banners(now);
        rows.extend(self.offer.drawn(self.look));
        rows
    }

    /// The bar, with what this screen adds to it.
    fn footer(&self, now_ms: u64) -> String {
        let width = u16::try_from(self.look.width).unwrap_or(u16::MAX);
        let mut bar = self.live.as_ref().map_or_else(
            || {
                let account = format!("{} {}", self.look.mark("●", "*"), clean(self.profile()));
                let mut bar = Bar::default();
                bar.segments.push(Segment::said(100, account));
                bar
            },
            |live| Bar::for_session(live, self.profile(), None, self.colour, now_ms).routed(),
        );
        let session: String = self.id.as_str().chars().take(8).collect();
        bar.segments.push(Segment::said(12, clean(&session)));
        if let Some(tier) = self.view.chosen().tier.as_deref() {
            bar.segments.push(Segment::said(35, clean(tier)));
        }
        let members: Vec<&Team> = self
            .teams
            .iter()
            .filter(|t| t.root == self.id.as_str() && t.id != self.id.as_str())
            .collect();
        if !members.is_empty() {
            let busy = members.iter().filter(|t| t.state == "working").count();
            let mark = self.look.mark("⑂", "members");
            let text = format!("{mark} {busy}/{}", members.len());
            bar.segments.push(Segment::said(82, text));
        }
        if let Some(room) = self.view.room() {
            bar.segments
                .push(Segment::said(81, format!("{room}% of window")));
        }
        let keys = match self.focus() {
            Focus::Writing => self.look.mark("⏎ send • ⌥⏎ line", "enter send"),
            Focus::Running => self.look.mark("⏎ send • esc stop", "enter send, esc stop"),
            Focus::Question => self
                .look
                .mark("⏎ choose • esc back", "enter choose, esc back"),
        };
        bar.segments.push(Segment::said(11, keys.to_owned()));
        bar.line(width, self.colour)
    }

    /// The live rows for a terminal `height` rows high, and where the cursor is in them as
    /// (row, cell). What matters least is left out first.
    #[must_use]
    pub fn screen(
        &self,
        height: usize,
        now: Instant,
        now_ms: u64,
    ) -> (Vec<String>, (usize, usize)) {
        let most = height.saturating_sub(1).clamp(2, LIVE_ROWS);
        let typing_there = self.focused && self.panel().is_some_and(Panel::is_typing);
        let pointer = self.look.mark("❯ ", "> ");
        let (mut draft, mut cursor) =
            self.composer
                .rows(pointer, self.look.width, (most - 1).min(5), false);
        let mut room = most.saturating_sub(1 + draft.len());

        let waiting = self.open_asks().len();
        let (mut panel, mut at) = self
            .panel()
            .map(|p| p.rows(self.look, self.focused, waiting))
            .unwrap_or_default();
        if panel.len() > room {
            // The title and the end, where the choices and the typing are.
            let cut = panel.len() - room;
            if room > 1 {
                panel.drain(1..=cut);
                at = at.map(|(r, c)| (r.saturating_sub(cut), c));
            } else {
                panel.truncate(room);
                at = None;
            }
        }
        room -= panel.len();

        let mut take = |mut rows: Vec<String>| {
            rows.truncate(room);
            room -= rows.len();
            rows
        };
        let banners = take(self.over_draft(now));
        let work = take(self.work_rows(now_ms));
        let said = take(self.waiting_rows());
        let words = self.view.stream();
        let stream = if words.is_empty() {
            Vec::new()
        } else {
            let all = markdown::render(&words, self.look);
            let skip = all.len().saturating_sub(room.min(4));
            all.into_iter().skip(skip).collect()
        };

        let mut rows = stream;
        rows.extend(work);
        rows.extend(said);
        let panel_from = rows.len();
        rows.extend(panel);
        rows.extend(banners);
        let draft_from = rows.len();
        match at.filter(|_| typing_there) {
            Some((r, c)) => cursor = (panel_from + r, c),
            None => cursor.0 += draft_from,
        }
        rows.append(&mut draft);
        rows.push(self.footer(now_ms));
        (rows, cursor)
    }
}
