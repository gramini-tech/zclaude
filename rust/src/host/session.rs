//! The host: the child in a pseudo-terminal one row shorter than the real one,
//! its output passed straight through (filter.rs), a shadow screen following
//! it, the bar on the bottom row showing the machine as the daemon sees it
//! (live.rs), and a menu on the menu key (menu.rs).
//!
//! Every write to the real terminal happens on this loop's thread, so the
//! child's bytes and the bar's never interleave mid-sequence.

use std::io::{Read, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};

use crate::host::bar::Bar;
use crate::host::filter::Filter;
use crate::host::keys::find_menu_key;
use crate::host::live::{self, Live};
use crate::host::menu::{Menu, Picked};
use crate::host::{Seed, actions::Action};
use crate::launch::envs::Vars;
use crate::model::paths::Home;

/// What the loop reacts to, from the threads around it.
pub(crate) enum Event {
    Output(Vec<u8>),
    OutputDone,
    Input(Vec<u8>),
    Resize,
    Tick,
    /// The machine as the daemon last said it is (live.rs).
    Live(Live),
    /// What a menu action came to, for the bar.
    Notice(String),
    /// The child stopped itself (Ctrl-Z): the host stops with it.
    Stopped,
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

/// Everything the host starts the child with, as the launcher worked it out.
pub(crate) struct Launch<'a> {
    pub command: &'a [String],
    /// The child's environment, exactly.
    pub env: &'a Vars,
    pub seed: Seed,
    /// The home whose daemon the bar reads.
    pub home: Home,
}

/// Run the command under the host for a session on `seed`'s profile; returns its
/// exit code. `on_spawn` gets the child's pid once it runs (the session record).
///
/// # Errors
/// When the pseudo-terminal or the child cannot be started, or the terminal cannot be written.
pub fn run(launch: Launch<'_>, on_spawn: impl FnOnce(u32)) -> Result<i32> {
    // Raw mode, and where the cursor is, before anything else reads the keyboard (the terminal's
    // answer to the position query arrives on stdin) and before the child exists: a failure here
    // leaves nothing running, and the launcher starts the program as it always did.
    let mut raw = Some(RawMode::enter()?);
    let position = crossterm::cursor::position();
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
    let Some((program, args)) = launch.command.split_first() else {
        anyhow::bail!("no program to run");
    };
    let mut builder = CommandBuilder::new(program);
    builder.args(args);
    builder.cwd(std::env::current_dir()?);
    builder.env_clear();
    for (key, value) in launch.env {
        builder.env(key, value);
    }
    let child = pty.slave.spawn_command(builder).with_context(|| {
        raw.take();
        format!("starting {program}")
    })?;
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
    let pid = child.process_id().unwrap_or(0);
    on_spawn(pid);
    spawn_waiter(child, tx.clone());
    trace(&format!(
        "start: size {cols}x{rows}, cursor {position:?}, pid {pid}"
    ));
    // A terminal that does not answer: take the cursor to be on the last row, so the whole screen
    // goes up into scrollback (a few blank lines at worst) rather than under the child's output.
    let (_, cursor_row) = position.unwrap_or((0, rows.saturating_sub(1)));
    let mut out = std::io::stdout().lock();
    out.write_all(&clean_top(rows, cursor_row))?;
    spawn_input(tx.clone());
    spawn_ticks(tx.clone());
    spawn_resizes(tx.clone());
    live::follow(launch.home.clone(), tx.clone());

    let mut host = Host::new(launch.seed, launch.home, tx, cols, rows, pid);
    out.write_all(&host.filter.region())?;
    host.dirty = true;
    host.flush_bar(&mut out)?;

    let code = loop_events(
        &rx,
        &mut host,
        &mut out,
        &mut writer,
        pty.master.as_ref(),
        &mut raw,
    )?;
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
    raw: &mut Option<RawMode>,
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
            Event::Resize => host.resized(out, master)?,
            Event::Tick => host.tick(),
            Event::Live(live) => host.live_changed(live, out)?,
            Event::Notice(text) => host.noticed(text),
            Event::Stopped => {
                // The child stopped itself (Ctrl-Z): put the terminal back, stop with it, and
                // when the shell brings this process back, bring the child back on a clean top row.
                trace("stopped");
                out.write_all(bar_off(host.rows).as_bytes())?;
                out.flush()?;
                raw.take();
                let _ = signal_hook::low_level::raise(signal_hook::consts::SIGTSTP);
                trace("continued");
                *raw = Some(RawMode::enter()?);
                host.resumed(out, master)?;
            }
            Event::Exit(code) => exit = Some(code),
        }
        if exit.is_some() && output_done {
            break;
        }
        host.flush_bar(out)?;
    }
    Ok(exit.map_or(1, |code| i32::try_from(code).unwrap_or(1)))
}

