//! The rows of what goes on: calls that run, words that wait, and notices.

use std::time::Instant;

use serde_json::Value;

use super::{Deck, NOTICE};
use crate::ui::markdown::{BOLD, DIM, Span, inked, row};
use crate::ui::theme::Ink;

impl Deck {
    fn spinner(&self, now_ms: u64) -> String {
        let at = usize::try_from(now_ms / 80).unwrap_or(0);
        if self.look.ascii {
            ["|", "/", "-", "\\"]
                .get(at % 4)
                .copied()
                .unwrap_or("|")
                .to_owned()
        } else {
            let frames = self.look.theme.spinner();
            frames
                .get(at % frames.len().max(1))
                .cloned()
                .unwrap_or_default()
        }
    }

    /// ` · 12 s`: how long something has gone on, in whole seconds.
    fn took(&self, since_ms: u64, now_ms: u64) -> String {
        #[allow(clippy::cast_precision_loss)]
        let took = (now_ms.saturating_sub(since_ms) / 1000 * 1000) as f64;
        let took = crate::session::block::Unit::Ms.say(took);
        format!(" {} {took}", self.look.mark("·", "-"))
    }

    /// The calls that run, or a word that the turn does.
    pub(super) fn work_rows(&self, now_ms: u64) -> Vec<String> {
        if !self.view.working() {
            return Vec::new();
        }
        let spinner = self.spinner(now_ms);
        let running: Vec<_> = self.view.running().collect();
        let mut out: Vec<String> = running
            .iter()
            .take(3)
            .map(|call| {
                let spans = [
                    Span::plain(" "),
                    Span::new(&call.name, BOLD),
                    Span::plain(format!(" {}", call.about)),
                    Span::dim(self.took(call.since_ms, now_ms)),
                ];
                format!("{spinner}{}", row(self.look.indented(1), &spans))
            })
            .collect();
        if running.len() > 3 {
            let more = format!("  {} more running", running.len() - 3);
            out.push(row(self.look, &[Span::dim(more)]));
        }
        if running.is_empty() && self.view.stream().is_empty() && self.ask.is_none() {
            let (thinks, since) = self.view.quiet();
            let word = if thinks { "thinking" } else { "working" };
            let took = since
                .map(|since| self.took(since, now_ms))
                .unwrap_or_default();
            out.push(format!("{spinner} {word}{took}"));
        }
        out
    }

    /// What was said and is not read yet.
    pub(super) fn waiting_rows(&self) -> Vec<String> {
        let mark = self.look.mark("↳ ", "> ");
        let next = self.can.get("steer").and_then(Value::as_str) == Some("next_turn");
        let held = self.view.held().iter().map(|h| {
            let when = if next { " (next turn)" } else { "" };
            (h.text.as_str(), when)
        });
        let sending = self.sending.iter().map(|s| {
            let when = if self.connected {
                " (sending)"
            } else {
                " (queued)"
            };
            (s.text.as_str(), when)
        });
        held.chain(sending)
            .map(|(text, when)| {
                let room = self.look.indented(when.len());
                let line = row(room, &[Span::dim(mark), Span::plain(text)]);
                format!("{line}{when}")
            })
            .collect()
    }

    pub(super) fn banners(&self, now: Instant) -> Vec<String> {
        let mut out = Vec::new();
        let mut say = |text: String, face| out.push(row(self.look, &[Span::new(text, face)]));
        let yellow = inked(Ink::Yellow);
        if !self.connected {
            let queued = self.sending.len();
            let mark = self.look.mark("⚠", "!");
            let tail = if queued > 0 {
                format!(" {} {queued} queued", self.look.mark("·", "-"))
            } else {
                String::new()
            };
            say(format!("{mark} reconnecting{tail}"), yellow);
        }
        if self.table.stop_armed(now) && self.view.working() {
            say(
                format!("{} stop? esc again", self.look.mark("■", "x")),
                yellow,
            );
        }
        if self.table.leave_armed(now) {
            say(
                "ctrl-c again leaves; the session is kept".to_owned(),
                yellow,
            );
        }
        if let Some((text, at)) = &self.notice
            && now.duration_since(*at) < NOTICE
        {
            say(text.clone(), DIM);
        }
        out
    }
}
