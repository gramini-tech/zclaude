//! The select prompt (@inquirer/select): a question, a page of choices with
//! the highlighted one marked `❯` and its description under the page, moved
//! with the arrow keys, a typed number or a typed prefix, and chosen with
//! Enter. Its answer line stays on screen as `✔ question answer`. The host's
//! menu runs the same component: a heading line above the choices, more keys
//! in the footer, and a digit that chooses its line at once ([`Select::choose`]).

use std::time::{Duration, Instant};

use super::ansi::{CURSOR_HIDE, signed, unsigned};
use super::keys::{Line, Name};
use super::prompt::Frame;
use super::screen::wrap_content;
use super::theme::Theme;

/// One row of the list: a choice, or a separator line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Choice {
        name: String,
        value: String,
        /// Shown under the page while the row is highlighted.
        description: Option<String>,
        /// What the answer line says (the name unless set).
        short: String,
    },
    /// A dim rule between groups of choices.
    Separator,
    /// A line above the choices (a table's column names), never highlighted.
    Heading(String),
}

impl Item {
    /// A choice with its value, named as its value.
    #[must_use]
    pub fn choice(value: &str, description: Option<&str>) -> Self {
        Self::Choice {
            name: value.to_owned(),
            value: value.to_owned(),
            description: description.map(str::to_owned),
            short: value.to_owned(),
        }
    }

    /// A choice whose name and value differ.
    #[must_use]
    pub fn named(name: &str, value: &str, description: Option<&str>) -> Self {
        Self::Choice {
            name: name.to_owned(),
            value: value.to_owned(),
            description: description.map(str::to_owned),
            short: name.to_owned(),
        }
    }

    /// A line above the choices that no key moves to.
    #[must_use]
    pub fn heading(text: &str) -> Self {
        Self::Heading(text.to_owned())
    }

    fn navigable(&self) -> bool {
        matches!(self, Self::Choice { .. })
    }
}

/// Where the highlighted row sits in a page that scrolls.
#[derive(Debug, Default, Clone, Copy)]
struct Pointer {
    last: Option<usize>,
    last_active: Option<usize>,
}

/// A select prompt. Values are strings, as every zclaude choice is a word.
#[derive(Debug, Clone)]
pub struct Select {
    pub message: String,
    pub items: Vec<Item>,
    /// The value started on; the first choice when it is not among them.
    pub default: Option<String>,
    /// Whether the list wraps at its ends (it does unless told not to).
    pub loop_: bool,
    pub page_size: usize,
    /// More keys named in the footer after the arrows and Enter (a host's own: `q close`).
    pub extra_keys: Vec<(&'static str, &'static str)>,
    active: usize,
    done: bool,
    error: Option<String>,
    /// When the typed number or prefix is cleared from the line.
    search_timeout: Option<Instant>,
    pointer: Pointer,
    changed: bool,
}

impl Select {
    #[must_use]
    pub fn new(message: impl Into<String>, items: Vec<Item>) -> Self {
        Self {
            message: message.into(),
            items,
            default: None,
            loop_: true,
            page_size: 7,
            extra_keys: Vec::new(),
            active: 0,
            done: false,
            error: None,
            search_timeout: None,
            pointer: Pointer::default(),
            changed: true,
        }
    }

    #[must_use]
    pub fn default(mut self, value: &str) -> Self {
        self.default = Some(value.to_owned());
        self
    }

    /// Name more keys in the footer, after the arrows and Enter.
    #[must_use]
    pub fn keys(mut self, keys: &[(&'static str, &'static str)]) -> Self {
        self.extra_keys = keys.to_vec();
        self
    }

