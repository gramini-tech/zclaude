//! The menu on the menu key: the launch picker's own select (`ui::select`) on
//! the alternate screen, a page at a time, moved with the arrow keys and
//! chosen with Enter or a digit. The first page is the account table the
//! launch picker draws (the same rows: usage and sessions; the plan and the
//! lock under the highlighted row), with the cursor on the session's account.
//! Choosing an account opens what can be done with it: start new sessions on
//! it, lock or unlock it, and the machine's own actions (routing and its mode,
//! the kill switch, the console). A question before the kill switch, and how
//! long a lock lasts. Every choice is an [`Action`] the host runs once the menu
//! closes.

use std::collections::BTreeMap;
use std::time::Instant;

use crate::host::actions::Action;
use crate::host::live::{Live, now};
use crate::launch::profiles::{
    AUTO_DESCRIPTION, AUTO_LABEL, DEFAULT_LOGIN_DESCRIPTION, DEFAULT_LOGIN_LABEL,
};
use crate::model::active::{AUTO_ACCOUNT, DEFAULT_ACCOUNT};
use crate::model::cli::Style;
use crate::model::view;
use crate::ops::table::{Counts, Row};
use crate::ui::keys::{Key, Keypress, Line, Name, Parser};
use crate::ui::menu::usage_table;
use crate::ui::prompt::View as _;
use crate::ui::select::{Item, Select};
use crate::ui::theme::Theme;

