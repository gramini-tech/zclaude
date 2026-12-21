//! The menu on the menu key: a page of numbered lines, chosen with a digit,
//! closed with `q`, Escape, the menu key or Ctrl-C. Three pages: the actions,
//! the accounts to start new sessions on, and the question before the kill
//! switch. Every line is an [`Action`] the host runs once the menu closes.

use std::fmt::Write as _;

use crate::host::actions::Action;
use crate::host::live::Live;
use crate::model::active::{AUTO_ACCOUNT, DEFAULT_ACCOUNT};

/// What a key pressed in the menu came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Picked {
    /// Stay in the menu as it is.
    Nothing,
    /// Another page: draw the menu again.
    Redraw,
    Close,
    Run(Action),
    /// Close, and say this in the bar (why nothing was done).
    Say(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Page {
    Main,
    ConfirmOff,
    Pick,
    /// The accounts, each with its lock; a locked one opens on its digit.
    Locks,
    /// How long to lock one account.
    Lock(String),
}

/// The spans the menu locks for (none: until unlocked).
const LOCK_FOR: [(Option<u64>, &str); 3] = [
    (None, "until unlocked"),
    (Some(3_600_000), "for 1 hour"),
    (Some(4 * 3_600_000), "for 4 hours"),
];

/// What a line's digit does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    Run(Action),
    Page(Page),
    Say(&'static str),
}

/// How many accounts the pick page lists (the two fixed choices follow).
const PICKED: usize = 7;

/// The menu while it is open.
#[derive(Debug, Clone)]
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
    /// The lines as they were last drawn: a digit means what the person saw, even when a
    /// live update changes the page between the drawing and the key.
    shown: Option<Vec<(String, Choice)>>,
}

impl Menu {
    pub(crate) fn new(repaint: bool, consented: bool) -> Self {
        Self {
            page: Page::Main,
            shown: None,
            repaint,
            entered: false,
            consented,
        }
    }