    /// Choose the `n`th choice (from 0) at once, as a digit does; `false` when there is no such
    /// choice, and nothing moved.
    pub fn choose(&mut self, n: usize) -> bool {
        let Some(at) = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(at, item)| item.navigable().then_some(at))
            .nth(n)
        else {
            return false;
        };
        self.active = at;
        self.changed = true;
        self.done = true;
        true
    }

    /// Where the list starts: the default when it is a choice, else the first choice.
    pub fn start(&mut self) {
        let default_at = self.default.as_ref().and_then(|d| {
            self.items
                .iter()
                .position(|item| matches!(item, Item::Choice { value, .. } if value == d))
        });
        self.active =
            default_at.unwrap_or_else(|| self.items.iter().position(Item::navigable).unwrap_or(0));
    }

    fn bounds(&self) -> (usize, usize) {
        let first = self.items.iter().position(Item::navigable).unwrap_or(0);
        let last = self
            .items
            .iter()
            .rposition(Item::navigable)
            .unwrap_or(first);
        (first, last)
    }

    fn selected(&self) -> &Item {
        self.items.get(self.active).unwrap_or(&NO_ITEM)
    }

    fn render_item(&self, index: usize, theme: Theme) -> String {
        match self.items.get(index).unwrap_or(&NO_ITEM) {
            Item::Separator => format!(" {}", theme.separator()),
            Item::Heading(text) => format!(" {}", theme.help(text)),
            Item::Choice { name, .. } => {
                let cursor = if index == self.active { "❯" } else { " " };
                let line = format!("{cursor} {name}");
                if index == self.active {
                    theme.highlight(&line)
                } else {
                    line
                }
            }
        }
    }

    /// The page of rows shown (Node's `usePagination`).
    fn page(&mut self, theme: Theme, columns: usize) -> String {
        let items = &self.items;
        let page_size = self.page_size;
        let rendered: Vec<Vec<String>> = items
            .iter()
            .enumerate()
            .map(|(index, _)| {
                wrap_content(&self.render_item(index, theme), columns)
                    .text
                    .split('\n')
                    .map(str::to_owned)
                    .collect()
            })
            .collect();
        let rendered_length: usize = rendered.iter().map(Vec::len).sum();
        let active = self.active;
        // Where the pointer goes, following the previous render.
        let middle = page_size / 2;
        let default_position: usize = rendered.iter().take(active).map(Vec::len).sum();
        let pointer = if rendered_length <= page_size {
            default_position
        } else if self.loop_ {
            let last = self.pointer.last.unwrap_or(active);
            match self.pointer.last_active {
                Some(last_active) if last_active < active && active - last_active < page_size => {
                    let step = if active - last_active == 1 {
                        (last + rendered.get(last_active).map_or(0, Vec::len))
                            .min(default_position.max(last))
                    } else {
                        last + active - last_active
                    };
                    middle.min(step)
                }
                _ => last,
            }
        } else {
            let under: usize = rendered.iter().skip(active).map(Vec::len).sum();
            if under < page_size - middle {
                page_size - under
            } else {
                default_position.min(middle)
            }
        };
        self.pointer = Pointer {
            last: Some(pointer),
            last_active: Some(active),
        };
        // The page, one slot per row, filled from the highlighted item outwards.
        let mut page: Vec<Option<String>> = vec![None; page_size];
        let active_item: Vec<String> = rendered.get(active).cloned().unwrap_or_default();
        let active_item: Vec<String> = active_item.into_iter().take(page_size).collect();
        let position = if pointer + active_item.len() <= page_size {
            pointer
        } else {
            page_size.saturating_sub(active_item.len())
        };
        splice(&mut page, position, active_item.len(), &active_item);
        let mut visited = std::collections::BTreeSet::from([active]);
        // A list with nothing in it has no index arithmetic (a zero length would divide by zero).
        let bound = |n: isize| unsigned(n.rem_euclid(signed(items.len().max(1))));
        let wrapping = self.loop_ && rendered_length > page_size;
        let mut below = position + active_item.len();
        let mut item = bound(signed(active) + 1);
        while below < page_size
            && !visited.contains(&item)
            && (if wrapping {
                item != active
            } else {
                item > active
            })
        {
            let lines = rendered.get(item).cloned().unwrap_or_default();
            let add: Vec<String> = lines.into_iter().take(page_size - below).collect();
            splice(&mut page, below, add.len(), &add);
            visited.insert(item);
            below += add.len();
            item = bound(signed(item) + 1);
        }
        let mut buffer = signed(position) - 1;
        item = bound(signed(active) - 1);
        while buffer >= 0
            && !visited.contains(&item)
            && (if wrapping {
                item != active
            } else {
                item < active
            })
        {
            let lines = rendered.get(item).cloned().unwrap_or_default();
            let keep = lines.len().saturating_sub(unsigned(buffer) + 1);
            let add: Vec<String> = lines.into_iter().skip(keep).collect();
            let at = unsigned(buffer + 1 - signed(add.len()));
            splice(&mut page, at, add.len(), &add);
            visited.insert(item);
            buffer -= signed(add.len());
            item = bound(signed(item) - 1);
        }
        page.into_iter().flatten().collect::<Vec<_>>().join("\n")
    }

    /// The value of the highlighted choice (empty on a line that is not one).
    #[must_use]
    pub fn value(&self) -> String {
        match self.selected() {
            Item::Choice { value, .. } => value.clone(),
            Item::Separator | Item::Heading(_) => String::new(),
        }
    }
}

