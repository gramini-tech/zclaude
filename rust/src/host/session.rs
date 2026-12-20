//! The host: the child in a pseudo-terminal one row shorter than the real one,
//! its output passed straight through (filter.rs), a shadow screen following
//! it, the bar on the bottom row, and a menu on the menu key.
//!
//! Every write to the real terminal happens on this loop's thread, so the
//! child's bytes and the bar's never interleave mid-sequence.

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};

use crate::host::bar::Bar;
use crate::host::filter::Filter;
use crate::host::keys::find_menu_key;

enum Event {
    Output(Vec<u8>),
    OutputDone,
    Input(Vec<u8>),
    Resize,
    Tick,
    Exit(u32),
}

/// The terminal put back as it was, whatever way the host ends.
struct RawMode;

impl RawMode {
    fn enter() -> Result<Self> {
        crossterm::terminal::enable_raw_mode().context("raw mode")?;
        Ok(Self)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// The child starts on a screen of its own, as it believes: the lines above the
/// cursor are scrolled up into the terminal's scrollback (nothing is erased, and
/// no blank lines are added), so the cursor's line is the top row, where the
/// child and the shadow screen both start. `cursor_row` is 0-based.
fn clean_top(rows: u16, cursor_row: u16) -> Vec<u8> {
    let mut out = Vec::new();
    if cursor_row > 0 {
        out.extend_from_slice(format!("\x1b[{rows};1H").as_bytes());
        out.extend(std::iter::repeat_n(b'\n', usize::from(cursor_row)));
    }
    out.extend_from_slice(b"\x1b[H");
    out
}

/// The cursor put where the shadow screen has it (setting a region moves it to the top left).
fn cursor_back(screen: &vt100::Screen) -> Vec<u8> {
    let (row, col) = screen.cursor_position();
    format!("\x1b[{};{}H", row + 1, col + 1).into_bytes()
}

/// A size vt100 accepts: never zero.
fn nonzero(value: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(value).unwrap_or(std::num::NonZeroU16::MIN)
}

/// A line to the file named by `ZCLAUDE_HOST_LOG`, when set: what the host saw of the terminal.
fn trace(line: &str) {
    if let Some(path) = std::env::var_os("ZCLAUDE_HOST_LOG")
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

fn size() -> (u16, u16) {
    crossterm::terminal::size().unwrap_or((80, 24))
}

/// Run `command` under the host; returns its exit code.
///
/// # Errors
/// When the pseudo-terminal or the child cannot be started.
pub fn run(command: &[String]) -> Result<i32> {
    let (cols, rows) = size();
    let child_rows = rows.saturating_sub(1).max(1);
    let pty = native_pty_system()
        .openpty(PtySize {
            rows: child_rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .context("opening a pseudo-terminal")?;
    let Some((program, args)) = command.split_first() else {
        anyhow::bail!("no program to run");
    };
    let mut builder = CommandBuilder::new(program);
    builder.args(args);
    builder.cwd(std::env::current_dir()?);
    builder.env("ZCLAUDE_HOST", "1");
    let mut child = pty
        .slave
        .spawn_command(builder)
        .with_context(|| format!("starting {program}"))?;
    drop(pty.slave);
    let mut reader = pty.master.try_clone_reader()?;
    let mut writer = pty.master.take_writer()?;

    let (tx, rx) = mpsc::channel();
    {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut buffer = [0u8; 16 * 1024];
            while let Ok(read) = reader.read(&mut buffer) {
                if read == 0
                    || tx
                        .send(Event::Output(
                            buffer.get(..read).unwrap_or_default().to_vec(),
                        ))
                        .is_err()
                {
                    break;
                }
            }
            let _ = tx.send(Event::OutputDone);
        });
    }
    // Raw mode, and where the cursor is, before anything else reads the keyboard: the
    // terminal's answer to the position query arrives on stdin.
    let _raw = RawMode::enter()?;
    let position = crossterm::cursor::position();
    trace(&format!("start: size {cols}x{rows}, cursor {position:?}"));
    // A terminal that does not answer: take the cursor to be on the last row, so the whole screen
    // goes up into scrollback (a few blank lines at worst) rather than under the child's output.
    let (_, cursor_row) = position.unwrap_or((0, rows.saturating_sub(1)));
    let mut out = std::io::stdout().lock();
    out.write_all(&clean_top(rows, cursor_row))?;
    spawn_input(tx.clone());
    spawn_ticks(tx.clone());
    spawn_resizes(tx.clone());
    {
        let tx = tx.clone();
        thread::spawn(move || {
            let code = child.wait().map_or(1, |status| status.exit_code());
            let _ = tx.send(Event::Exit(code));
        });
    }

    let mut host = Host::new(cols, rows);
    out.write_all(&host.filter.region())?;
    host.dirty = true;
    host.flush_bar(&mut out)?;

    let code = loop_events(&rx, &mut host, &mut out, &mut writer, pty.master.as_ref())?;
    // Back as it was: the full screen as the region, the bar row cleared, the cursor below the output.
    out.write_all(format!("\x1b[r\x1b[{rows};1H\x1b[0m\x1b[2K").as_bytes())?;
    out.flush()?;
    Ok(code)
}

fn loop_events(
    rx: &Receiver<Event>,
    host: &mut Host,
    out: &mut impl Write,
    writer: &mut Box<dyn Write + Send>,
    master: &dyn portable_pty::MasterPty,
) -> Result<i32> {
    let mut exit = None;
    let mut output_done = false;
    loop {
        let event = if host.dirty {
            match rx.recv_timeout(QUIET) {
                Ok(event) => Some(event),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(event) => Some(event),
                Err(_) => break,
            }
        };
        let Some(event) = event else {
            host.flush_bar(out)?;
            continue;
        };
        match event {
            Event::Output(bytes) => host.output(&bytes, out)?,
            Event::OutputDone => output_done = true,
            Event::Input(bytes) => host.input(&bytes, out, writer)?,
            Event::Resize => {
                let (cols, rows) = size();
                trace(&format!("resize: {cols}x{rows}"));
                host.resize(cols, rows, out)?;
                master.resize(PtySize {
                    rows: host.child_rows(),
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })?;
            }
            Event::Tick => host.tick(),
            Event::Exit(code) => exit = Some(code),
        }
        if exit.is_some() && output_done {
            break;
        }
        host.flush_bar(out)?;
    }
    Ok(exit.map_or(1, |code| i32::try_from(code).unwrap_or(1)))
}

struct Host {
    cols: u16,
    rows: u16,
    filter: Filter,
    shadow: vt100::Parser,
    bar: Bar,
    dirty: bool,
    menu: Option<Menu>,
    /// The child's output held while the menu is open.
    held: Vec<u8>,
    started: Instant,
    last_pick: Option<&'static str>,
    /// When the child last wrote: the bar waits for a quiet moment.
    last_output: Instant,
}

/// How long the child's output must pause before the bar is drawn in between.
const QUIET: Duration = Duration::from_millis(25);

struct Menu {
    /// The child was on the alternate screen, which a second switch cannot nest in:
    /// the screen is painted back from the shadow on close.
    repaint: bool,
}

const MENU_ITEMS: [(&str, &str); 3] = [
    ("1", "Switch account"),
    ("2", "Router on/off"),
    ("3", "Kill switch"),
];

impl Host {
    fn new(cols: u16, rows: u16) -> Self {
        let child_rows = rows.saturating_sub(1).max(1);
        Self {
            cols,
            rows,
            filter: Filter::new(child_rows),
            shadow: vt100::Parser::new(nonzero(child_rows), nonzero(cols), 0),
            bar: Bar::default(),
            dirty: true,
            menu: None,
            held: Vec::new(),
            started: Instant::now(),
            last_pick: None,
            last_output: Instant::now(),
        }
    }

    fn child_rows(&self) -> u16 {
        self.rows.saturating_sub(1).max(1)
    }

    fn output(&mut self, bytes: &[u8], out: &mut impl Write) -> Result<()> {
        if self.menu.is_some() {
            self.held.extend_from_slice(bytes);
            return Ok(());
        }
        self.shadow.process(bytes);
        self.last_output = Instant::now();
        let mut passed = Vec::with_capacity(bytes.len() + 16);
        let after = self.filter.push(bytes, &mut passed);
        out.write_all(&passed)?;
        self.dirty |= after.redraw;
        Ok(())
    }

    fn input(&mut self, bytes: &[u8], out: &mut impl Write, writer: &mut impl Write) -> Result<()> {
        if self.menu.is_some() {
            return self.menu_input(bytes, out);
        }
        if let Some((at, len)) = find_menu_key(bytes) {
            let (before, rest) = bytes.split_at(at.min(bytes.len()));
            writer.write_all(before)?;
            writer.flush()?;
            self.open_menu(out)?;
            let after = rest.get(len..).unwrap_or_default();
            if !after.is_empty() {
                self.menu_input(after, out)?;
            }
        } else {
            writer.write_all(bytes)?;
            writer.flush()?;
        }
        Ok(())
    }

    fn resize(&mut self, cols: u16, rows: u16, out: &mut impl Write) -> Result<()> {
        self.cols = cols;
        self.rows = rows;
        self.filter.set_rows(self.child_rows());
        self.shadow
            .set_size(nonzero(self.child_rows()), nonzero(cols));
        out.write_all(&self.filter.region())?;
        self.dirty = true;
        Ok(())
    }

    fn tick(&mut self) {
        let next = self.bar_now();
        if next != self.bar {
            self.dirty = true;
        }
    }

    fn bar_now(&self) -> Bar {
        let elapsed = self.started.elapsed().as_secs();
        let mut segments = vec![
            "● zclaude host (prototype)".to_string(),
            format!("up {}:{:02}", elapsed / 60, elapsed % 60),
            "⌥Z or Ctrl-] menu".to_string(),
        ];
        if let Some(pick) = self.last_pick {
            segments.insert(2, format!("picked: {pick}"));
        }
        Bar { segments }
    }

    fn flush_bar(&mut self, out: &mut impl Write) -> Result<()> {
        // Only at rest: never inside a character, a sequence or a frame, and only after the output paused,
        // or the bar's own cursor moves cancel a pending line wrap and split what the child is drawing.
        let busy = self.last_output.elapsed() < QUIET || !self.filter.at_rest();
        if !self.dirty || self.menu.is_some() || busy {
            out.flush()?;
            return Ok(());
        }
        self.bar = self.bar_now();
        let screen = self.shadow.screen();
        let attributes = screen.attributes_formatted();
        let drawn = self.bar.draw(
            self.rows,
            self.cols,
            screen.cursor_position(),
            attributes.as_bytes(),
        );
        out.write_all(&drawn)?;
        out.flush()?;
        self.dirty = false;
        Ok(())
    }

    fn open_menu(&mut self, out: &mut impl Write) -> Result<()> {
        let repaint = self.shadow.screen().alternate_screen();
        if !repaint {
            out.write_all(b"\x1b[?1049h")?;
        }
        self.menu = Some(Menu { repaint });
        Self::draw_menu(out)
    }

    fn draw_menu(out: &mut impl Write) -> Result<()> {
        let mut text =
            String::from("\x1b[?2026h\x1b[0m\x1b[H\x1b[2J\r\n  \x1b[1mzclaude\x1b[0m\r\n\r\n");
        for (key, label) in MENU_ITEMS {
            let _ = write!(text, "   {key}  {label}\r\n");
        }
        text.push_str("\r\n   q  close\r\n\x1b[?2026l");
        out.write_all(text.as_bytes())?;
        out.flush()?;
        Ok(())
    }

    fn menu_input(&mut self, bytes: &[u8], out: &mut impl Write) -> Result<()> {
        for &byte in bytes {
            if let Some((_, label)) = MENU_ITEMS
                .iter()
                .find(|(key, _)| key.as_bytes().first() == Some(&byte))
            {
                self.last_pick = Some(label);
                return self.close_menu(out);
            }
            if matches!(byte, b'q' | 0x1b | 0x1d | 0x03) {
                return self.close_menu(out);
            }
        }
        Ok(())
    }

    fn close_menu(&mut self, out: &mut impl Write) -> Result<()> {
        let Some(menu) = self.menu.take() else {
            return Ok(());
        };
        if menu.repaint {
            // Painted back from the shadow: the child's screen as it last drew it.
            out.write_all(b"\x1b[?2026h\x1b[H\x1b[2J")?;
            out.write_all(self.shadow.screen().contents_formatted().as_bytes())?;
            out.write_all(b"\x1b[?2026l")?;
        } else {
            // Back to the main screen, which the terminal kept as it was.
            out.write_all(b"\x1b[?1049l")?;
        }
        out.write_all(&self.filter.region())?;
        out.write_all(&cursor_back(self.shadow.screen()))?;
        let held = std::mem::take(&mut self.held);
        self.output(&held, out)?;
        self.dirty = true;
        Ok(())
    }
}

fn spawn_input(tx: Sender<Event>) {
    thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buffer = [0u8; 4096];
        while let Ok(read) = stdin.read(&mut buffer) {
            if read == 0
                || tx
                    .send(Event::Input(
                        buffer.get(..read).unwrap_or_default().to_vec(),
                    ))
                    .is_err()
            {
                break;
            }
        }
    });
}

fn spawn_ticks(tx: Sender<Event>) {
    thread::spawn(move || {
        while tx.send(Event::Tick).is_ok() {
            thread::sleep(Duration::from_secs(1));
        }
    });
}

#[cfg(unix)]
fn spawn_resizes(tx: Sender<Event>) {
    use signal_hook::consts::SIGWINCH;
    use signal_hook::iterator::Signals;
    if let Ok(mut signals) = Signals::new([SIGWINCH]) {
        thread::spawn(move || {
            for _ in signals.forever() {
                if tx.send(Event::Resize).is_err() {
                    break;
                }
            }
        });
    }
}

#[cfg(not(unix))]
fn spawn_resizes(tx: Sender<Event>) {
    // No SIGWINCH: the size is compared once a second instead.
    thread::spawn(move || {
        let mut last = size();
        loop {
            thread::sleep(Duration::from_millis(500));
            let now = size();
            if now != last {
                last = now;
                if tx.send(Event::Resize).is_err() {
                    break;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_the_child_on_a_clean_top_row_without_erasing_anything() {
        assert_eq!(
            clean_top(24, 0),
            b"\x1b[H",
            "already at the top: nothing scrolled"
        );
        let moved = clean_top(24, 5);
        assert_eq!(
            moved,
            [b"\x1b[24;1H".as_slice(), b"\n\n\n\n\n", b"\x1b[H"].concat(),
            "the five lines above the cursor go up into scrollback, no more"
        );
        assert!(!moved.contains(&b'J'), "never an erase of the display");
    }
}