    /// The page's lines as they stand: what each says, and what its digit does.
    fn lines(&self, live: &Live) -> Vec<(String, Choice)> {
        match &self.page {
            Page::Main if !live.daemon => vec![],
            Page::Main => {
                let routing = if live.routing {
                    (
                        "Routing: on. Turn it off".to_owned(),
                        Choice::Run(Action::RoutingOff),
                    )
                } else {
                    let choice = if self.consented {
                        Choice::Run(Action::RoutingOn {
                            balanced: live.mode == "balanced",
                        })
                    } else {
                        Choice::Say(NO_CONSENT)
                    };
                    ("Routing: off. Turn it on".to_owned(), choice)
                };
                let mode = if live.routing {
                    let (now, other, balanced) = if live.mode == "balanced" {
                        ("balanced", "sticky", false)
                    } else {
                        ("sticky", "balanced", true)
                    };
                    Some((
                        format!("Mode: {now}. Switch to {other}"),
                        Choice::Run(Action::RoutingOn { balanced }),
                    ))
                } else {
                    None
                };
                let kill = if live.off {
                    (
                        "zclaude is off. Switch it back on".to_owned(),
                        Choice::Run(Action::On),
                    )
                } else {
                    (
                        "Switch zclaude off (every claude on the default login)".to_owned(),
                        Choice::Page(Page::ConfirmOff),
                    )
                };
                [
                    Some(routing),
                    mode,
                    Some((
                        "Account new sessions start on: choose".to_owned(),
                        Choice::Page(Page::Pick),
                    )),
                    Some(kill),
                    Some(("Open the console".to_owned(), Choice::Run(Action::Console))),
                    Some((
                        "Lock or unlock an account".to_owned(),
                        Choice::Page(Page::Locks),
                    )),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
            Page::ConfirmOff => vec![
                (
                    "Yes, switch zclaude off".to_owned(),
                    Choice::Run(Action::Off),
                ),
                ("No, back".to_owned(), Choice::Page(Page::Main)),
            ],
            Page::Pick => pick_lines(live),
            Page::Locks => lock_lines(live, super::live::now()),
            Page::Lock(name) => LOCK_FOR
                .iter()
                .map(|(for_ms, label)| {
                    (
                        format!("Lock {name} {label}"),
                        Choice::Run(Action::Lock {
                            name: name.clone(),
                            for_ms: *for_ms,
                        }),
                    )
                })
                .collect(),
        }
    }

    /// The page as the terminal shows it: the title, the bar as it stands, the lines, how to leave.
    pub(crate) fn draw(&mut self, live: &Live, profile: &str) -> String {
        let mut text =
            String::from("\x1b[?2026h\x1b[0m\x1b[H\x1b[2J\r\n  \x1b[1mzclaude\x1b[0m\r\n  ");
        // The bar as it stands, without its last segment (the menu key's hint: the menu is open).
        let bar = live.segments(profile, None, super::live::now());
        let heading = bar.get(..bar.len().saturating_sub(1)).unwrap_or_default();
        text.push_str(&heading.join("   "));
        text.push_str("\r\n\r\n");
        let lines = self.lines(live);
        self.shown = Some(lines.clone());
        if lines.is_empty() {
            text.push_str(DOWN);
        }
        for (n, (label, _)) in lines.iter().enumerate() {
            let _ = writeln!(text, "   {}  {label}\r", n + 1);
        }
        let leave = if self.page == Page::Main {
            "close"
        } else {
            "back"
        };
        let _ = write!(text, "\r\n   q  {leave}\r\n\x1b[?2026l");
        text
    }

    /// A key pressed in the menu.
    pub(crate) fn key(&mut self, byte: u8, live: &Live) -> Picked {
        if matches!(byte, b'q' | 0x1b | 0x03 | 0x1d) {
            return if self.page == Page::Main || byte == 0x03 || byte == 0x1d {
                Picked::Close
            } else {
                // A lock's durations go back to the accounts; everything else to the actions.
                self.page = if matches!(self.page, Page::Lock(_)) {
                    Page::Locks
                } else {
                    Page::Main
                };
                self.shown = None;
                Picked::Redraw
            };
        }
        let Some((_, choice)) = (b'1'..=b'9')
            .contains(&byte)
            .then(|| usize::from(byte - b'1'))
            .and_then(|at| {
                let lines = self.shown.clone().unwrap_or_else(|| self.lines(live));
                lines.get(at).cloned()
            })
        else {
            return Picked::Nothing;
        };
        match choice {
            Choice::Run(action) => Picked::Run(action),
            Choice::Page(page) => {
                self.page = page;
                self.shown = None;
                Picked::Redraw
            }
            Choice::Say(text) => Picked::Say(text.to_owned()),
        }
    }
}

/// What the menu says when routing was never turned on: the risk is read in a terminal first.
pub(crate) const NO_CONSENT: &str = "Run `zclaude router on` in a terminal to turn routing on";

const DOWN: &str =
    "  The zclaude daemon is not running; start it with `zclaude setup services`.\r\n\r\n";

/// The lock page: every ranked account with its lock; a locked one opens on its digit.
fn lock_lines(live: &Live, now: u64) -> Vec<(String, Choice)> {
    live.accounts
        .iter()
        .take(PICKED)
        .map(|a| {
            let label = match (&a.locked, a.plan.as_str()) {
                (Some(lock), _) => format!("{} · {}", a.name, lock.text(now)),
                (None, "") => a.name.clone(),
                (None, plan) => format!("{} ({plan})", a.name),
            };
            let choice = if a.locked.is_some() {
                Choice::Run(Action::Unlock {
                    name: a.name.clone(),
                })
            } else {
                Choice::Page(Page::Lock(a.name.clone()))
            };
            (label, choice)
        })
        .collect()
}

/// The pick page: the accounts the ranking lists, then the default login and `auto`.
fn pick_lines(live: &Live) -> Vec<(String, Choice)> {
    live.accounts
        .iter()
        .take(PICKED)
        .map(|a| {
            let label = if a.plan.is_empty() {
                a.name.clone()
            } else {
                format!("{} ({})", a.name, a.plan)
            };
            (
                label,
                Choice::Run(Action::Use {
                    name: a.name.clone(),
                }),
            )
        })
        .chain([
            (
                "claude (the default login)".to_owned(),
                Choice::Run(Action::Use {
                    name: DEFAULT_ACCOUNT.to_owned(),
                }),
            ),
            (
                "auto (the account with the most room)".to_owned(),
                Choice::Run(Action::Use {
                    name: AUTO_ACCOUNT.to_owned(),
                }),
            ),
        ])
        .collect()
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss)] // epoch milliseconds as the API carries them
mod tests {
    use super::*;
    use serde_json::json;

    fn live(routing: bool, off: bool) -> Live {
        Live::read(
            &json!({
                "router": { "mode": "balanced", "enabled": routing },
                "ranking": {
                    "classes": { "opus": [{ "name": "other" }] },
                    "accounts": [{ "name": "work", "plan": "Max 5x", "windows": [] }]
                }
            }),
            off,
        )
    }

