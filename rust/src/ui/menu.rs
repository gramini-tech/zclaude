//! The profile picker shown when zclaude is run with no profile named (Node's
//! ui/profile-menu.js): a custom prompt, because the rows carry usage. The
//! list paints at once from what is known, rows say "checking…" while the
//! numbers are outstanding and fill in as they land; the highlighted row's
//! account and what it borrows sit under the list, and the footer names the
//! keys: arrows move, Enter launches, `a` adds a profile, `r` asks again, `s`
//! signs a broken login back in, `m` cycles the permission mode. The table
//! itself ([`usage_table`]) is the host's menu's too.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::model::cli::Style;
use crate::ops::table::{self, Counts, Options, Reading, Row};
use crate::ops::text::sign_in_hint;

use super::keys::Line;
use super::prompt::{Frame, View};
use super::theme::Theme;

const SPINNER_TICK: Duration = Duration::from_millis(90);

/// A row of the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuProfile {
    pub id: String,
    pub label: String,
    /// The account, as the highlighted row's detail line says it.
    pub description: Option<String>,
    /// What it borrows from the main setup ("shares config and history").
    pub sharing: Option<String>,
    /// A row that stands for others (`auto`): it has no usage of its own.
    pub meta: bool,
    /// The default login: signed in by Claude Code itself, never by name.
    pub builtin: bool,
}

impl MenuProfile {
    #[must_use]
    pub fn new(id: &str, label: &str, description: Option<&str>) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            description: description.map(str::to_owned),
            sharing: None,
            meta: false,
            builtin: false,
        }
    }
}

/// What the picker was left with: launch a profile, sign one in, or add one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub id: Option<String>,
    pub action: Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Launch,
    SignIn,
    Add,
}

/// Where the rows' numbers come from: a usage lookup that runs beside the prompt.
pub trait Store {
    /// Whether an answer is still outstanding.
    fn loading(&self) -> bool;
    /// The reading filed under `id`, when it has landed.
    fn reading(&self, id: &str) -> Option<Value>;
    /// Ask for every reading again (`force` skips the cache).
    fn load(&mut self, force: bool);
    /// Changes whenever a reading lands, so the list can be drawn again.
    fn version(&self) -> u64;
}

/// What the highlighted row is: the account, and what it borrows (Node's `renderDetail`).
#[must_use]
pub fn render_detail(
    profile: Option<&MenuProfile>,
    columns: usize,
    cut: bool,
    hint: Option<&Hint>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(profile) = profile {
        if cut {
            parts.push(profile.label.clone());
        }
        parts.extend(profile.description.iter().cloned());
        parts.extend(profile.sharing.iter().cloned());
    }
    if let Some(hint) = hint {
        let how = if hint.here {
            format!("press s, or {}", hint.how)
        } else {
            hint.how.clone()
        };
        parts.push(format!("{} — {how}", hint.why));
    }
    if parts.is_empty() {
        return String::new();
    }
    let line = format!("  {}", parts.join(", "));
    if line.chars().count() < columns {
        line
    } else {
        let cut: String = line.chars().take(columns.saturating_sub(2)).collect();
        format!("{cut}…")
    }
}

/// A sign-in hint as the picker shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub why: &'static str,
    pub how: String,
    /// Whether the picker can do it itself (`s`).
    pub here: bool,
}

/// The hint for a row whose login is broken, when signing in would fix it.
#[must_use]
pub fn hint_for(reading: Option<&Value>, profile: Option<&MenuProfile>) -> Option<Hint> {
    let state = reading?.get("state")?.as_str()?;
    let profile = profile?;
    let hint = sign_in_hint(state, &profile.id, profile.builtin)?;
    Some(Hint {
        why: hint.why,
        here: !profile.builtin,
        how: hint.how,
    })
}

/// A usage table as a picker draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageTable {
    /// The column names, in grey.
    pub header: String,
    /// A row per profile, with room for the cursor's mark before each.
    pub rows: Vec<String>,
    /// The name column's width.
    pub width: usize,
}