/// Replace `count` slots at `at` with `lines` (Array.prototype.splice).
fn splice(page: &mut [Option<String>], at: usize, count: usize, lines: &[String]) {
    for (n, line) in lines.iter().enumerate() {
        if let Some(slot) = page.get_mut(at + n) {
            *slot = Some(line.clone());
        }
    }
    for n in lines.len()..count {
        if let Some(slot) = page.get_mut(at + n) {
            *slot = None;
        }
    }
}

/// What an out-of-range row is: nothing to choose.
static NO_ITEM: Item = Item::Separator;

const SEARCH_TIMEOUT: Duration = Duration::from_millis(700);

impl super::prompt::View for Select {
    type Answer = String;

    fn key(&mut self, keypress: &super::keys::Keypress, rl: &mut Line, now: Instant) {
        self.search_timeout = None;
        if self.error.is_some() {
            self.error = None;
            self.changed = true;
        }
        let key = keypress.key;
        let (first, last) = self.bounds();
        if key.name.is_enter() {
            self.done = true;
            self.changed = true;
        } else if key.name == Name::Up || key.name == Name::Down {
            rl.clear();
            let up = key.name == Name::Up;
            // Nothing navigable in the list: no key moves, and the walk below is bounded.
            let choiceless = !self.items.iter().any(Item::navigable);
            if !choiceless
                && (self.loop_ || (up && self.active != first) || (!up && self.active != last))
            {
                let offset = if up { -1isize } else { 1 };
                let len = signed(self.items.len());
                let mut next = signed(self.active);
                // At most `len` steps (every item looked at once).
                for _ in 0..self.items.len() {
                    next = (next + offset + len) % len;
                    if self.items.get(unsigned(next)).is_some_and(Item::navigable) {
                        break;
                    }
                }
                self.active = unsigned(next);
                self.changed = true;
            }
        } else if key.name.is_number()
            && !rl.line.is_empty()
            && rl.line.chars().all(|c| c.is_ascii_digit())
        {
            let wanted = rl.line.parse::<usize>().ok();
            let mut selectable = 0usize;
            let found = self.items.iter().position(|item| {
                if !item.navigable() {
                    return false;
                }
                let here = selectable;
                selectable += 1;
                Some(here) == wanted.and_then(|w| w.checked_sub(1))
            });
            if let Some(at) = found
                && at != self.active
            {
                self.active = at;
                self.changed = true;
            }
            self.search_timeout = Some(now + SEARCH_TIMEOUT);
        } else if key.name == Name::Backspace {
            rl.clear();
        } else if !rl.line.is_empty() {
            // A typed prefix: the first choice whose name starts with it.
            let term = rl.line.to_lowercase();
            if let Some(at) = self.items.iter().position(|item| match item {
                Item::Choice { name, .. } => name.to_lowercase().starts_with(&term),
                Item::Separator | Item::Heading(_) => false,
            }) && at != self.active
            {
                self.active = at;
                self.changed = true;
            }
            self.search_timeout = Some(now + SEARCH_TIMEOUT);
        } else {
            rl.clear();
        }
    }