    #[test]
    fn every_line_of_the_main_page_does_what_it_says() {
        let mut menu = Menu::new(false, true);
        assert_eq!(
            menu.key(b'1', &live(true, false)),
            Picked::Run(Action::RoutingOff)
        );
        assert_eq!(
            menu.key(b'2', &live(true, false)),
            Picked::Run(Action::RoutingOn { balanced: false })
        );
        assert_eq!(menu.key(b'3', &live(true, false)), Picked::Redraw);
        assert_eq!(menu.page, Page::Pick);
        assert_eq!(
            menu.key(b'1', &live(true, false)),
            Picked::Run(Action::Use {
                name: "work".into()
            })
        );
        let mut menu = Menu::new(false, true);
        assert_eq!(menu.key(b'4', &live(true, false)), Picked::Redraw);
        assert_eq!(menu.page, Page::ConfirmOff);
        assert_eq!(menu.key(b'2', &live(true, false)), Picked::Redraw);
        assert_eq!(menu.page, Page::Main);
        assert_eq!(menu.key(b'4', &live(true, false)), Picked::Redraw);
        assert_eq!(menu.key(b'1', &live(true, false)), Picked::Run(Action::Off));
        let mut menu = Menu::new(false, true);
        assert_eq!(
            menu.key(b'5', &live(true, false)),
            Picked::Run(Action::Console)
        );
    }

    #[test]
    fn routing_off_is_turned_on_only_with_the_consent_given_before() {
        let mut menu = Menu::new(false, true);
        assert_eq!(
            menu.key(b'1', &live(false, false)),
            Picked::Run(Action::RoutingOn { balanced: true }),
            "the mode the table keeps is the mode it comes back in"
        );
        let mut menu = Menu::new(false, false);
        assert_eq!(
            menu.key(b'1', &live(false, false)),
            Picked::Say(NO_CONSENT.to_owned())
        );
    }

    #[test]
    fn the_kill_switch_offers_to_come_back_and_the_close_keys_close() {
        let mut menu = Menu::new(false, false);
        assert_eq!(
            menu.key(b'3', &live(false, true)),
            Picked::Run(Action::On),
            "routing off hides the mode line, so the kill switch is third"
        );
        assert_eq!(menu.key(b'q', &live(false, true)), Picked::Close);
        assert_eq!(menu.key(0x1b, &live(false, true)), Picked::Close);
        assert_eq!(menu.key(0x1d, &live(false, true)), Picked::Close);
        assert_eq!(menu.key(0x03, &live(false, true)), Picked::Close);
        assert_eq!(menu.key(b'9', &live(false, true)), Picked::Nothing);
    }

    #[test]
    fn without_a_daemon_the_menu_says_so_and_no_digit_does_anything() {
        let mut menu = Menu::new(false, true);
        let away = Live::AWAY;
        for key in b'1'..=b'5' {
            assert_eq!(menu.key(key, &away), Picked::Nothing);
        }
        let drawn = menu.draw(&away, "work");
        assert!(drawn.contains("daemon is not running"));
        assert!(drawn.contains("● work"));
        assert!(
            !drawn.contains("menu"),
            "the menu does not print its own key hint"
        );
    }

    #[test]
    fn an_account_locks_for_a_chosen_while_and_a_locked_one_opens() {
        let mut state = live(true, false);
        state.accounts[0].locked = Some(crate::host::live::Lock {
            until_ms: None,
            why: None,
            source: "manual".into(),
        });
        let mut menu = Menu::new(false, false);
        assert_eq!(menu.key(b'6', &state), Picked::Redraw);
        assert_eq!(menu.page, Page::Locks);
        assert_eq!(menu.lines(&state)[0].0, "work · locked");
        assert_eq!(
            menu.key(b'1', &state),
            Picked::Run(Action::Unlock {
                name: "work".into()
            })
        );
        state.accounts[0].locked = None;
        assert_eq!(menu.key(b'1', &state), Picked::Redraw, "asks for how long");
        assert_eq!(menu.page, Page::Lock("work".into()));
        assert_eq!(menu.key(b'q', &state), Picked::Redraw);
        assert_eq!(menu.page, Page::Locks);
        let mut menu = Menu::new(false, false);
        menu.page = Page::Lock("side".into());
        assert_eq!(
            menu.key(b'2', &state),
            Picked::Run(Action::Lock {
                name: "side".into(),
                for_ms: Some(3_600_000)
            })
        );
        assert_eq!(
            menu.key(b'1', &state),
            Picked::Run(Action::Lock {
                name: "side".into(),
                for_ms: None
            })
        );
        assert_eq!(
            menu.key(b'3', &state),
            Picked::Run(Action::Lock {
                name: "side".into(),
                for_ms: Some(4 * 3_600_000)
            })
        );
    }