/// The usage table as every picker draws it (the launch picker and the host's
/// menu): the column names in grey, then a row per profile. `colour` paints a
/// gauge by its percentage and `paint` a line by the view's style.
#[must_use]
pub fn usage_table(
    rows: &[Row<'_>],
    columns: usize,
    now: f64,
    colour: &dyn Fn(&str, f64) -> String,
    paint: &dyn Fn(&str, Style) -> String,
) -> UsageTable {
    let laid = table::layout(
        rows,
        &Options {
            columns,
            now,
            heading: "profile",
            colour,
            // The menu is drawn on a terminal that holds its own screen.
            marks: crate::model::view::UNICODE,
        },
    );
    UsageTable {
        header: paint(&format!("  {}", laid.header), Style::Grey),
        rows: laid.rows,
        width: laid.width,
    }
}

/// A table row with the cursor's mark before it; the marked row in cyan.
#[must_use]
pub fn marked_row(row: &str, here: bool, paint: &dyn Fn(&str, Style) -> String) -> String {
    let marked = format!("{} {row}", if here { "❯" } else { " " });
    if here {
        paint(&marked, Style::Cyan)
    } else {
        marked
    }
}

/// The lines under the list: which keys do what, in the one key-tip style every prompt
/// and the in-session menu draw theirs with, then what the usage readings are doing.
#[must_use]
pub fn render_footer(
    theme: &Theme,
    loading: bool,
    count: usize,
    total: usize,
    usage_enabled: bool,
    can_sign_in: bool,
    mode: Option<&str>,
) -> String {
    let mode_label = mode.map(|m| format!("mode: {m}"));
    let mut keys: Vec<(&str, &str)> =
        vec![("↑↓", "navigate"), ("⏎", "launch"), ("a", "add a profile")];
    if usage_enabled {
        keys.push(("r", "refresh"));
        if can_sign_in {
            keys.push(("s", "sign in"));
        }
    }
    if let Some(label) = &mode_label {
        keys.push(("m", label));
    }
    let tip = theme.keys_help_tip(&keys);
    if !usage_enabled || (!loading && count == total) {
        return tip;
    }
    let status = if loading {
        format!("   (usage {count}/{total})")
    } else {
        " (some usage missing)".to_owned()
    };
    format!("{tip}{}", theme.text(super::theme::Ink::Dim, &status))
}

/// The picker.
pub struct Menu<'a> {
    pub profiles: &'a [MenuProfile],
    pub default_id: Option<String>,
    pub store: Option<&'a mut dyn Store>,
    pub busy: BTreeMap<String, Counts>,
    pub mode: Option<String>,
    /// Cycles the permission mode and returns the new one.
    pub cycle_mode: Option<&'a mut dyn FnMut() -> String>,
    /// Now, in epoch ms, as the launcher's clock has it.
    pub clock: &'a dyn Fn() -> f64,
    /// Whether the row markers are painted (stderr takes colour).
    pub console_colour: bool,
    cursor: usize,
    done: bool,
    pick: Option<Pick>,
    tick_at: Option<Instant>,
    changed: bool,
}

impl<'a> Menu<'a> {
    /// The picker over `profiles`, starting on `default_id` when it is one of them.
    pub fn new(
        profiles: &'a [MenuProfile],
        default_id: Option<&str>,
        store: Option<&'a mut dyn Store>,
        clock: &'a dyn Fn() -> f64,
    ) -> Self {
        let cursor = default_id
            .and_then(|id| profiles.iter().position(|p| p.id == id))
            .unwrap_or(0);
        Self {
            profiles,
            default_id: default_id.map(str::to_owned),
            store,
            busy: BTreeMap::new(),
            mode: None,
            cycle_mode: None,
            clock,
            console_colour: false,
            cursor,
            done: false,
            pick: None,
            tick_at: None,
            changed: true,
        }
    }

    fn paint(&self, text: &str, style: Style) -> String {
        if self.console_colour {
            format!("{}{text}\u{1b}[0m", style.code())
        } else {
            text.to_owned()
        }
    }

    fn loading(&self) -> bool {
        self.store.as_ref().is_some_and(|s| s.loading())
    }

    fn reading(&self, id: &str) -> Option<Value> {
        self.store.as_ref().and_then(|s| s.reading(id))
    }

    fn profile(&self, index: usize) -> Option<&MenuProfile> {
        self.profiles.get(index)
    }
}

