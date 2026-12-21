//! The input and password prompts (@inquirer/input, @inquirer/password): a
//! question with its default in parentheses until typed over, an answer that
//! is checked as it is submitted (the reason shown under the question, the
//! text kept to be corrected), and a secret shown as asterisks. The answer
//! line stays on screen.

use std::time::Instant;

use super::ansi::CURSOR_HIDE;
use super::keys::{Line, Name};
use super::prompt::{Frame, View};
use super::theme::Theme;

/// Whether a submitted answer stands.
pub type Validate<'a> = &'a dyn Fn(&str) -> Result<(), String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Idle,
    Loading,
    Done,
}

/// Where a submitted answer is between its loading frame and its outcome: a
/// refusal shows in two frames (the reason, then the prompt ready again).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Settling {
    Checking(String, Result<(), String>),
    /// An accepted answer, not yet shown as the text (a default taken by Enter).
    Accepted(String),
    /// The text is what was accepted; the prompt is about to finish.
    Finishing,
    Refused,
}

/// An input prompt.
pub struct Input<'a> {
    pub message: String,
    /// What an empty answer means, shown as `(default)` until typed over.
    pub default: String,
    pub validate: Option<Validate<'a>>,
    default_shown: bool,
    value: String,
    status: Status,
    error: Option<String>,
    /// The outcome of a validation, applied after the loading frame is drawn.
    pending: Option<Settling>,
    changed: bool,
}

impl<'a> Input<'a> {
    #[must_use]
    pub fn new(message: impl Into<String>, default: impl Into<String>) -> Self {
        let default = default.into();
        Self {
            message: message.into(),
            default_shown: !default.is_empty(),
            default,
            validate: None,
            value: String::new(),
            status: Status::Idle,
            error: None,
            pending: None,
            changed: true,
        }
    }

    #[must_use]
    pub fn validated(mut self, validate: Validate<'a>) -> Self {
        self.validate = Some(validate);
        self
    }

    /// The answer once settled, trimmed as the caller asked.
    #[must_use]
    pub fn answer(&self) -> Option<String> {
        (self.status == Status::Done).then(|| self.value.clone())
    }

    fn prefix(&self, theme: Theme) -> String {
        if self.status == Status::Done {
            theme.prefix_done()
        } else {
            theme.prefix_idle()
        }
    }
}

impl View for Input<'_> {
    type Answer = String;

    fn key(&mut self, keypress: &super::keys::Keypress, rl: &mut Line, _now: Instant) {
        if self.status != Status::Idle {
            return;
        }
        let name = keypress.key.name;
        if name.is_enter() {
            let answer = if self.value.is_empty() {
                self.default.clone()
            } else {
                self.value.clone()
            };
            self.status = Status::Loading;
            let result = match self.validate {
                Some(check) => check(&answer),
                None => Ok(()),
            };
            self.pending = Some(Settling::Checking(answer, result));
            self.changed = true;
        } else if name == Name::Backspace && self.value.is_empty() {
            self.default_shown = false;
            self.changed = true;
        } else if name == Name::Tab && self.value.is_empty() && self.default_shown {
            // Tab takes the default into the line to be edited.
            self.default_shown = false;
            rl.clear();
            let _ = rl.insert(&self.default.clone());
            self.value = self.default.clone();
            self.changed = true;
        } else {
            // A key that changes neither the text nor the reason shown is no change.
            if self.value != rl.line || self.error.is_some() {
                self.value.clone_from(&rl.line);
                self.error = None;
                self.changed = true;
            }
        }
    }

    fn after_draw(&mut self, rl: &mut Line) -> bool {
        let mut stage = self.pending.take();
        // An accepted answer changes three things, each drawn when it changes:
        // the reason of an earlier refusal goes, the text becomes the answer, the prompt is done.
        if let Some(Settling::Checking(answer, Ok(()))) = stage {
            stage = Some(Settling::Accepted(answer));
            if self.error.take().is_some() {
                self.pending = stage;
                self.changed = true;
                return true;
            }
        }
        if let Some(Settling::Accepted(answer)) = stage {
            stage = Some(Settling::Finishing);
            if self.value != answer {
                self.value = answer;
                self.pending = stage;
                self.changed = true;
                return true;
            }
        }
        match stage {
            None | Some(Settling::Checking(_, Ok(())) | Settling::Accepted(_)) => false,
            Some(Settling::Finishing) => {
                self.status = Status::Done;
                self.changed = true;
                true
            }
            Some(Settling::Checking(_, Err(message))) => {
                // The text goes back into the line to be corrected in place.
                rl.clear();
                let _ = rl.insert(&self.value);
                self.error = Some(message);
                self.pending = Some(Settling::Refused);
                self.changed = true;
                true
            }
            Some(Settling::Refused) => {
                self.status = Status::Idle;
                self.changed = true;
                true
            }
        }
    }

    fn frame(&mut self, _rl: &mut Line, theme: &Theme, _columns: usize) -> Frame {
        let mut parts = vec![self.prefix(*theme), theme.message(&self.message)];
        if self.default_shown && self.status != Status::Done && self.value.is_empty() {
            parts.push(theme.default_answer(&self.default));
        }
        let shown = if self.status == Status::Done {
            theme.answer(&self.value)
        } else {
            self.value.clone()
        };
        parts.push(shown);
        Frame {
            content: parts.join(" "),
            bottom: self
                .error
                .as_deref()
                .map_or_else(String::new, |e| theme.error(e)),
        }
    }

    fn answer(&self) -> Option<String> {
        (self.status == Status::Done).then(|| self.value.clone())
    }

    fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