    fn frame(&mut self, _rl: &mut Line, theme: &Theme, columns: usize) -> Frame {
        let page = self.page(*theme, columns);
        if self.done {
            let short = match self.selected() {
                Item::Choice { short, .. } => short.clone(),
                Item::Separator | Item::Heading(_) => String::new(),
            };
            return Frame::content(format!(
                "{} {} {}",
                theme.prefix_done(),
                theme.message(&self.message),
                theme.answer(&short)
            ));
        }
        let description = match self.selected() {
            Item::Choice {
                description: Some(d),
                ..
            } => theme.description(d),
            _ => String::new(),
        };
        let mut lines = vec![format!(
            "{} {}",
            theme.prefix_idle(),
            theme.message(&self.message)
        )];
        lines.push(page);
        lines.push(" ".to_owned());
        if !description.is_empty() {
            lines.push(description);
        }
        if let Some(error) = &self.error {
            lines.push(theme.error(error));
        }
        let mut keys: Vec<(&str, &str)> = vec![("↑↓", "navigate"), ("⏎", "select")];
        keys.extend(self.extra_keys.iter().copied());
        lines.push(theme.keys_help_tip(&keys));
        let content = super::ansi::trim_end(&lines.join("\n")).to_owned();
        Frame {
            content: format!("{content}{CURSOR_HIDE}"),
            bottom: String::new(),
        }
    }

    fn answer(&self) -> Option<String> {
        self.done.then(|| self.value())
    }

    fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    fn next_tick(&self) -> Option<Instant> {
        self.search_timeout
    }

