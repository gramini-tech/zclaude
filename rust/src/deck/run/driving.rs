//! The screen on a terminal that moves its cursor: keys in, frames out, and the account menu over it.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use super::{Back, Painter, Screen};
use crate::deck::compose::{Decoder, Input};
use crate::deck::{Msg, Out};
use crate::host::keys::{self as host_keys, Piece};
use crate::host::live::{self, Live};
use crate::host::menu::{Menu, Picked};
use crate::ui::ansi::CURSOR_SHOW;
use crate::ui::blocks::Look;
use crate::ui::prompt::Io;
use crate::ui::terminal;

/// The host's account menu, on a screen of its own.
struct OpenMenu(Menu);

impl OpenMenu {
    fn draw(&mut self, screen: &Screen, out: &mut dyn Write) -> std::io::Result<()> {
        let away = Live::AWAY;
        let live = screen.deck.account().unwrap_or(&away);
        let look = screen.deck.look();
        let drawn = self.0.draw(
            live,
            screen.deck.profile(),
            look.theme,
            look.width + 1,
            live::now(),
        );
        out.write_all(drawn.as_bytes())?;
        out.flush()
    }

    /// Whether the menu stays open after what was typed.
    fn feed(&mut self, typed: &str, screen: &mut Screen, out: &mut dyn Write) -> bool {
        let mut paste = false;
        let (pieces, _) = host_keys::scan(typed.as_bytes(), &mut paste);
        if pieces.iter().any(|p| matches!(p, Piece::Key(_))) {
            return false;
        }
        let live = screen.deck.account().unwrap_or(&Live::AWAY).clone();
        let look = screen.deck.look();
        let profile = screen.deck.profile().to_owned();
        let (picked, _) = self.0.feed(
            typed.as_bytes(),
            &live,
            &profile,
            look.theme,
            look.width + 1,
        );
        match picked {
            Picked::Nothing => true,
            Picked::Redraw => self.draw(screen, out).is_ok(),
            Picked::Close => false,
            Picked::Say(text) => {
                screen.deck.say_notice(text, Instant::now());
                false
            }
            Picked::Run(action) => {
                let back = screen.to_back.clone();
                action.run_off_thread(screen.home.clone(), move |text| {
                    let _ = back.send(Back::Msg(Msg::Notice(text)));
                });
                false
            }
        }
    }
}

pub(super) const MENU_SCREEN: &str = "\u{1b}[?1049h";
pub(super) const MENU_OFF: &str = "\u{1b}[?1049l";
pub(super) const PASTE_ON: &str = "\u{1b}[?2004h";
pub(super) const PASTE_OFF: &str = "\u{1b}[?2004l";

/// SIGTERM and SIGHUP: leave as usual, so that the terminal is left as it was found.
fn told_to_go() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        let _ = signal_hook::flag::register(signal, Arc::clone(&flag));
    }
    flag
}

/// Stop as Ctrl-Z stops any program, and take the terminal back on return.
fn suspend() {
    #[cfg(unix)]
    {
        let _lent = terminal::Lent::as_found();
        let _ = nix::sys::signal::raise(nix::sys::signal::Signal::SIGTSTP);
    }
}

/// The same look at the terminal's size now.
fn look_now(was: Look) -> (Look, usize) {
    let (columns, rows) = terminal::size();
    // The last column stays empty, so that no line wraps by itself.
    let mut look = Look::new(was.theme, usize::from(columns).saturating_sub(1));
    look.ascii = was.ascii;
    (look, usize::from(rows))
}

/// The terminal for as long as the screen has it.
#[derive(Default)]
struct Driver {
    decoder: Decoder,
    painter: Painter,
    menu: Option<OpenMenu>,
}

impl Driver {
    /// What was typed for the screen; an open menu keeps it.
    fn inputs(
        &mut self,
        typed: Option<String>,
        screen: &mut Screen,
        out: &mut dyn Write,
    ) -> std::io::Result<Vec<Input>> {
        let Some(open) = &mut self.menu else {
            return Ok(match typed {
                Some(typed) => self.decoder.feed(&typed),
                None => self.decoder.idle(),
            });
        };
        let stays = typed.is_none_or(|typed| open.feed(&typed, screen, out));
        if !stays {
            self.close_menu(out)?;
        }
        Ok(Vec::new())
    }

