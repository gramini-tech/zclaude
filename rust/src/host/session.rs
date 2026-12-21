//! The host: the child in a pseudo-terminal one row shorter than the real one,
//! its output passed straight through (filter.rs), a shadow screen following
//! it, the bar on the bottom row showing the machine as the daemon sees it
//! (live.rs), and a menu on the menu key (menu.rs).
//!
//! Every write to the real terminal happens on this loop's thread, so the
//! child's bytes and the bar's never interleave mid-sequence.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};

use crate::host::bar::Bar;
use crate::host::filter::Filter;
use crate::host::keys::{self, Key};
use crate::host::live::{self, Live};
use crate::host::menu::{Menu, Picked};
use crate::host::{Seed, actions::Action};
use crate::launch::envs::Vars;
use crate::model::paths::Home;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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
    /// The suspend key was pressed, or the child stopped itself: the host stops with it.
    Stopped,
    /// What the terminal answered to a question of the host's (a cursor-position query).
    Reply(Vec<u8>),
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
            loop {
                let read = match reader.read(&mut buffer) {
                    Ok(read) => read,
                    // The host stopping and continuing interrupts the read: it goes on.
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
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
    trace(&format!(
        "start: size {cols}x{rows}, cursor {position:?}, pid {pid}"
    ));
    // A terminal that does not answer: take the cursor to be on the last row, so the whole screen
    // goes up into scrollback (a few blank lines at worst) rather than under the child's output.
    let (_, cursor_row) = position.unwrap_or((0, rows.saturating_sub(1)));
    let mut out = std::io::stdout().lock();
    out.write_all(&clean_top(rows, cursor_row))?;
    let asking = Arc::new(AtomicBool::new(false));
    spawn_input(tx.clone(), Arc::clone(&asking));
    spawn_ticks(tx.clone());
    spawn_resizes(tx.clone());
    live::follow(launch.home.clone(), tx.clone());

    let self_stops = Arc::new(AtomicUsize::new(0));
    spawn_waiter(child, tx.clone(), Arc::clone(&self_stops));
    let mut host = Host::new(launch.seed, launch.home, tx, cols, rows, pid);
    host.self_stops = Arc::clone(&self_stops);
    host.asking = Arc::clone(&asking);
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
        // A tail that may be the start of a key is held for a moment, in case the rest of the
        // key is in the next read; then it goes to the child as it is.
        let wait = host
            .held_for()
            .map_or(QUIET, |for_how_long| for_how_long.min(QUIET));
        let event = if let Some(event) = host.deferred.pop_front() {
            Some(event)
        } else if host.dirty || host.holding() {
            match rx.recv_timeout(wait.max(Duration::from_millis(1))) {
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
            host.release_held(writer)?;
            host.flush_bar(out)?;
            continue;
        };
        match event {
            Event::Output(bytes) => host.output(&bytes, out)?,
            Event::OutputDone => output_done = true,
            Event::Input(bytes) => host.input(&bytes, out, writer)?,
            Event::Resize => host.resized(out, master)?,
            Event::Tick => host.tick(),
            Event::Reply(bytes) => host.answer.extend_from_slice(&bytes),
            Event::Live(live) => host.live_changed(live, out)?,
            Event::Notice(text) => host.noticed(text),
            Event::Stopped => {
                // The suspend key (or a stop of the child's own): the terminal goes back to the
                // shell and this process stops with the child, so the shell's job control sees
                // one suspended job; when the shell brings it back (`fg`), the child comes too.
                trace("stopped");
                host.stopped(out)?;
                out.flush()?;
                raw.take();
                trace(&format!("continued: {}", stop_self()));
                *raw = Some(RawMode::enter()?);
                host.resumed(out, master, rx)?;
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
    /// The child's pid, for the stop and the SIGCONT after it (0: unknown).
    child_pid: u32,
    /// Stops the host asked for itself (its own SIGSTOP of the child): the waiter's report
    /// of one is not a stop of the child's own.
    self_stops: Arc<AtomicUsize>,
    /// Set while the host asks the terminal where the cursor is: the reader thread then
    /// brings it what the terminal answers, instead of passing it on as typing.
    asking: Arc<AtomicBool>,
    /// The terminal's answer to that question, as it comes.
    answer: Vec<u8>,
    /// What came in while the question was open: handled once it is closed.
    deferred: VecDeque<Event>,
    /// Input whose tail may be the start of a key the host keeps, held from the child.
    held_input: Vec<u8>,
    held_until: Option<Instant>,
    /// The last action's result, and when it came: it shows for a moment.
    notice: Option<(String, Instant)>,
    /// When the child last wrote: the bar waits for a quiet moment.
    last_output: Instant,
}

/// How long the child's output must pause before the bar is drawn in between.
const QUIET: Duration = Duration::from_millis(25);
/// How long the host waits for the terminal to say where the cursor is.
const ANSWER: Duration = Duration::from_millis(500);
/// How long an escape on its own is held from the child for the rest of a key.
const HOLD_SEQ: Duration = Duration::from_secs(1);
/// How long a tail that may start a key is held from the child for the rest of the key.
const HOLD: Duration = Duration::from_millis(20);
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
            self_stops: Arc::default(),
            asking: Arc::default(),
            answer: Vec::new(),
            deferred: VecDeque::new(),
            held_input: Vec::new(),
            held_until: None,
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

    /// What the person typed. Keys the host keeps (menu, suspend) are taken out wherever they
    /// fall, even right after each other in one read or split across two; the rest goes to
    /// the child. Nothing reaches the child from another path.
    fn input(&mut self, bytes: &[u8], out: &mut impl Write, writer: &mut impl Write) -> Result<()> {
        let mut data = std::mem::take(&mut self.held_input);
        self.held_until = None;
        data.extend_from_slice(bytes);
        loop {
            let found = keys::find(&data);
            if self.menu.is_some() && found.is_none() {
                let left = self.menu_input(&data, out)?;
                data.drain(..data.len() - left);
                if data.is_empty() {
                    return Ok(());
                }
                continue;
            }
            let Some(found) = found else {
                let tail = keys::partial(&data);
                let (to_child, held) = data.split_at(data.len() - tail);
                writer.write_all(to_child)?;
                writer.flush()?;
                if !held.is_empty() {
                    // An escape on its own may be followed by the rest of a sequence in the next
                    // read; a sequence already started (`ESC [ ...` without its last letter) is
                    // never something a person typed, so it can wait longer for that letter.
                    self.held_input = held.to_vec();
                    let started = held.first() == Some(&0x1b) && held.get(1) == Some(&b'[');
                    self.held_until = Some(Instant::now() + if started { HOLD_SEQ } else { HOLD });
                }
                return Ok(());
            };
            // What comes before the key: the child's, or the open menu's.
            let before = data.get(..found.at).unwrap_or_default().to_vec();
            data.drain(..found.at + found.len);
            if self.menu.is_some() {
                let left = self.menu_input(&before, out)?;
                if left > 0 {
                    // The menu closed on a key in front: the rest is typed into the child.
                    let mut rest = before
                        .get(before.len() - left..)
                        .unwrap_or_default()
                        .to_vec();
                    rest.extend_from_slice(&data);
                    data = rest;
                    continue;
                }
            } else {
                writer.write_all(&before)?;
                writer.flush()?;
            }
            if found.release {
                // The child never saw this key's press, so it does not see its release.
            } else {
                match found.key {
                    Key::Menu => {
                        if self.menu.is_some() {
                            self.close_menu(out)?;
                        } else {
                            self.open_menu(out)?;
                        }
                    }
                    Key::Suspend => {
                        if self.menu.is_some() {
                            self.close_menu(out)?;
                        }
                        self.suspend();
                    }
                }
            }
            if data.is_empty() {
                return Ok(());
            }
        }
    }

    /// The suspend key: the child stops first (it is in a session of its own, so the shell's
    /// job control would never reach it), then the loop stops this process.
    fn suspend(&mut self) {
        if !cfg!(unix) {
            // Windows has no job control: the key does nothing there.
            return;
        }
        trace("suspend key");
        self.stop_child();
        let _ = self.tx.send(Event::Stopped);
    }

    fn stop_child(&mut self) {
        if self.child_pid != 0 {
            self.self_stops.fetch_add(1, Ordering::SeqCst);
            trace(&format!(
                "child stopped by the host: {}",
                signal_child(self.child_pid, ChildSignal::Stop)
            ));
        }
    }

    /// The terminal for the shell again: the bar row cleared, the region whole, the alternate
    /// screen left if the child was on it (the terminal keeps it for when the child returns).
    fn stopped(&mut self, out: &mut impl Write) -> Result<()> {
        out.write_all(bar_off(self.rows).as_bytes())?;
        if self.shadow.screen().alternate_screen() {
            out.write_all(b"\x1b[?1049l")?;
        }
        Ok(())
    }

    /// Whether input is held back from the child, and for how much longer.
    fn holding(&self) -> bool {
        !self.held_input.is_empty()
    }

    fn held_for(&self) -> Option<Duration> {
        self.held_until
            .map(|until| until.saturating_duration_since(Instant::now()))
    }

    /// Where the shell left the cursor (0-based row), asking the terminal: the one reader of
    /// the keyboard brings the answer while the question is open, and anything typed meanwhile
    /// is kept for after. A terminal that does not answer within the moment is taken to have
    /// left the cursor on the last row.
    fn cursor_row(&mut self, rx: &Receiver<Event>) -> Option<u16> {
        self.answer.clear();
        self.asking.store(true, Ordering::SeqCst);
        let asked = (|| -> Result<()> {
            let mut out = std::io::stdout().lock();
            out.write_all(b"\x1b[6n")?;
            out.flush()?;
            Ok(())
        })();
        let deadline = Instant::now() + ANSWER;
        while asked.is_ok() && !self.answer.contains(&b'R') {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Event::Reply(bytes)) => self.answer.extend_from_slice(&bytes),
                Ok(event) => self.deferred.push_back(event),
                Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                    break;
                }
            }
        }
        self.asking.store(false, Ordering::SeqCst);
        // The row of `CSI row ; col R`, with anything that came after it kept as typing.
        let row = self
            .answer
            .windows(2)
            .position(|w| w == b"\x1b[")
            .and_then(|at| {
                let end = at + self.answer.get(at..)?.iter().position(|b| *b == b'R')? + 1;
                let text = std::str::from_utf8(self.answer.get(at + 2..end - 1)?).ok()?;
                let rest = self.answer.get(end..)?.to_vec();
                if !rest.is_empty() {
                    self.deferred.push_back(Event::Input(rest));
                }
                text.split(';')
                    .next()?
                    .parse::<u16>()
                    .ok()
                    .map(|row| row.saturating_sub(1))
            });
        self.answer.clear();
        row
    }

    /// The moment passed and nothing completed the held tail: it is the child's after all.
    fn release_held(&mut self, writer: &mut impl Write) -> Result<()> {
        if !self.holding() || self.held_until.is_some_and(|until| Instant::now() < until) {
            return Ok(());
        }
        let held = std::mem::take(&mut self.held_input);
        self.held_until = None;
        writer.write_all(&held)?;
        writer.flush()?;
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

    /// Back from a stop (`fg`): raw mode is on again (the loop did that); the child's screen
    /// as it left it, or a clean top row for one that was on the main screen; the child's
    /// terminal at the size the terminal has now, then the child continued and asked to
    /// repaint (a SIGWINCH of its own: the shell's SIGCONT went to this process alone, the
    /// child being in a session of its own).
    fn resumed(
        &mut self,
        out: &mut impl Write,
        master: &dyn portable_pty::MasterPty,
        rx: &Receiver<Event>,
    ) -> Result<()> {
        let (cols, rows) = size();
        let alt = self.shadow.screen().alternate_screen();
        let position = self.cursor_row(rx);
        trace(&format!(
            "resumed: size {cols}x{rows}, cursor {position:?}, alternate screen {alt}"
        ));
        self.set_size(cols, rows, out)?;
        if alt {
            // The screen the terminal kept, painted again as the child last drew it.
            out.write_all(b"\x1b[?1049h")?;
            out.write_all(self.shadow.screen().contents_formatted().as_bytes())?;
            out.write_all(&self.filter.region())?;
            out.write_all(&cursor_back(self.shadow.screen()))?;
        } else {
            // The shell's lines go up into scrollback; the child's screen starts at the top.
            out.write_all(&clean_top(rows, position.unwrap_or(rows.saturating_sub(1))))?;
        }
        master.resize(self.pty_size(self.child_rows()))?;
        if self.child_pid != 0 {
            let continued = signal_child(self.child_pid, ChildSignal::Continue);
            let repainted = signal_child(self.child_pid, ChildSignal::Repaint);
            trace(&format!(
                "continued the child: {continued}, asked it to repaint: {repainted}"
            ));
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

    /// Keys pressed while the menu is open. Returns the bytes left when the menu closed
    /// on one of them: they were typed after that key, and the caller routes them again.
    fn menu_input(&mut self, bytes: &[u8], out: &mut impl Write) -> Result<usize> {
        for (at, &byte) in bytes.iter().enumerate() {
            let picked = self
                .menu
                .as_mut()
                .map_or(Picked::Nothing, |menu| menu.key(byte, &self.live));
            let closed = match picked {
                Picked::Nothing => None,
                Picked::Redraw => {
                    self.draw_menu(out)?;
                    None
                }
                Picked::Close => Some(false),
                Picked::Say(text) => {
                    self.close_menu(out)?;
                    self.noticed(text);
                    Some(true)
                }
                Picked::Run(action) => {
                    self.close_menu(out)?;
                    self.run(action);
                    Some(true)
                }
            };
            if let Some(closed) = closed {
                if !closed {
                    self.close_menu(out)?;
                }
                return Ok(bytes.len() - at - 1);
            }
        }
        Ok(0)
    }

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

/// The job-control signals the host sends its child (unix only; Windows has no job control).
#[derive(Clone, Copy)]
enum ChildSignal {
    Stop,
    Continue,
    Repaint,
}

/// Send the child one of them; what came of it, for the trace.
#[cfg(unix)]
fn signal_child(pid: u32, signal: ChildSignal) -> String {
    use nix::sys::signal::{Signal, kill};
    let number = match signal {
        ChildSignal::Stop => Signal::SIGSTOP,
        ChildSignal::Continue => Signal::SIGCONT,
        ChildSignal::Repaint => Signal::SIGWINCH,
    };
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap_or(-1));
    format!("{:?}", kill(pid, number))
}

#[cfg(not(unix))]
fn signal_child(_pid: u32, _signal: ChildSignal) -> String {
    "no job control here".to_owned()
}

/// This process stops until the shell brings it back (`fg`); what came of it, for the trace.
#[cfg(unix)]
fn stop_self() -> String {
    format!(
        "{:?}",
        nix::sys::signal::raise(nix::sys::signal::Signal::SIGTSTP)
    )
}

#[cfg(not(unix))]
fn stop_self() -> String {
    "no job control here".to_owned()
}

/// The child's exit, stop and continuation, as `waitpid` reports them (the
/// pseudo-terminal's own `wait` does not look at stops).
#[cfg(unix)]
fn spawn_waiter(
    child: Box<dyn portable_pty::Child + Send + Sync>,
    tx: Sender<Event>,
    self_stops: Arc<AtomicUsize>,
) {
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
                    // The host counts a stop before it sends its SIGSTOP, so the count is there
                    // when the kernel reports that stop; a report with no count behind it is a
                    // stop the child came to by itself, which the host follows.
                    if self_stops.load(Ordering::SeqCst) == 0 {
                        let _ = tx.send(Event::Stopped);
                    } else {
                        self_stops.fetch_sub(1, Ordering::SeqCst);
                    }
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

fn spawn_input(tx: Sender<Event>, asking: Arc<AtomicBool>) {
    thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buffer = [0u8; 4096];
        loop {
            // The host stopping and continuing interrupts the read: it goes on.
            let read = match stdin.read(&mut buffer) {
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let bytes = buffer.get(..read).unwrap_or_default().to_vec();
            let event = if asking.load(Ordering::SeqCst) {
                Event::Reply(bytes)
            } else {
                Event::Input(bytes)
            };
            if read == 0 || tx.send(event).is_err() {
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
fn spawn_waiter(
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    tx: Sender<Event>,
    _self_stops: Arc<AtomicUsize>,
) {
    thread::spawn(move || {
        let code = child.wait().ok().map_or(1, |status| status.exit_code());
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