/// The terminal without its bar: the full screen as the region, the bar row cleared.
fn bar_off(rows: u16) -> String {
    format!("\x1b[r\x1b[{rows};1H\x1b[0m\x1b[2K")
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
    /// The machine as the daemon last said it is.
    live: Live,
    seed: Seed,
    home: Home,
    tx: Sender<Event>,
    /// The child's pid, for the SIGCONT after a stop (0: unknown).
    child_pid: u32,
    /// The last action's result, and when it came: it shows for a moment.
    notice: Option<(String, Instant)>,
    /// When the child last wrote: the bar waits for a quiet moment.
    last_output: Instant,
}

/// How long the child's output must pause before the bar is drawn in between.
const QUIET: Duration = Duration::from_millis(25);
/// How long an action's result stays in the bar.
const NOTICE_FOR: Duration = Duration::from_secs(5);

impl Host {
    fn new(
        seed: Seed,
        home: Home,
        tx: Sender<Event>,
        cols: u16,
        rows: u16,
        child_pid: u32,
    ) -> Self {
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
            live: Live::AWAY,
            seed,
            home,
            tx,
            child_pid,
            notice: None,
            last_output: Instant::now(),
        }
    }

    fn child_rows(&self) -> u16 {
        self.rows.saturating_sub(1).max(1)
    }

    fn pty_size(&self, rows: u16) -> PtySize {
        PtySize {
            rows,
            cols: self.cols,
            pixel_width: 0,
            pixel_height: 0,
        }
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
            // The menu key closes the menu, in whatever shape it arrives (its digits and
            // letters must not be read as menu lines).
            let Some(key) = find_menu_key(bytes) else {
                return self.menu_input(bytes, out, writer);
            };
            let (before, rest) = bytes.split_at(key.at.min(bytes.len()));
            self.menu_input(before, out, writer)?;
            if self.menu.is_some() && !key.release {
                self.close_menu(out)?;
            }
            return self.input(rest.get(key.len..).unwrap_or_default(), out, writer);
        }
        if let Some(key) = find_menu_key(bytes) {
            let (before, rest) = bytes.split_at(key.at.min(bytes.len()));
            writer.write_all(before)?;
            writer.flush()?;
            let after = rest.get(key.len..).unwrap_or_default();
            if key.release {
                // The child never saw this key's press, so it does not see its release.
                return self.input(after, out, writer);
            }
            self.open_menu(out)?;
            if !after.is_empty() {
                self.menu_input(after, out, writer)?;
            }
        } else {
            writer.write_all(bytes)?;
            writer.flush()?;
        }
        Ok(())
    }

    fn resized(
        &mut self,
        out: &mut impl Write,
        master: &dyn portable_pty::MasterPty,
    ) -> Result<()> {
        let (cols, rows) = size();
        trace(&format!("resize: {cols}x{rows}"));
        self.set_size(cols, rows, out)?;
        master.resize(self.pty_size(self.child_rows()))?;
        Ok(())
    }

    /// The size as the terminal now has it: the region follows, the bar is redrawn.
    fn set_size(&mut self, cols: u16, rows: u16, out: &mut impl Write) -> Result<()> {
        self.cols = cols;
        self.rows = rows;
        self.filter.set_rows(self.child_rows());
        self.shadow
            .set_size(nonzero(self.child_rows()), nonzero(cols));
        out.write_all(&self.filter.region())?;
        self.dirty = true;
        Ok(())
    }

    /// Back from a stop: raw mode again, the child on a clean top row (the shell's lines go up
    /// into scrollback), a resize either way so a child that repaints on SIGWINCH repaints, then
    /// the child continued (it is in a session of its own, so the shell's SIGCONT never reached it).
    fn resumed(
        &mut self,
        out: &mut impl Write,
        master: &dyn portable_pty::MasterPty,
    ) -> Result<()> {
        let (cols, rows) = size();
        let position = crossterm::cursor::position();
        trace(&format!("resumed: size {cols}x{rows}, cursor {position:?}"));
        let (_, cursor_row) = position.unwrap_or((0, rows.saturating_sub(1)));
        out.write_all(&clean_top(rows, cursor_row))?;
        self.set_size(cols, rows, out)?;
        master.resize(self.pty_size(self.child_rows()))?;
        if self.child_rows() > 2 {
            master.resize(self.pty_size(self.child_rows() - 1))?;
            master.resize(self.pty_size(self.child_rows()))?;
        }
        if self.child_pid != 0 {
            let continued = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(i32::try_from(self.child_pid).unwrap_or(-1)),
                nix::sys::signal::Signal::SIGCONT,
            );
            trace(&format!("continued the child: {continued:?}"));
        }
        self.dirty = true;
        Ok(())
    }

    fn tick(&mut self) {
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() >= NOTICE_FOR)
        {
            self.notice = None;
            self.dirty = true;
        }
    }

    fn bar_now(&self) -> Bar {
        let notice = self
            .notice
            .as_ref()
            .filter(|(_, at)| at.elapsed() < NOTICE_FOR)
            .map(|(text, _)| text.as_str());
        Bar {
            segments: self.live.segments(&self.seed.profile, notice, live::now()),
        }
    }

    fn live_changed(&mut self, live: Live, out: &mut impl Write) -> Result<()> {
        self.live = live;
        self.dirty = true;
        if self.menu.is_some() {
            self.draw_menu(out)?;
        }
        Ok(())
    }

    fn noticed(&mut self, text: String) {
        trace(&format!("notice: {text}"));
        self.notice = Some((text, Instant::now()));
        self.dirty = true;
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
        self.menu = Some(Menu::new(
            self.shadow.screen().alternate_screen(),
            self.consented(),
        ));
        self.draw_menu(out)
    }

    /// Routing may be turned on from the menu when it was on before: this session
    /// started routed, or routing is on now.
    fn consented(&self) -> bool {
        self.seed.routed || self.live.routing
    }

    fn draw_menu(&self, out: &mut impl Write) -> Result<()> {
        let Some(menu) = &self.menu else {
            return Ok(());
        };
        if !menu.repaint {
            out.write_all(b"\x1b[?1049h")?;
        }
        out.write_all(menu.draw(&self.live, &self.seed.profile).as_bytes())?;
        out.flush()?;
        Ok(())
    }

    fn menu_input(
        &mut self,
        bytes: &[u8],
        out: &mut impl Write,
        writer: &mut impl Write,
    ) -> Result<()> {
        for (at, &byte) in bytes.iter().enumerate() {
            let picked = self
                .menu
                .as_mut()
                .map_or(Picked::Nothing, |menu| menu.key(byte, &self.live));
            match picked {
                Picked::Nothing => {}
                Picked::Redraw => self.draw_menu(out)?,
                Picked::Close => {
                    self.close_menu(out)?;
                    let rest = bytes.get(at + 1..).unwrap_or_default();
                    if !rest.is_empty() {
                        writer.write_all(rest)?;
                        writer.flush()?;
                    }
                    return Ok(());
                }
                Picked::Say(text) => {
                    self.close_menu(out)?;
                    self.noticed(text);
                    return Ok(());
                }
                Picked::Run(action) => {
                    self.close_menu(out)?;
                    self.run(action);
                    return Ok(());
                }
            }
            if picked == Picked::Redraw {
                self.draw_menu(out)?;
            }
        }
        Ok(())
    }

    /// The action on its own thread; its result reaches the bar as a notice.
    fn run(&self, action: Action) {
        let tx = self.tx.clone();
        action.run_off_thread(self.home.clone(), move |text| {
            let _ = tx.send(Event::Notice(text));
        });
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

/// The child's exit, stop and continuation, as `waitpid` reports them (the
/// pseudo-terminal's own `wait` does not look at stops).
#[cfg(unix)]
fn spawn_waiter(child: Box<dyn portable_pty::Child + Send + Sync>, tx: Sender<Event>) {
    use nix::sys::wait::WaitPidFlag;
    thread::spawn(move || {
        let pid = nix::unistd::Pid::from_raw(
            i32::try_from(child.process_id().unwrap_or(0)).unwrap_or(-1),
        );
        loop {
            match nix::sys::wait::waitpid(pid, Some(WaitPidFlag::WUNTRACED)) {
                Ok(nix::sys::wait::WaitStatus::Exited(_, code)) => {
                    drop(child);
                    let _ = tx.send(Event::Exit(u32::try_from(code).unwrap_or(1)));
                    return;
                }
                Ok(nix::sys::wait::WaitStatus::Signaled(_, signal, _)) => {
                    // As the shell reports it: 128 plus the signal.
                    #[allow(clippy::cast_possible_wrap)]
                    let code = 128i32.saturating_add(signal as i32);
                    let _ = tx.send(Event::Exit(u32::try_from(code).unwrap_or(1)));
                    return;
                }
                Ok(nix::sys::wait::WaitStatus::Stopped(_, _)) => {
                    let _ = tx.send(Event::Stopped);
                }
                Ok(_) | Err(nix::errno::Errno::EINTR) => {}
                Err(_) => {
                    let _ = tx.send(Event::Exit(1));
                    return;
                }
            }
        }
    });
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

/// Without `waitpid`'s view of stops: the child's exit as the pseudo-terminal reports it.
#[cfg(not(unix))]
fn spawn_waiter(mut child: Box<dyn portable_pty::Child + Send + Sync>, tx: Sender<Event>) {
    thread::spawn(move || {
        let code = child
            .wait()
            .ok()
            .and_then(|status| status.exit_code())
            .and_then(|code| u32::try_from(code).ok())
            .unwrap_or(1);
        let _ = tx.send(Event::Exit(code));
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