impl View for Menu<'_> {
    type Answer = Pick;

    fn key(&mut self, keypress: &super::keys::Keypress, _rl: &mut Line, _now: Instant) {
        let name = keypress.key.name;
        let cursor = self.cursor;
        let hint = hint_for(
            self.profile(cursor)
                .and_then(|p| self.reading(&p.id))
                .as_ref(),
            self.profile(cursor),
        );
        if name.is_enter() {
            self.done = true;
            self.changed = true;
            self.pick = Some(Pick {
                id: self.profile(cursor).map(|p| p.id.clone()),
                action: Action::Launch,
            });
        } else if name.is_char('s') && hint.is_some_and(|h| h.here) {
            self.done = true;
            self.changed = true;
            self.pick = Some(Pick {
                id: self.profile(cursor).map(|p| p.id.clone()),
                action: Action::SignIn,
            });
        } else if name.is_char('m')
            && let Some(cycle) = self.cycle_mode.as_mut()
        {
            self.mode = Some(cycle());
            self.changed = true;
        } else if name.is_char('a') {
            self.done = true;
            self.changed = true;
            self.pick = Some(Pick {
                id: None,
                action: Action::Add,
            });
        } else if name == super::keys::Name::Up || name == super::keys::Name::Down {
            let len = self.profiles.len().max(1);
            self.cursor = match name {
                super::keys::Name::Up => (cursor + len - 1) % len,
                _ => (cursor + 1) % len,
            };
            self.changed = true;
        } else if name.is_char('r') && self.store.is_some() {
            if let Some(store) = self.store.as_mut() {
                store.load(true);
            }
        } else if let super::keys::Name::Char(digit) = name
            && let Some(index) = digit
                .to_digit(10)
                .and_then(|d| (d as usize).checked_sub(1))
                .filter(|i| *i < self.profiles.len())
        {
            self.cursor = index;
            self.changed = true;
        }
    }

    fn frame(&mut self, _rl: &mut Line, _theme: &Theme, columns: usize) -> Frame {
        let cyan = Style::Cyan;
        let grey = Style::Grey;
        let header = self.paint("?", cyan);
        if self.done {
            let adding = self.pick.as_ref().is_some_and(|p| p.action == Action::Add);
            let chosen = if adding {
                "a new profile".to_owned()
            } else {
                self.profile(self.cursor)
                    .map_or_else(String::new, |p| p.label.clone())
            };
            return Frame::content(format!(
                "{header} What do you want to launch? {}",
                self.paint(&chosen, cyan)
            ));
        }
        let now = (self.clock)();
        let loading = self.loading();
        let readings: Vec<Option<Value>> = self
            .profiles
            .iter()
            .map(|profile| self.reading(&profile.id))
            .collect();
        let parsed: Vec<Option<Reading>> = readings
            .iter()
            .map(|usage| usage.as_ref().and_then(Reading::parse))
            .collect();
        let rows: Vec<Row<'_>> = self
            .profiles
            .iter()
            .zip(&parsed)
            .map(|(profile, reading)| Row {
                name: &profile.label,
                reading: reading.as_ref(),
                busy: self.busy.get(&profile.id).copied(),
                loading,
            })
            .collect();
        let plain = |gauge: &str, _pct: f64| gauge.to_owned();
        let paint = |text: &str, style: Style| self.paint(text, style);
        let laid = usage_table(&rows, columns, now, &plain, &paint);
        // The meta row has no account of its own to ask about.
        let measurable: Vec<&MenuProfile> = self.profiles.iter().filter(|p| !p.meta).collect();
        let known = measurable
            .iter()
            .filter(|p| self.reading(&p.id).is_some())
            .count();
        let marked: Vec<String> = laid
            .rows
            .iter()
            .enumerate()
            .map(|(index, line)| marked_row(line, index == self.cursor, &paint))
            .collect();
        let current = self.profile(self.cursor);
        let hint = hint_for(current.and_then(|p| self.reading(&p.id)).as_ref(), current);
        let cut = current.is_some_and(|p| p.label.chars().count() > laid.width);
        let detail = self.paint(&render_detail(current, columns, cut, hint.as_ref()), grey);
        let footer = render_footer(
            &Theme {
                colour: self.console_colour,
            },
            loading,
            known,
            measurable.len(),
            self.store.is_some(),
            hint.as_ref().is_some_and(|h| h.here),
            self.mode.as_deref(),
        );
        let column_names = laid.header;
        if loading {
            self.tick_at = Some(Instant::now() + SPINNER_TICK);
        } else {
            self.tick_at = None;
        }
        let mut lines = vec![
            format!("{header} What do you want to launch?"),
            column_names,
        ];
        lines.extend(marked);
        if !detail.is_empty() {
            lines.push(detail);
        }
        if !footer.is_empty() {
            lines.push(footer);
        }
        Frame::content(lines.join("\n"))
    }

    fn answer(&self) -> Option<Pick> {
        self.done.then(|| {
            self.pick.clone().unwrap_or(Pick {
                id: None,
                action: Action::Launch,
            })
        })
    }

    fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    fn next_tick(&self) -> Option<Instant> {
        self.tick_at
    }

    fn tick(&mut self, _rl: &mut Line) {
        // The spinner is the only reason the picker redraws on its own: a
        // reading that landed since the last frame shows on the next one.
        self.changed = true;
    }
}