/// What a key pressed in the menu came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Picked {
    /// Stay in the menu as it is.
    Nothing,
    /// Another page, or the cursor moved: draw the menu again.
    Redraw,
    Close,
    Run(Action),
    /// Close, and say this in the bar (why nothing was done).
    Say(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Page {
    /// The accounts, each with its usage: the launch picker's table.
    Accounts,
    /// What can be done with an account.
    Actions(String),
    ConfirmOff,
    /// How long to lock one account.
    Lock(String),
}

/// The spans the menu locks for (none: until unlocked).
const LOCK_FOR: [(Option<u64>, &str); 3] = [
    (None, "until unlocked"),
    (Some(3_600_000), "for 1 hour"),
    (Some(4 * 3_600_000), "for 4 hours"),
];

/// What a choice's value does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    Run(Action),
    Page(Page),
    Say(&'static str),
}

/// How many ranked accounts the table lists (after `auto` and the default login).
const RANKED: usize = 7;

/// What each value on a page does.
type Choices = BTreeMap<String, Choice>;

/// One page as the select draws it.
struct PageView {
    message: String,
    items: Vec<Item>,
    choices: Choices,
}

/// The menu while it is open.
pub(crate) struct Menu {
    page: Page,
    /// The child was on the alternate screen, which a second switch cannot nest in: the screen
    /// is painted back from the shadow on close.
    pub repaint: bool,
    /// The menu's screen is up already (the alternate screen is entered once, not at each draw).
    pub entered: bool,
    /// Routing was on before this session (it started routed, or routing is on
    /// now): the consent to route was given, so the menu may turn routing back on.
    consented: bool,
    /// The value highlighted on each page, as the person left it.
    on: BTreeMap<Page, String>,
    /// The page as it was last drawn: a digit means the line the person saw, even when a live
    /// update changes the page between the drawing and the key.
    shown: Option<(Select, Choices)>,
    parser: Parser,
    rl: Line,
}

/// What the menu says when routing was never turned on: the risk is read in a terminal first.
const NO_CONSENT: &str = "Run `cdeck router on` in a terminal to turn routing on";

const NO_DAEMON: &str = "The cdeck daemon is not running; start it with `cdeck setup services`.";

/// How many lines a page shows: the table and the footer fit a 24-row screen.
const PAGE_SIZE: usize = 12;

impl Menu {
    pub(crate) fn new(repaint: bool, consented: bool) -> Self {
        Self {
            page: Page::Accounts,
            on: BTreeMap::new(),
            shown: None,
            repaint,
            entered: false,
            consented,
            parser: Parser::default(),
            rl: Line::default(),
        }
    }

    /// The page as the select draws it: what each line says and what its value does.
    fn view(&self, live: &Live, theme: Theme, columns: usize, now: u64) -> PageView {
        match &self.page {
            Page::Accounts => accounts_page(live, theme, columns, now),
            Page::Actions(name) => actions_page(name, live, self.consented, now),
            Page::ConfirmOff => PageView {
                message: "Switch cdeck off?".to_owned(),
                items: vec![
                    Item::choice("Yes, switch cdeck off", None),
                    Item::choice("No, back", None),
                ],
                choices: BTreeMap::from([
                    ("Yes, switch cdeck off".to_owned(), Choice::Run(Action::Off)),
                    ("No, back".to_owned(), Choice::Page(Page::Accounts)),
                ]),
            },
            Page::Lock(name) => PageView {
                message: format!("Lock {name} for how long?"),
                items: LOCK_FOR
                    .iter()
                    .map(|(_, label)| {
                        Item::choice(&(label[0..1].to_uppercase() + &label[1..]), None)
                    })
                    .collect(),
                choices: LOCK_FOR
                    .iter()
                    .map(|(for_ms, label)| {
                        (
                            label[0..1].to_uppercase() + &label[1..],
                            Choice::Run(Action::Lock {
                                name: name.clone(),
                                for_ms: *for_ms,
                            }),
                        )
                    })
                    .collect(),
            },
        }
    }

    /// The keys named in the footer after the arrows and Enter: a digit chooses its line,
    /// `q` closes the first page and steps back from the others.
    fn keys(&self) -> Vec<(&'static str, &'static str)> {
        if self.page == Page::Accounts {
            vec![("1-9", "select"), ("q", "close")]
        } else {
            vec![("1-9", "select"), ("q", "back"), ("esc", "back")]
        }
    }

    /// The page's select, the cursor where the person left it (on the first page: the
    /// session's own account).
    fn select(
        &self,
        live: &Live,
        profile: &str,
        theme: Theme,
        columns: usize,
        now: u64,
    ) -> (Select, Choices) {
        let view = self.view(live, theme, columns, now);
        let mut select = Select::new(view.message, view.items).keys(&self.keys());
        select.default = Some(
            self.on
                .get(&self.page)
                .cloned()
                .unwrap_or_else(|| profile.to_owned()),
        );
        select.loop_ = false;
        select.page_size = PAGE_SIZE;
        select.start();
        // A fresh select asks for its first frame itself; the host draws it.
        let _ = select.take_changed();
        (select, view.choices)
    }

    /// The page as the terminal shows it, on its own screen.
    pub(crate) fn draw(
        &mut self,
        live: &Live,
        profile: &str,
        theme: Theme,
        columns: usize,
        now: u64,
    ) -> String {
        let (mut select, choices) = self.select(live, profile, theme, columns, now);
        let frame = select.frame(&mut self.rl, &theme, columns);
        self.shown = Some((select, choices));
        // The host's raw mode leaves a newline where it is: every line returns to the first column.
        let mut text = String::from("\x1b[?2026h\x1b[0m\x1b[H\x1b[2J\r\n");
        text.push_str(&frame.content.replace('\n', "\r\n"));
        text.push_str("\x1b[?2026l");
        text
    }

    /// What the person typed while the menu is open, and what of it the menu did not want
    /// (what follows, in the same read, the key that closed it: the child's). Typing is read
    /// a key at a time; an escape sequence is one key (the arrows) or none of the menu's (a
    /// mouse report, Home: never read as digits); a paste never reaches here.
    pub(crate) fn feed(
        &mut self,
        bytes: &[u8],
        live: &Live,
        profile: &str,
        theme: Theme,
        columns: usize,
    ) -> (Picked, Vec<u8>) {
        let text = String::from_utf8_lossy(bytes);
        let escape = Keypress {
            sequence: Some("\x1b".to_owned()),
            key: Key {
                name: Name::Escape,
                ctrl: false,
                meta: false,
                shift: false,
            },
        };
        if text == "\x1b" {
            // A lone Escape, as the host hands it over once nothing followed it: a key at once.
            return (
                self.press(&escape, live, profile, theme, columns),
                Vec::new(),
            );
        }
        if text.starts_with("\x1b[") || text.starts_with("\x1bO") {
            // One whole sequence, as the host cut it.
            return match self.parser.feed(&text).first() {
                Some(key) if key.key.name != Name::Other => {
                    (self.press(key, live, profile, theme, columns), Vec::new())
                }
                _ => (Picked::Nothing, Vec::new()),
            };
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return (Picked::Nothing, Vec::new());
        };
        let mut moved = false;
        let mut at = 0;
        for c in text.chars() {
            at += c.len_utf8();
            for keypress in self.parser.feed(&c.to_string()) {
                let picked = self.press(&keypress, live, profile, theme, columns);
                // Arrows go on being read, one redraw for them all. A choice ends the page:
                // what follows it in the read is the child's once the menu closed, and nothing
                // while a page the person has not seen yet opens (an Enter typed ahead is not
                // its first line).
                moved |= picked == Picked::Redraw;
                if matches!(picked, Picked::Run(_) | Picked::Say(_) | Picked::Close) {
                    return (picked, bytes.get(at..).unwrap_or_default().to_vec());
                }
                if picked == Picked::Redraw && self.shown.is_none() {
                    return (picked, Vec::new());
                }
            }
        }
        (
            if moved {
                Picked::Redraw
            } else {
                Picked::Nothing
            },
            Vec::new(),
        )
    }

    /// One key on the page as it was drawn (a page opened in this read: as it would be drawn).
    fn press(
        &mut self,
        key: &Keypress,
        live: &Live,
        profile: &str,
        theme: Theme,
        columns: usize,
    ) -> Picked {
        if key.key.meta || key.key.name == Name::Other {
            return Picked::Nothing;
        }
        if key.key.name == Name::Escape
            || key.key.name == Name::Char('q')
            || (key.key.name == Name::Char('c') && key.key.ctrl)
        {
            return if key.key.ctrl || self.page == Page::Accounts {
                Picked::Close
            } else {
                self.back()
            };
        }
        if self.shown.is_none() {
            self.shown = Some(self.select(live, profile, theme, columns, now()));
        }
        let Some((select, choices)) = self.shown.as_mut() else {
            return Picked::Nothing;
        };
        if let Name::Char(digit) = key.key.name {
            let Some(n) = digit
                .to_digit(10)
                .and_then(|d| usize::try_from(d).ok())
                .and_then(|n| n.checked_sub(1))
            else {
                return Picked::Nothing;
            };
            if !select.choose(n) {
                return Picked::Nothing;
            }
        } else {
            select.key(key, &mut self.rl, Instant::now());
            if !select.take_changed() {
                return Picked::Nothing;
            }
        }
        let Some(value) = select.answer() else {
            self.on.insert(self.page.clone(), select.value());
            return Picked::Redraw;
        };
        self.on.insert(self.page.clone(), value.clone());
        match choices.get(&value) {
            Some(Choice::Run(action)) => Picked::Run(action.clone()),
            Some(Choice::Page(page)) => {
                self.page = page.clone();
                self.shown = None;
                Picked::Redraw
            }
            Some(Choice::Say(text)) => Picked::Say((*text).to_owned()),
            None => Picked::Nothing,
        }
    }

    /// A step back: a lock's durations to the account's actions, everything else to the accounts.
    fn back(&mut self) -> Picked {
        self.page = match &self.page {
            Page::Lock(name) => Page::Actions(name.clone()),
            _ => Page::Accounts,
        };
        self.shown = None;
        Picked::Redraw
    }
}

/// The accounts as the launch picker draws them: the column names, a row per ranked
/// account with its usage and sessions (the plan and the lock under the highlighted
/// one), then the default login and `auto` by name. Every row chooses its account.
fn accounts_page(live: &Live, theme: Theme, columns: usize, now: u64) -> PageView {
    if !live.daemon {
        // Nothing to choose: the daemon is what every action goes through.
        return PageView {
            message: "Which account?".to_owned(),
            items: vec![Item::heading(NO_DAEMON)],
            choices: BTreeMap::new(),
        };
    }
    let ranked = live.accounts.len().min(RANKED);
    let mut items = Vec::new();
    let table = (ranked > 0).then(|| account_table(live, ranked, theme, columns, now));
    if let Some((heading, _)) = &table {
        // The select puts a space before a heading, as it puts the cursor before a row.
        items.push(Item::heading(heading.strip_prefix(' ').unwrap_or(heading)));
    }
    // The launch picker's two built-ins first, under its names (each once).
    for (value, label, description) in [
        (AUTO_ACCOUNT, AUTO_LABEL, AUTO_DESCRIPTION),
        (
            DEFAULT_ACCOUNT,
            DEFAULT_LOGIN_LABEL,
            DEFAULT_LOGIN_DESCRIPTION,
        ),
    ] {
        if !live.accounts.iter().take(ranked).any(|a| a.name == value) {
            items.push(Item::named(label, value, Some(description)));
        }
    }
    let rows = table.map(|(_, rows)| rows).unwrap_or_default();
    for (account, row) in live.accounts.iter().take(ranked).zip(rows) {
        items.push(Item::Choice {
            name: row,
            value: account.name.clone(),
            description: under_row(account, now),
            short: account.name.clone(),
        });
    }
    let choices = items
        .iter()
        .filter_map(|item| match item {
            Item::Choice { value, .. } => {
                Some((value.clone(), Choice::Page(Page::Actions(value.clone()))))
            }
            _ => None,
        })
        .collect();
    PageView {
        message: "Which account?".to_owned(),
        items,
        choices,
    }
}

/// The ranked accounts as the usage table lays them: the column names and a row per account.
fn account_table(
    live: &Live,
    ranked: usize,
    theme: Theme,
    columns: usize,
    now: u64,
) -> (String, Vec<String>) {
    let rows: Vec<Row<'_>> = live
        .accounts
        .iter()
        .take(ranked)
        .map(|account| Row {
            name: &account.name,
            reading: Some(&account.reading),
            // Counted open: which of them are working is not the row's to say.
            busy: (account.sessions > 0).then_some(Counts {
                unknown: account.sessions,
                total: account.sessions,
                ..Counts::default()
            }),
            loading: false,
        })
        .collect();
    // The usage table's colour: the gauge by how full its window is, the row's ink after it.
    let colour = |gauge: &str, pct: f64| {
        if theme.colour {
            format!("{}{gauge}\u{1b}[39m", view::severity(pct).code())
        } else {
            gauge.to_owned()
        }
    };
    // The select dims a heading itself: the column names come as the table laid them out.
    let plain = |text: &str, _style: Style| text.to_owned();
    #[allow(clippy::cast_precision_loss)] // epoch milliseconds as the API carries them
    let laid = usage_table(&rows, columns, now as f64, &colour, &plain);
    (laid.header, laid.rows)
}

/// What a highlighted account's row says under the page: its plan and its lock.
fn under_row(account: &crate::host::live::Account, now: u64) -> Option<String> {
    let mut under = Vec::new();
    if !account.plan.is_empty() {
        under.push(account.plan.clone());
    }
    if let Some(locked) = &account.locked {
        under.push(locked.text(now));
    }
    (!under.is_empty()).then(|| under.join(" · "))
}

/// What can be done with an account: the account's own two lines, then the machine's.
fn actions_page(name: &str, live: &Live, consented: bool, now: u64) -> PageView {
    fn add(
        items: &mut Vec<Item>,
        choices: &mut Choices,
        label: &str,
        under: Option<&str>,
        choice: Choice,
    ) {
        choices.insert(label.to_owned(), choice);
        items.push(Item::choice(label, under));
    }
    let mut items = Vec::new();
    let mut choices = BTreeMap::new();
    add(
        &mut items,
        &mut choices,
        &format!("Start new sessions on {name}"),
        None,
        Choice::Run(Action::Use {
            name: name.to_owned(),
        }),
    );
    let account = live.account(name);
    if account.is_some() || name == DEFAULT_ACCOUNT {
        match account.and_then(|a| a.locked.as_ref()) {
            Some(locked) => add(
                &mut items,
                &mut choices,
                &format!("Unlock {name}"),
                Some(&locked.text(now)),
                Choice::Run(Action::Unlock {
                    name: name.to_owned(),
                }),
            ),
            None => add(
                &mut items,
                &mut choices,
                &format!("Lock {name}"),
                None,
                Choice::Page(Page::Lock(name.to_owned())),
            ),
        }
    }
    let on = account.and_then(|a| a.runs_on.as_deref());
    for other in account.into_iter().flat_map(|a| &a.could_run_on) {
        add(
            &mut items,
            &mut choices,
            &format!("Run its sessions on {other}"),
            on.map(|on| format!("now on {on}")).as_deref(),
            Choice::Run(Action::RunOn {
                name: name.to_owned(),
                harness: other.clone(),
            }),
        );
    }
    items.push(Item::Separator);
    machine_actions(&mut items, &mut choices, live, consented);
    PageView {
        message: format!("{name}: what do you want to do?"),
        items,
        choices,
    }
}

/// The machine's actions on an account's page: routing and its mode, the kill switch, the console.
fn machine_actions(items: &mut Vec<Item>, choices: &mut Choices, live: &Live, consented: bool) {
    fn add(items: &mut Vec<Item>, choices: &mut Choices, label: &str, choice: Choice) {
        choices.insert(label.to_owned(), choice);
        items.push(Item::choice(label, None));
    }
    if live.routing {
        add(
            items,
            choices,
            "Routing: on. Turn it off",
            Choice::Run(Action::RoutingOff),
        );
        let (now_is, other, balanced) = if live.mode == "balanced" {
            ("balanced", "sticky", false)
        } else {
            ("sticky", "balanced", true)
        };
        add(
            items,
            choices,
            &format!("Mode: {now_is}. Switch to {other}"),
            Choice::Run(Action::RoutingOn { balanced }),
        );
    } else {
        let choice = if consented {
            Choice::Run(Action::RoutingOn {
                balanced: live.mode == "balanced",
            })
        } else {
            Choice::Say(NO_CONSENT)
        };
        add(items, choices, "Routing: off. Turn it on", choice);
    }
    let kill = if live.off {
        ("cdeck is off. Switch it back on", Choice::Run(Action::On))
    } else {
        (
            "Switch cdeck off (every claude on the default login)",
            Choice::Page(Page::ConfirmOff),
        )
    };
    add(items, choices, kill.0, kill.1);
    add(
        items,
        choices,
        "Open the console",
        Choice::Run(Action::Console),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::ansi::strip_vt;

    /// `api/state` as the scratch daemon of the scripted pty run answered it (host/live.rs), with
    /// `side` locked, carrying a Fable window and two open sessions.
    const RECORDED: &str = include_str!("state.recorded.json");
    /// The recorded ranking's `at`: the resets count down from here.
    const NOW: u64 = 1_797_825_480_337;

    /// The accounts page without colour: the launch picker's table, the cursor on `side`.
    const ACCOUNTS_120: &str = "\r\n? Which account?\r\n  profile  5 hours                  week                     Fable            sessions\r\n  Auto\r\n  Claude Code\r\n  work     ████░░░░░░  42%  3h      ██░░░░░░░░  18%  2d 2h          –\r\n❯ side     █░░░░░░░░░   7%  6h      █░░░░░░░░░   3%  2d 22h  ██████░░░░  55%  2 open\r\n \r\nPro · locked (in use on the web)\r\n↑↓ navigate • ⏎ select • 1-9 select • q close";
    const ACCOUNTS_60: &str = "\r\n? Which account?\r\n  profile  5 hours          week\r\n  Auto\r\n  Claude Code\r\n  work     ████░░░░░░  42%  ██░░░░░░░░  18%\r\n❯ side     █░░░░░░░░░   7%  █░░░░░░░░░   3%\r\n \r\nPro · locked (in use on the web)\r\n↑↓ navigate • ⏎ select • 1-9 select • q close";
    const ACTIONS: &str = "\r\n? side: what do you want to do?\r\n❯ Start new sessions on side\r\n  Unlock side\r\n ──────────────\r\n  Routing: on. Turn it off\r\n  Mode: balanced. Switch to sticky\r\n  Switch cdeck off (every claude on the default login)\r\n  Open the console\r\n \r\n↑↓ navigate • ⏎ select • 1-9 select • q back • esc back";
    const CONFIRM: &str = "\r\n? Switch cdeck off?\r\n❯ Yes, switch cdeck off\r\n  No, back\r\n \r\n↑↓ navigate • ⏎ select • 1-9 select • q back • esc back";
    const LOCK: &str = "\r\n? Lock side for how long?\r\n❯ Until unlocked\r\n  For 1 hour\r\n  For 4 hours\r\n \r\n↑↓ navigate • ⏎ select • 1-9 select • q back • esc back";

    fn live() -> Live {
        let mut state: serde_json::Value = serde_json::from_str(RECORDED).unwrap();
        let side = &mut state["ranking"]["accounts"][1];
        side["locked"] =
            serde_json::json!({ "until": null, "why": "in use on the web", "source": "manual" });
        side["windows"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "name": "Fable", "pct": 55.0, "resetsAtMs": null
            }));
        side["sessions"] = 2.into();
        Live::read(&state, false)
    }

    /// The page as the terminal shows it, without its screen and cursor codes.
    fn shown(menu: &mut Menu, live: &Live, profile: &str, columns: usize) -> String {
        let drawn = menu.draw(live, profile, Theme::plain(), columns, NOW);
        assert!(
            drawn.starts_with("\x1b[?2026h\x1b[0m\x1b[H\x1b[2J\r\n")
                && drawn.ends_with("\x1b[?2026l"),
            "{drawn:?}"
        );
        strip_vt(&drawn)
    }

    #[test]
    fn the_first_page_is_the_launch_picker_s_table_with_the_cursor_on_the_session_s_account() {
        let live = live();
        assert_eq!(
            shown(&mut Menu::new(false, true), &live, "side", 120),
            ACCOUNTS_120
        );
        assert_eq!(
            shown(&mut Menu::new(false, true), &live, "side", 60),
            ACCOUNTS_60
        );
        // The session's own account is where the cursor rests; a session on an unknown
        // profile starts on the first row, `auto`, as the launch picker does.
        let mut menu = Menu::new(false, true);
        let _ = shown(&mut menu, &live, "work", 120);
        assert!(
            menu.shown
                .as_ref()
                .is_some_and(|(s, _)| s.value() == "work")
        );
        let mut menu = Menu::new(false, true);
        let _ = shown(&mut menu, &live, "nobody", 120);
        assert!(
            menu.shown
                .as_ref()
                .is_some_and(|(s, _)| s.value() == "auto")
        );
    }

    /// With colour the page is the prompts' own: the `?` in blue, the question bold, the
    /// cursor's row cyan, each gauge in the usage table's severity colour, the footer's keys
    /// bold and their words dim.
    #[test]
    fn with_colour_the_page_is_the_prompts_own() {
        let live = live();
        let drawn = Menu::new(false, true).draw(&live, "side", Theme { colour: true }, 120, NOW);
        assert!(
            drawn.contains("\x1b[34m?\x1b[39m \x1b[1mWhich account?\x1b[22m\r\n"),
            "{drawn:?}"
        );
        assert!(
            drawn.contains("\x1b[2m profile  5 hours"),
            "the column names, dim once: {drawn:?}"
        );
        assert!(
            drawn.contains("\r\n\x1b[36m❯ side     \x1b[32m█░░░░░░░░░\x1b[39m   7%"),
            "{drawn:?}"
        );
        assert!(
            drawn.contains("\x1b[32m██████░░░░\x1b[39m  55%"),
            "each gauge in the usage table's severity colour: {drawn:?}"
        );
        assert!(
            drawn.contains("\x1b[36mPro · locked (in use on the web)\x1b[39m\r\n"),
            "{drawn:?}"
        );
        assert!(
            drawn.ends_with("\x1b[1mq\x1b[22m \x1b[2mclose\x1b[22m\x1b[?25l\x1b[?2026l"),
            "{drawn:?}"
        );
        assert!(
            !drawn.contains("cdeck\x1b[0m\r\n\r\n"),
            "no banner inside a session: {drawn:?}"
        );
    }

    #[test]
    fn the_action_pages_are_the_golden_text() {
        let live = live();
        let page = |page| {
            let mut menu = Menu::new(false, true);
            menu.page = page;
            menu
        };
        assert_eq!(
            shown(&mut page(Page::Actions("side".into())), &live, "side", 120),
            ACTIONS
        );
        assert_eq!(
            shown(&mut page(Page::ConfirmOff), &live, "side", 120),
            CONFIRM
        );
        assert_eq!(
            shown(&mut page(Page::Lock("side".into())), &live, "side", 120),
            LOCK
        );
        // `auto` is no account to lock; the default login is.
        let auto = shown(&mut page(Page::Actions("auto".into())), &live, "side", 120);
        assert!(
            auto.starts_with(
                "\r\n? auto: what do you want to do?\r\n❯ Start new sessions on auto\r\n ─"
            ),
            "{auto:?}"
        );
        let claude = shown(
            &mut page(Page::Actions("claude".into())),
            &live,
            "side",
            120,
        );
        assert!(
            claude.contains("\r\n❯ Start new sessions on claude\r\n  Lock claude\r\n ─"),
            "{claude:?}"
        );
    }

    /// Without the daemon the page says so and nothing is chosen.
    #[test]
    fn without_a_daemon_the_menu_says_so_and_no_key_does_anything() {
        let mut menu = Menu::new(false, true);
        assert_eq!(
            shown(&mut menu, &Live::AWAY, "work", 80),
            "\r\n? Which account?\r\n The cdeck daemon is not running; start it with `cdeck setup services`.\r\n \r\n↑↓ navigate • ⏎ select • 1-9 select • q close"
        );
        for key in [b"1".as_slice(), b"\r", b"\x1b[B", b"\x1b[A", b"x"] {
            assert_eq!(
                menu.feed(key, &Live::AWAY, "work", Theme::plain(), 80).0,
                Picked::Nothing,
                "{key:?}"
            );
        }
        assert_eq!(
            menu.feed(b"q", &Live::AWAY, "work", Theme::plain(), 80).0,
            Picked::Close
        );
    }

    /// Arrows move the cursor (and do not wrap at the ends), Enter chooses the highlighted
    /// line, a digit chooses its line at once, and the choice opens the account's actions.
    /// Feed `keys` to the menu as the host does.
    fn keys(menu: &mut Menu, keys: &[u8], live: &Live) -> Picked {
        menu.feed(keys, live, "side", Theme::plain(), 120).0
    }

    #[test]
    fn arrows_enter_and_digits_choose_an_account() {
        let live = live();
        let mut menu = Menu::new(false, true);
        let _ = shown(&mut menu, &live, "side", 120);
        // The rows: Auto, Claude Code, work, side; the cursor starts on side, the last.
        let at =
            |menu: &Menu, value: &str| menu.shown.as_ref().is_some_and(|(s, _)| s.value() == value);
        assert_eq!(
            keys(&mut menu, b"\x1bOB", &live),
            Picked::Nothing,
            "at the end: no wrapping"
        );
        // The host cuts each sequence out for itself; an Up at the first row is nothing.
        for value in ["work", "claude", "auto"] {
            assert_eq!(keys(&mut menu, b"\x1b[A", &live), Picked::Redraw);
            assert!(at(&menu, value), "up: to {value}");
        }
        assert_eq!(
            keys(&mut menu, b"\x1bOA", &live),
            Picked::Nothing,
            "at the first row: no wrapping"
        );
        assert!(at(&menu, "auto"));
        for value in ["claude", "work"] {
            assert_eq!(keys(&mut menu, b"\x1b[B", &live), Picked::Redraw);
            assert!(at(&menu, value), "down: to {value}");
        }
        assert_eq!(
            keys(&mut menu, b"\r", &live),
            Picked::Redraw,
            "Enter on work"
        );
        assert_eq!(menu.page, Page::Actions("work".into()));
        assert_eq!(
            keys(&mut menu, b"\x1b", &live),
            Picked::Redraw,
            "Escape steps back"
        );
        assert_eq!(menu.page, Page::Accounts);
        assert_eq!(
            keys(&mut menu, b"4", &live),
            Picked::Redraw,
            "the digit chooses the fourth line"
        );
        assert_eq!(menu.page, Page::Actions("side".into()));
        assert_eq!(
            keys(&mut menu, b"9", &live),
            Picked::Nothing,
            "no ninth line"
        );
        // Where the cursor was left is where it is found again.
        assert_eq!(keys(&mut menu, b"\x1b", &live), Picked::Redraw);
        let _ = shown(&mut menu, &live, "side", 120);
        assert!(
            menu.shown
                .as_ref()
                .is_some_and(|(s, _)| s.value() == "side")
        );
        // Typing in one read: a letter is not the menu's; a digit, then Enter, opens the actions.
        let mut menu = Menu::new(false, true);
        let _ = shown(&mut menu, &live, "side", 120);
        assert_eq!(
            keys(&mut menu, b"jj", &live),
            Picked::Nothing,
            "letters are not the menu's"
        );
        assert_eq!(
            menu.feed(b"4\r", &live, "side", Theme::plain(), 120),
            (Picked::Redraw, Vec::new()),
            "the Enter typed ahead is not the new page's first line"
        );
        assert_eq!(menu.page, Page::Actions("side".into()));
        assert_eq!(
            keys(&mut menu, b"\r", &live),
            Picked::Run(Action::Use {
                name: "side".into()
            }),
            "Enter on the page as drawn"
        );
        // What follows the closing key in the same read is not the menu's.
        let mut menu = Menu::new(false, true);
        let _ = shown(&mut menu, &live, "side", 120);
        assert_eq!(
            menu.feed(b"qxyz", &live, "side", Theme::plain(), 120),
            (Picked::Close, b"xyz".to_vec())
        );
    }

    #[test]
    fn every_line_of_the_actions_does_what_it_says() {
        let live = live();
        let mut menu = Menu::new(false, true);
        menu.page = Page::Actions("side".into());
        let _ = shown(&mut menu, &live, "side", 120);
        assert_eq!(
            keys(&mut menu, b"1", &live),
            Picked::Run(Action::Use {
                name: "side".into()
            })
        );
        menu.page = Page::Actions("side".into());
        let _ = shown(&mut menu, &live, "side", 120);
        assert_eq!(
            keys(&mut menu, b"2", &live),
            Picked::Run(Action::Unlock {
                name: "side".into()
            }),
            "a locked account opens"
        );
        let mut two = live.clone();
        two.accounts[1].runs_on = Some("claude-code".into());
        two.accounts[1].could_run_on = vec!["native".into()];
        let page = shown(&mut menu, &two, "side", 120);
        assert!(page.contains("Run its sessions on native"), "{page}");
        assert_eq!(
            keys(&mut menu, b"3", &two),
            Picked::Run(Action::RunOn {
                name: "side".into(),
                harness: "native".into()
            })
        );
        menu.page = Page::Actions("side".into());
        let mut open = live.clone();
        open.accounts[1].locked = None;
        let _ = shown(&mut menu, &open, "side", 120);
        assert_eq!(
            keys(&mut menu, b"2", &live),
            Picked::Redraw,
            "an open one asks for how long"
        );
        assert_eq!(menu.page, Page::Lock("side".into()));
        assert_eq!(
            keys(&mut menu, b"2", &open),
            Picked::Run(Action::Lock {
                name: "side".into(),
                for_ms: Some(3_600_000)
            }),
            "typed in the same read as the key that opened the page"
        );
        assert_eq!(
            keys(&mut menu, b"1", &live),
            Picked::Run(Action::Lock {
                name: "side".into(),
                for_ms: None
            })
        );
        menu.page = Page::Lock("side".into());
        let _ = shown(&mut menu, &live, "side", 120);
        assert_eq!(
            keys(&mut menu, b"\x1b", &live),
            Picked::Redraw,
            "a duration page steps back to the account"
        );
        assert_eq!(menu.page, Page::Actions("side".into()));

        let mut menu = Menu::new(false, true);
        menu.page = Page::Actions("side".into());
        let _ = shown(&mut menu, &live, "side", 120);
        // With `side` locked: 1 use, 2 unlock, 3 routing, 4 mode, 5 kill switch, 6 console.
        assert_eq!(
            keys(&mut menu, b"3", &live),
            Picked::Run(Action::RoutingOff)
        );
        assert_eq!(
            keys(&mut menu, b"4", &live),
            Picked::Run(Action::RoutingOn { balanced: false })
        );
        assert_eq!(
            keys(&mut menu, b"5", &live),
            Picked::Redraw,
            "the kill switch asks first"
        );
        assert_eq!(menu.page, Page::ConfirmOff);
        assert_eq!(keys(&mut menu, b"2", &live), Picked::Redraw);
        assert_eq!(
            menu.page,
            Page::Accounts,
            "`No, back` returns to the accounts"
        );
        menu.page = Page::Actions("side".into());
        let _ = shown(&mut menu, &live, "side", 120);
        assert_eq!(keys(&mut menu, b"6", &live), Picked::Run(Action::Console));
    }

    /// Routing off is turned on only with the consent given before; the kill switch offers to
    /// come back; and the close keys close from any page.
    #[test]
    fn routing_off_needs_the_consent_and_the_close_keys_close_from_any_page() {
        let mut off = live();
        off.routing = false;
        let mut menu = Menu::new(false, true);
        menu.page = Page::Actions("side".into());
        let _ = shown(&mut menu, &off, "side", 120);
        assert_eq!(
            keys(&mut menu, b"3", &off),
            Picked::Run(Action::RoutingOn { balanced: true }),
            "the mode the table keeps is the mode it comes back in"
        );
        let mut menu = Menu::new(false, false);
        menu.page = Page::Actions("side".into());
        let _ = shown(&mut menu, &off, "side", 120);
        assert_eq!(
            keys(&mut menu, b"3", &off),
            Picked::Say(NO_CONSENT.to_owned())
        );
        let mut killed = live();
        killed.off = true;
        killed.routing = false;
        let mut menu = Menu::new(false, false);
        menu.page = Page::Actions("side".into());
        let _ = shown(&mut menu, &killed, "side", 120);
        assert_eq!(
            keys(&mut menu, b"4", &killed),
            Picked::Run(Action::On),
            "routing off hides the mode line"
        );
        let open = live();
        // `q` and Escape step back from a duration page; Ctrl-C closes from any page.
        for key in [b"q".as_slice(), b"\x1b"] {
            menu.page = Page::Lock("side".into());
            let _ = shown(&mut menu, &open, "side", 120);
            assert_eq!(
                keys(&mut menu, key, &open),
                Picked::Redraw,
                "{key:?} steps back from the lock page"
            );
            assert_eq!(menu.page, Page::Actions("side".into()));
        }
        menu.page = Page::Lock("side".into());
        let _ = shown(&mut menu, &open, "side", 120);
        assert_eq!(
            keys(&mut menu, b"\x03", &open),
            Picked::Close,
            "Ctrl-C closes from the lock page"
        );
        let mut menu = Menu::new(false, true);
        let _ = shown(&mut menu, &open, "side", 120);
        assert_eq!(
            keys(&mut menu, b"\x03", &open),
            Picked::Close,
            "Ctrl-C closes the first page"
        );
        for key in [
            b"\x1b[H".as_slice(),
            b"\x1b[3~",
            b"\x1b[<64;10;5M",
            b"\x7f",
            b"\t",
            b" ",
        ] {
            assert_eq!(
                keys(&mut menu, key, &open),
                Picked::Nothing,
                "{key:?} is not the menu's"
            );
        }
    }

    /// A digit means the line the person saw: routing turns on while the menu is open (the
    /// actions page gains a line), and `4` still does what it was drawn as.
    #[test]
    fn a_digit_means_the_line_that_was_drawn() {
        let mut off = live();
        off.routing = false;
        let mut menu = Menu::new(false, true);
        menu.page = Page::Actions("side".into());
        let _ = shown(&mut menu, &off, "side", 120);
        // Routing off: 1 use, 2 unlock, 3 routing, 4 kill switch, 5 console. The daemon now
        // says routing is on: the mode line would move everything below it down by one.
        assert_eq!(
            keys(&mut menu, b"4", &off),
            Picked::Redraw,
            "4 was the kill switch when it was drawn"
        );
        assert_eq!(menu.page, Page::ConfirmOff);
    }

    /// `auto` and the default login first, then only seven ranked accounts.
    #[test]
    fn the_fixed_two_then_seven_ranked_accounts() {
        let mut state = live();
        let first = state.accounts[0].clone();
        for name in ["c", "d", "e", "f", "g", "h", "i"] {
            let mut next = first.clone();
            next.name = name.into();
            state.accounts.push(next);
        }
        let mut menu = Menu::new(false, true);
        let text = shown(&mut menu, &state, "side", 120);
        assert!(
            text.contains("\r\n  g ") && !text.contains("\r\n  h "),
            "{text:?}"
        );
        // The launch picker's two built-ins head the list, under its names, each once.
        assert!(
            text.contains("sessions\r\n  Auto\r\n  Claude Code\r\n  work "),
            "{text:?}"
        );
        assert_eq!(text.matches("Claude Code").count(), 1);
    }
}