/// A password prompt: the typed text shown as `mask`, or hidden.
pub struct Password<'a> {
    pub message: String,
    /// The character each typed one shows as (`None` hides the length too).
    pub mask: Option<char>,
    pub validate: Option<Validate<'a>>,
    /// Ctrl-T shows the text while the prompt is open.
    pub toggle_mask: bool,
    value: String,
    revealed: bool,
    status: Status,
    error: Option<String>,
    pending: Option<Settling>,
    changed: bool,
}

impl<'a> Password<'a> {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            mask: None,
            validate: None,
            toggle_mask: true,
            value: String::new(),
            revealed: false,
            status: Status::Idle,
            error: None,
            pending: None,
            changed: true,
        }
    }

    #[must_use]
    pub fn masked(mut self, mask: char) -> Self {
        self.mask = Some(mask);
        self
    }

    #[must_use]
    pub fn validated(mut self, validate: Validate<'a>) -> Self {
        self.validate = Some(validate);
        self
    }
}

impl View for Password<'_> {
    type Answer = String;

    fn key(&mut self, keypress: &super::keys::Keypress, rl: &mut Line, _now: Instant) {
        if self.status != Status::Idle {
            return;
        }
        let key = keypress.key;
        if key.name.is_enter() {
            self.status = Status::Loading;
            let result = match self.validate {
                Some(check) => check(&self.value),
                None => Ok(()),
            };
            self.pending = Some(Settling::Checking(self.value.clone(), result));
            self.changed = true;
        } else if self.toggle_mask && key.ctrl && key.name == Name::Char('t') {
            self.revealed = !self.revealed;
            self.changed = true;
        } else {
            // A key that changes neither the text nor the reason shown is no change.
            if self.value != rl.line || self.error.is_some() {
                self.value.clone_from(&rl.line);
                self.error = None;
                self.changed = true;
            }
        }
    }

    fn after_draw(&mut self, rl: &mut Line) -> bool {
        match self.pending.take() {
            None | Some(Settling::Accepted(_) | Settling::Finishing) => false,
            Some(Settling::Checking(answer, Ok(()))) => {
                self.error = None;
                self.value = answer;
                self.status = Status::Done;
                self.changed = true;
                true
            }
            Some(Settling::Checking(_, Err(message))) => {
                rl.clear();
                let _ = rl.insert(&self.value);
                self.error = Some(message);
                self.pending = Some(Settling::Refused);
                self.changed = true;
                true
            }
            Some(Settling::Refused) => {
                self.status = Status::Idle;
                self.changed = true;
                true
            }
        }
    }

    fn frame(&mut self, _rl: &mut Line, theme: &Theme, _columns: usize) -> Frame {
        let shown = if self.toggle_mask && self.revealed && self.status == Status::Idle {
            self.value.clone()
        } else if let Some(mask) = self.mask {
            mask.to_string().repeat(self.value.chars().count())
        } else if self.status != Status::Done {
            theme.help("[input is masked]")
        } else {
            String::new()
        };
        let shown = if self.status == Status::Done {
            theme.answer(&shown)
        } else if self.mask.is_none() {
            format!("{shown}{CURSOR_HIDE}")
        } else {
            shown
        };
        let content = format!(
            "{} {} {shown}",
            self.prefix(*theme),
            theme.message(&self.message)
        );
        let mut bottom = Vec::new();
        if let Some(error) = &self.error {
            bottom.push(theme.error(error));
        }
        if self.toggle_mask && self.status == Status::Idle {
            bottom.push(theme.keys_help_tip(&[("ctrl+t", "toggle visibility")]));
        }
        Frame {
            content,
            bottom: bottom.join("\n"),
        }
    }

    fn answer(&self) -> Option<String> {
        (self.status == Status::Done).then(|| self.value.clone())
    }

    fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