    fn tick(&mut self, rl: &mut Line) {
        // The typed number or prefix is forgotten from the line after a pause.
        self.search_timeout = None;
        rl.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::prompt::View as _;

    fn theme() -> Theme {
        Theme::plain()
    }

    fn three() -> Select {
        let mut select = Select::new(
            "What is this profile?",
            vec![
                Item::named(
                    "An Anthropic account",
                    "anthropic",
                    Some("Claude subscription"),
                ),
                Item::named("A Z.ai GLM Coding Plan", "zai", Some("GLM models")),
                Item::choice("none", None),
            ],
        )
        .default("zai");
        select.start();
        select
    }

    #[test]
    fn the_default_choice_is_the_one_started_on() {
        assert_eq!(three().active, 1);
        let mut none = three();
        none.default = Some("missing".into());
        none.start();
        assert_eq!(none.active, 0);
    }

    #[test]
    fn the_frame_shows_the_page_the_description_and_the_keys() {
        let mut select = three();
        let mut rl = Line::default();
        let frame = select.frame(&mut rl, &theme(), 80);
        assert_eq!(
            frame.content,
            "? What is this profile?\n  An Anthropic account\n❯ A Z.ai GLM Coding Plan\n  none\n \nGLM models\n↑↓ navigate • ⏎ select\u{1b}[?25l"
        );
        select.done = true;
        assert_eq!(
            select.frame(&mut rl, &theme(), 80).content,
            "✔ What is this profile? A Z.ai GLM Coding Plan"
        );
    }

    #[test]
    fn arrows_numbers_and_prefixes_move_the_highlight() {
        let now = Instant::now();
        let mut rl = Line::default();
        let mut select = three();
        let key = super::super::keys::named;
        select.key(&key(Name::Down), &mut rl, now);
        assert_eq!((select.active, select.take_changed()), (2, true));
        select.key(&key(Name::Down), &mut rl, now);
        assert_eq!(select.active, 0, "the list wraps");
        rl.insert("3");
        select.key(&key(Name::Char('3')), &mut rl, now);
        assert_eq!(select.active, 2);
        select.key(&key(Name::Backspace), &mut rl, now);
        assert_eq!(rl.line, "");
        rl.insert("n");
        select.key(&key(Name::Char('n')), &mut rl, now);
        assert_eq!(select.active, 2, "the prefix finds `none`");
        assert!(select.answer().is_none());
        select.key(&key(Name::Return), &mut rl, now);
        assert_eq!(select.answer().as_deref(), Some("none"));
    }

    /// The host's menu: a heading over the choices, more keys in the footer, a digit choosing
    /// its line at once, and nothing to move to at the ends of a list that does not wrap.
    #[test]
    fn a_heading_more_keys_and_a_choosing_digit() {
        let mut select = Select::new(
            "Which account?",
            vec![
                Item::heading("  profile  5 hours"),
                Item::choice("work", Some("Max 5x")),
                Item::Separator,
                Item::choice("side", None),
            ],
        )
        .keys(&[("1-2", "select"), ("q", "close")]);
        select.loop_ = false;
        select.start();
        let now = Instant::now();
        let mut rl = Line::default();
        assert_eq!(
            select.frame(&mut rl, &theme(), 80).content,
            "? Which account?\n   profile  5 hours\n❯ work\n ──────────────\n  side\n \nMax 5x\n↑↓ navigate • ⏎ select • 1-2 select • q close\u{1b}[?25l"
        );
        select.key(&super::super::keys::named(Name::Up), &mut rl, now);
        assert_eq!(select.active, 1, "no wrapping: the first choice stays");
        assert!(!select.choose(5), "no fifth choice");
        assert!(select.choose(1));
        assert_eq!(select.answer().as_deref(), Some("side"));
        assert!(select.take_changed(), "the choice is drawn settled");
    }

    #[test]
    fn a_long_list_scrolls_with_the_highlight_in_the_middle() {
        let items: Vec<Item> = (1..=12)
            .map(|n| Item::choice(&n.to_string(), None))
            .collect();
        let mut select = Select::new("Which?", items);
        select.start();
        let now = Instant::now();
        let mut rl = Line::default();
        let down = super::super::keys::named;
        assert_eq!(
            select.page(theme(), 80),
            "❯ 1\n  2\n  3\n  4\n  5\n  6\n  7"
        );
        for _ in 0..9 {
            select.key(&down(Name::Down), &mut rl, now);
            let _ = select.page(theme(), 80);
        }
        assert_eq!(select.active, 9);
        assert_eq!(
            select.page(theme(), 80),
            "  7\n  8\n  9\n❯ 10\n  11\n  12\n  1",
            "the pointer stays at the middle of the page and the list wraps"
        );
    }
}

#[cfg(test)]
mod empty_tests {
    use super::*;
    use crate::ui::prompt::View as _;

    /// A select with nothing to choose: it draws its question and no key moves it.
    #[test]
    fn an_empty_select_draws_nothing_instead_of_panicking() {
        let mut s = Select::new("m", vec![]);
        s.start();
        let frame = s.frame(&mut Line::default(), &Theme::plain(), 80);
        assert!(frame.content.contains('m'), "the question is still asked");
    }

    #[test]
    fn a_select_with_nothing_to_choose_does_not_spin_on_down() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut s = Select::new("m", vec![Item::Separator]);
            s.start();
            s.key(
                &crate::ui::keys::named(Name::Down),
                &mut Line::default(),
                Instant::now(),
            );
            let _ = tx.send(());
        });
        assert!(
            rx.recv_timeout(Duration::from_secs(2)).is_ok(),
            "key() never returned"
        );
    }
}
