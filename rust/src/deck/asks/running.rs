//! The question whether a command is to run that only the person may: in a terminal, as another one, or not.

use super::{Panel, Pressed};
use crate::session::ask::Want;
use crate::session::ask::run::Hands;

const CHOICES: [&str; 3] = ["Run it here", "Change it", "No"];
const RUN: usize = 0;
const CHANGE: usize = 1;
/// Where it starts: no key that was meant for something else gives root.
const NO: usize = 2;

impl Panel {
    pub(super) fn offers_to_run(&mut self) {
        let labels = CHOICES.map(|label| (label.to_owned(), String::new()));
        self.choose_from(labels.into(), NO);
    }

    pub(super) fn chose_to_run(&mut self) -> Pressed {
        let now = match &self.ask.want {
            Want::Run(command) if self.at == CHANGE => command.command.clone(),
            _ => String::new(),
        };
        if self.at == RUN {
            return Pressed::Run;
        }
        // The other command, or why not.
        self.editor.set(&now);
        self.typing = true;
        Pressed::Redraw
    }

    /// Leave what was being written for the choice before it. Whether there was one.
    pub fn goes_back(&mut self) -> bool {
        let back = self.typing && matches!(self.ask.want, Want::Run(_));
        self.typing &= !back;
        back
    }

    /// What was typed, as the answer.
    pub(super) fn submit(&mut self, text: &str) -> Pressed {
        if !matches!(self.ask.want, Want::Run(_)) {
            return self.fills(text);
        }
        let text = text.trim().to_owned();
        let says = match self.at {
            CHANGE if text.is_empty() => {
                self.typing = false;
                return Pressed::Redraw;
            }
            CHANGE => Hands::Command(text),
            _ => Hands::Deny(text),
        };
        Pressed::Answer(says.answer())
    }
}