    fn close_menu(&mut self, out: &mut dyn Write) -> std::io::Result<()> {
        let was_open = self.menu.take().is_some();
        out.write_all(if was_open { MENU_OFF } else { "" }.as_bytes())
    }

    fn open_menu(&mut self, screen: &Screen, out: &mut dyn Write) -> std::io::Result<()> {
        let consented = screen.deck.account().is_some_and(|l| l.routing);
        let mut open = OpenMenu(Menu::new(false, consented));
        out.write_all(MENU_SCREEN.as_bytes())?;
        open.draw(screen, out)?;
        self.menu = Some(open);
        Ok(())
    }

    fn pause(&mut self, out: &mut dyn Write) -> std::io::Result<()> {
        self.clears(&[], out)?;
        suspend();
        out.write_all(PASTE_ON.as_bytes())
    }

    /// Take the screen off the terminal, so that something else can have it.
    fn clears(&mut self, finished: &[String], out: &mut dyn Write) -> std::io::Result<()> {
        self.painter.wipe(out, finished)?;
        out.write_all(PASTE_OFF.as_bytes())?;
        out.flush()
    }

    /// Do what the person wants done in this window, and come back.
    fn hands_over(&mut self, screen: &mut Screen, io: &mut Io<'_>) -> std::io::Result<()> {
        let Some(hand) = screen.hand.take() else {
            return Ok(());
        };
        let finished = screen.deck.drain();
        self.clears(&finished, io.out)?;
        screen.does(hand, io);
        io.out.write_all(PASTE_ON.as_bytes())
    }

    /// Whether to leave after `input`.
    fn takes(
        &mut self,
        input: Input,
        screen: &mut Screen,
        io: &mut Io<'_>,
    ) -> std::io::Result<bool> {
        if input == Input::Suspend {
            self.pause(io.out)?;
            return Ok(false);
        }
        let outs = screen.deck.input(input, Instant::now());
        if outs.contains(&Out::Menu) && self.menu.is_none() {
            self.open_menu(screen, io.out)?;
        }
        let mut raw = String::new();
        let leaves = screen.act(outs, &mut raw);
        io.out.write_all(raw.as_bytes())?;
        self.hands_over(screen, io)?;
        Ok(leaves)
    }

    fn paint(&mut self, screen: &mut Screen, out: &mut dyn Write) -> std::io::Result<()> {
        // The painter writes nothing when nothing moved, and leaving the menu is no move of its.
        out.flush()?;
        let (look, height) = look_now(screen.deck.look());
        screen.deck.resize(look);
        if self.menu.is_some() {
            return Ok(());
        }
        let finished = screen.deck.drain();
        let (rows, cursor) = screen.deck.screen(height, Instant::now(), live::now());
        self.painter
            .paint(out, &finished, rows, cursor, look.width + 1)
    }

    /// One wait for keys and what comes of them: whether the screen goes on.
    fn round(&mut self, screen: &mut Screen, io: &mut Io<'_>) -> std::io::Result<bool> {
        let typed = screen.typed(io).0;
        if typed.as_deref() == Some("") {
            return Ok(false);
        }
        let mut leaves = false;
        for input in self.inputs(typed, screen, io.out)? {
            leaves |= self.takes(input, screen, io)?;
        }
        leaves |= screen.goes(Some(&mut *io))?;
        self.paint(screen, io.out)?;
        Ok(!leaves)
    }

    /// Until the person leaves, or the program is told to go.
    fn stays(&mut self, screen: &mut Screen, io: &mut Io<'_>) -> std::io::Result<()> {
        let going = told_to_go();
        while !going.load(Ordering::SeqCst) && self.round(screen, io)? {}
        Ok(())
    }
}

pub(super) fn drive(screen: &mut Screen, io: &mut Io<'_>) -> std::io::Result<()> {
    let mut driver = Driver::default();
    io.out.write_all(PASTE_ON.as_bytes())?;
    driver.stays(screen, io)?;
    driver.close_menu(io.out)?;
    let finished = screen.deck.drain();
    driver.painter.wipe(io.out, &finished)?;
    write!(io.out, "{PASTE_OFF}{CURSOR_SHOW}{}\r\n", screen.farewell())?;
    io.out.flush()
}
