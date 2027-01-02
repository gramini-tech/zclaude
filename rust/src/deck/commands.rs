//! What a person asks of the screen itself, by name: `/new`, `/resume`, `/rewind` and the like.

use std::time::Instant;

use serde_json::{Value, json};

use super::window::Hand;
use super::{COPY_MAX, Deck, HELP, Out, osc52};
use crate::session::ground::Ground;
use crate::session::ids::SessionId;
use crate::session::order::What;

impl Deck {
    /// The screen's own commands. `None`: not one of them, so it goes to the session as text.
    pub(super) fn command(&mut self, text: &str, now: Instant) -> Option<Vec<Out>> {
        let (name, rest) = text.split_once(' ').unwrap_or((text, ""));
        let rest = rest.trim();
        // The session answers for itself what is about it, the same on every surface.
        let has_own = self.can.get("commands") == Some(&Value::Bool(true));
        if has_own && matches!(name, "/compact" | "/compress") {
            return None;
        }
        Some(match name {
            "/help" => {
                for line in HELP.lines() {
                    self.print_note(line);
                }
                if has_own {
                    return None;
                }
                Vec::new()
            }
            "/new" | "/clear" => self.new_session(now),
            "/resume" | "/continue" => vec![Out::Resume(rest.into())],
            "/rewind" | "/undo" | "/checkpoint" => {
                self.rewind(now);
                Vec::new()
            }
            "/terminal" => vec![Out::Terminal(Hand::Shell)],
            "/compact" => self.compact(now),
            "/copy" => self.copy(rest, now),
            "/show" => self.show(rest, now),
            "/model" | "/effort" | "/mode" => self.set(rest, now),
            _ => return None,
        })
    }

    fn compact(&mut self, now: Instant) -> Vec<Out> {
        if self.can.get("compact") == Some(&Value::Bool(true)) {
            return vec![self.own_order(&What::compact())];
        }
        self.say_notice("This session cannot be folded up from here.", now);
        Vec::new()
    }

    fn show(&mut self, which: &str, now: Instant) -> Vec<Out> {
        let name = which.trim_start_matches('#');
        if name.is_empty() {
            self.say_notice("Which output? /show 12", now);
            return Vec::new();
        }
        vec![Out::Show(name.into())]
    }

    fn new_session(&mut self, now: Instant) -> Vec<Out> {
        let Some(opened) = self.view.opened() else {
            self.say_notice("This session is not read yet.", now);
            return Vec::new();
        };
        vec![Out::Open(json!({
            "id": SessionId::fresh(), "ground": Ground::at(&opened.cwd), "harness": opened.harness,
            "profile": opened.profile, "tier": opened.tier, "image": opened.image,
        }))]
    }

    /// Copy the last reply, or the one that is `which` back.
    fn copy(&mut self, which: &str, now: Instant) -> Vec<Out> {
        let back = which.parse::<usize>().unwrap_or(1).max(1);
        let reply = self.view.reply(back - 1).unwrap_or_default();
        let (notice, out) = if reply.is_empty() {
            ("There is no such reply to copy yet.", Vec::new())
        } else if reply.len() > COPY_MAX {
            (
                "The reply is too long for the terminal's clipboard.",
                Vec::new(),
            )
        } else {
            ("Copied.", vec![Out::Raw(osc52(&reply))])
        };
        self.say_notice(notice, now);
        out
    }
}