impl Password<'_> {
    fn prefix(&self, theme: Theme) -> String {
        if self.status == Status::Done {
            theme.prefix_done()
        } else {
            theme.prefix_idle()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::keys::Keypress;
    use crate::ui::prompt::View;

    fn enter() -> Keypress {
        crate::ui::keys::named(Name::Return)
    }

    /// Draw what is pending, as the engine does: until the view has nothing more to settle.
    fn settle(view: &mut impl View, rl: &mut Line) {
        while view.after_draw(rl) {}
    }

    /// Type `text` the way a terminal does: into the line, then as a key.
    fn type_into(view: &mut impl View, rl: &mut Line, text: &str) {
        for c in text.chars() {
            rl.insert(&c.to_string());
            view.key(&crate::ui::keys::typed(c), rl, Instant::now());
        }
    }

    #[test]
    fn a_valid_answer_settles_and_an_invalid_one_stays_to_be_corrected() {
        let now = Instant::now();
        let mut rl = Line::default();
        let short = |value: &str| {
            if value.len() >= 3 {
                Ok(())
            } else {
                Err("too short".to_owned())
            }
        };
        let mut input = Input::new("Name:", "work").validated(&short);
        type_into(&mut input, &mut rl, "ab");
        input.key(&enter(), &mut rl, now);
        assert!(input.answer().is_none(), "the loading frame comes first");
        assert!(
            input.after_draw(&mut rl),
            "the refusal is the first thing to draw"
        );
        settle(&mut input, &mut rl);
        let frame = input.frame(&mut rl, &Theme::plain(), 80);
        assert_eq!(
            (frame.content.as_str(), frame.bottom.as_str()),
            ("? Name: ab", "> too short")
        );
        assert_eq!(rl.line, "ab", "the text is kept to be corrected");
        type_into(&mut input, &mut rl, "c");
        input.key(&enter(), &mut rl, now);
        settle(&mut input, &mut rl);
        assert_eq!(input.answer().as_deref(), Some("abc"));
    }

    #[test]
    fn the_default_is_taken_by_enter_and_by_tab() {
        let now = Instant::now();
        let mut rl = Line::default();
        let mut input = Input::new("Name:", "work");
        let frame = input.frame(&mut rl, &Theme::plain(), 80);
        assert_eq!(frame.content, "? Name: (work) ");
        input.key(&enter(), &mut rl, now);
        settle(&mut input, &mut rl);
        assert_eq!(input.answer().as_deref(), Some("work"));
        let mut tab = Input::new("Name:", "home");
        let mut rl2 = Line::default();
        rl2.insert("\t");
        tab.key(&crate::ui::keys::named(Name::Tab), &mut rl2, now);
        assert_eq!(
            (
                tab.frame(&mut rl2, &Theme::plain(), 80).content,
                rl2.line.clone()
            ),
            ("? Name: home".into(), "home".into())
        );
    }

    #[test]
    fn a_password_shows_asterisks_and_its_keys() {
        let now = Instant::now();
        let mut rl = Line::default();
        let len = |value: &str| {
            if value.len() >= 4 {
                Ok(())
            } else {
                Err("short".to_owned())
            }
        };
        let mut password = Password::new("Paste key:").masked('*').validated(&len);
        type_into(&mut password, &mut rl, "abc");
        password.key(&enter(), &mut rl, now);
        settle(&mut password, &mut rl);
        let frame = password.frame(&mut rl, &Theme::plain(), 80);
        assert_eq!(frame.content, "? Paste key: ***");
        assert_eq!(frame.bottom, "> short\nctrl+t toggle visibility");
        type_into(&mut password, &mut rl, "d");
        password.key(&enter(), &mut rl, now);
        settle(&mut password, &mut rl);
        assert_eq!(
            password.frame(&mut rl, &Theme::plain(), 80).content,
            "✔ Paste key: ****"
        );
        assert_eq!(password.answer().as_deref(), Some("abcd"));
    }
}