    #[test]
    fn the_bar_says_when_the_session_s_own_account_is_locked() {
        let mut state = live(true, false);
        let now = crate::host::live::now();
        assert_eq!(state.segments("work", None, now)[0], "● work · Max 5x");
        let lock = crate::host::live::Lock {
            until_ms: Some((now + 3_600_000) as f64),
            why: Some("in use on the web".into()),
            source: "manual".into(),
        };
        let clock = crate::model::time::local_clock(now + 3_600_000, now);
        assert_eq!(lock.text(now), format!("locked until {clock}"));
        state.accounts[0].locked = Some(lock);
        assert_eq!(
            state.segments("work", None, now)[0],
            format!("● work · Max 5x · locked until {clock}")
        );
        let open = crate::host::live::Lock {
            until_ms: None,
            why: Some("in use on the web".into()),
            source: "manual".into(),
        };
        assert_eq!(open.text(now), "locked (in use on the web)");
        // The row as the daemon will carry it.
        let row = json!({ "name": "work", "plan": "Pro", "windows": [],
            "locked": { "until": null, "why": null, "source": "auth" } });
        let live = Live::read(
            &json!({ "router": { "enabled": true }, "ranking": { "accounts": [row] } }),
            false,
        );
        assert_eq!(live.segments("work", None, now)[0], "● work · Pro · locked");
    }

    #[test]
    fn the_pick_page_lists_the_accounts_then_the_fixed_two() {
        let mut menu = Menu::new(false, false);
        menu.page = Page::Pick;
        let mut state = live(true, false);
        state.accounts[0].name = "a".into();
        for name in ["b", "c", "d", "e", "f", "g", "h", "i"] {
            state.accounts.push(crate::host::live::Account {
                name: name.into(),
                plan: String::new(),
                windows: vec![],
                locked: None,
            });
        }
        let lines = menu.lines(&state);
        assert_eq!(lines.len(), PICKED + 2);
        assert_eq!(lines[0].0, "a (Max 5x)");
        assert_eq!(lines[6].0, "g");
        assert!(!lines.iter().any(|(label, _)| label.starts_with('h')));
        assert_eq!(
            lines[PICKED].1,
            Choice::Run(Action::Use {
                name: DEFAULT_ACCOUNT.to_owned()
            })
        );
        assert_eq!(
            lines[PICKED + 1].1,
            Choice::Run(Action::Use {
                name: AUTO_ACCOUNT.to_owned()
            })
        );
    }
}

#[cfg(test)]
mod shown_tests {
    use super::*;
    use serde_json::json;

    fn live(routing: bool) -> Live {
        Live::read(
            &json!({
                "router": { "mode": "balanced", "enabled": routing },
                "ranking": { "accounts": [{ "name": "work", "plan": "Max 5x", "windows": [] }] }
            }),
            false,
        )
    }

    /// A profile whose name contains "menu" still heads the menu: the hint is dropped by
    /// position, not by what a segment says.
    #[test]
    fn a_profile_called_menu_still_heads_the_menu() {
        for name in ["menu", "gourmenu", "work"] {
            let drawn = Menu::new(false, true).draw(&Live::AWAY, name);
            assert!(drawn.contains(&format!("● {name}")), "{name}: {drawn:?}");
            assert!(
                !drawn.contains("⌥Z or Ctrl-] menu"),
                "the hint is the bar's, not the menu's: {drawn:?}"
            );
        }
    }

    /// A digit means the line the person saw: routing turns on while the menu is open (a
    /// live update inserts the mode line), and `2` still opens the accounts it was drawn as.
    #[test]
    fn a_digit_means_the_line_that_was_drawn() {
        let mut menu = Menu::new(false, true);
        let _ = menu.draw(&live(false), "work");
        // Routing off: 1 routing, 2 accounts, 3 kill switch, 4 console, 5 locks.
        // The daemon now says routing is on: the mode line would move everything down by one.
        assert_eq!(menu.key(b'2', &live(true)), Picked::Redraw);
        assert_eq!(
            menu.page,
            Page::Pick,
            "2 was the accounts when it was drawn"
        );
    }
}
