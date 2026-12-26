//! The host: the child in a pseudo-terminal one row shorter than the real one,
//! its output passed straight through (filter.rs), a shadow screen following
//! it, the bar on the bottom row showing the machine as the daemon sees it
//! (live.rs, bar.rs), and the launch picker's select as a menu on the menu
//! key (menu.rs).
//!
//! Every write to the real terminal happens on this loop's thread, so the
//! child's bytes and the bar's never interleave mid-sequence.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::harness::Place;
use crate::harness::seat::{Dialog, Hands, Input};
use crate::host::bar::Bar;
use crate::host::filter::Filter;
use crate::host::keys::{self, Key, Piece};
use crate::host::live::{self, Live};
use crate::host::menu::{Menu, Picked};
use crate::host::{Seed, actions::Action};
use crate::launch::envs::Vars;
use crate::model::paths::Home;
use crate::ui::terminal::{self, Colour, RawMode};
use crate::ui::theme::Theme;

/// How many events wait for the loop. The pty reader blocks when they are all output the
/// terminal has not caught up with, so a child is slowed instead of buffered without limit,
/// and a key typed during a flood waits behind at most this many chunks.
const QUEUE: usize = 256;

/// The channel's sending end, as every thread of the host holds it.
pub(crate) type Tx = SyncSender<Event>;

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
    /// The child stopped itself: the host stops with it.
    #[cfg(unix)]
    Stopped,
    /// What the terminal answered to a question of the host's (a cursor-position query).
    Reply(Vec<u8>),
    /// SIGTERM, SIGINT or SIGHUP reached the host: the child gets it too.
    #[cfg(unix)]
    Signal(i32),
    Exit(u32),
    /// Somebody elsewhere asks what the child's input box holds.
    Look(SyncSender<Input>),
    /// Words from elsewhere for the box, and whether they could be typed.
    Type(String, SyncSender<bool>),
    /// Keys from elsewhere.
    Press(&'static [u8]),
    /// Keys from elsewhere for the question that stands there, and whether it still did.
    Settle(Dialog, &'static [u8], SyncSender<bool>),
}

/// The keyboard as somebody elsewhere has it: what they say is typed only into an empty box.
pub(crate) struct Typist(Tx);

/// How long the loop may take to answer.
const ANSWERS: Duration = Duration::from_secs(2);

impl Typist {
    fn ask<T>(&self, event: impl FnOnce(SyncSender<T>) -> Event) -> Option<T> {
        let (tell, told) = mpsc::sync_channel(1);
        self.0.send(event(tell)).ok()?;
        told.recv_timeout(ANSWERS).ok()
    }
}

impl Hands for Typist {
    fn place(&self) -> Place {
        Place::Terminal
    }

    fn input(&self) -> Input {
        self.ask(Event::Look).unwrap_or(Input::Away)
    }

    fn tell(&self, words: &str) -> bool {
        self.ask(|tell| Event::Type(words.to_owned(), tell)) == Some(true)
    }

    fn press(&self, keys: &'static [u8]) {
        let _ = self.0.send(Event::Press(keys));
    }

    fn settle(&self, on: &Dialog, keys: &'static [u8]) -> bool {
        self.ask(|tell| Event::Settle(on.clone(), keys, tell)) == Some(true)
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

/// A size vt100 accepts: never zero (the terminal's own size never is, see `terminal::size`).
fn nonzero(value: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(value).unwrap_or(std::num::NonZeroU16::MIN)
}

/// A line to the file named by `CDECK_HOST_LOG`, when set: what the host saw of the terminal.
fn trace(line: &str) {
    if let Some(path) = std::env::var_os("CDECK_HOST_LOG")
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    {
        let _ = writeln!(file, "{line}");
    }
}

/// The terminal's size as (columns, rows).
fn size() -> (u16, u16) {
    terminal::size()
}

/// The terminal as the child left it, undone from what the shadow saw it set: the alternate
/// screen, a hidden cursor, bracketed paste, mouse reporting; and when the child was killed
/// (so it could not undo what the shadow does not track), focus reports and the kitty
/// keyboard flags too. Harmless for what the child had already undone.
fn terminal_reset(screen: &vt100::Screen, killed: bool) -> Vec<u8> {
    let mut out = String::new();
    if screen.alternate_screen() {
        out.push_str("\x1b[?1049l");
    }
    if screen.hide_cursor() {
        out.push_str("\x1b[?25h");
    }
    if screen.bracketed_paste() {
        out.push_str("\x1b[?2004l");
    }
    if screen.mouse_protocol_mode() != vt100::MouseProtocolMode::None {
        out.push_str("\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l");
    }
    if killed {
        out.push_str("\x1b[?1004l\x1b[<u\x1b[?25h");
    }
    out.into_bytes()
}

/// The terminal without its bar: the full screen as the region, the bar row cleared.
fn bar_off(rows: u16) -> String {
    format!("\x1b[r\x1b[{rows};1H\x1b[0m\x1b[2K")
}

/// Everything the host starts the child with, as the launcher worked it out.
pub(crate) struct Launch<'a> {
    pub command: &'a [String],
    /// The child's environment, exactly.
    pub env: &'a Vars,
    pub seed: Seed,
    /// The home whose daemon the bar reads.
    pub home: Home,
    /// Reads the child's input box off its screen.
    pub input: ReadInput,
}

pub(crate) type ReadInput = fn(&vt100::Screen) -> Input;

/// How long the host waits for the terminal to say where the cursor is.
const ANSWER: Duration = Duration::from_millis(500);
/// How long after an unanswered question a late cursor report is still the host's, not typing.
const LATE: Duration = Duration::from_secs(5);
/// How long the child has to leave after it is sent the host's signal, before it is killed.
#[cfg(any(unix, test))]
const LEAVE: Duration = Duration::from_secs(2);

/// A cursor-position report, `ESC [ row ; col R`: (0-based row, where it starts, where it ends).
fn parse_report(bytes: &[u8]) -> Option<(u16, usize, usize)> {
    (0..bytes.len()).find_map(|start| {
        let rest = bytes.get(start..)?.strip_prefix(b"\x1b[")?;
        let semicolon = rest.iter().position(|b| *b == b';')?;
        let r = rest.iter().position(|b| *b == b'R')?;
        let (row, col) = (rest.get(..semicolon)?, rest.get(semicolon + 1..r)?);
        let digits = |part: &[u8]| !part.is_empty() && part.iter().all(u8::is_ascii_digit);
        if semicolon >= r || !digits(row) || !digits(col) {
            return None;
        }
        let row: u16 = std::str::from_utf8(row).ok()?.parse().ok()?;
        Some((row.saturating_sub(1), start, start + 2 + r + 1))
    })
}

/// Where the cursor is (0-based row): ask the terminal, with the one reader of the keyboard
/// bringing the answer as `Reply` events while `asking` is set. Typing that arrives before
/// or after the report is kept for the loop; events of other kinds wait in `deferred`. The
/// report is accepted only as `ESC [ digits ; digits R`, so a typed capital R is typing.
/// `None` when the terminal does not answer in time (a report that comes later is then
/// dropped when it arrives, see `late`).
fn ask_cursor(
    out: &mut impl Write,
    asking: &AtomicBool,
    rx: &Receiver<Event>,
    deferred: &mut VecDeque<Event>,
    late: &mut Option<Instant>,
) -> Option<u16> {
    asking.store(true, Ordering::SeqCst);
    let sent = out.write_all(b"\x1b[6n").and_then(|()| out.flush());
    let mut answer = Vec::new();
    let deadline = Instant::now() + ANSWER;
    let mut row = None;
    while sent.is_ok() && row.is_none() {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::Reply(bytes)) => {
                answer.extend_from_slice(&bytes);
                if let Some((found, start, end)) = parse_report(&answer) {
                    let before = answer.get(..start).unwrap_or_default().to_vec();
                    let after = answer.get(end..).unwrap_or_default().to_vec();
                    answer.clear();
                    for typed in [before, after] {
                        if !typed.is_empty() {
                            deferred.push_back(Event::Input(typed));
                        }
                    }
                    row = Some(found);
                }
            }
            Ok(event) => deferred.push_back(event),
            Err(_) => break,
        }
    }
    asking.store(false, Ordering::SeqCst);
    if !answer.is_empty() {
        deferred.push_back(Event::Input(answer));
    }
    if row.is_none() {
        *late = Some(Instant::now() + LATE);
    }
    row
}

/// What `start` brings back: the child, its pseudo-terminal, and what the question about the
/// cursor left behind.
struct Started {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    position: Option<u16>,
    deferred: VecDeque<Event>,
    late: Option<Instant>,
}

/// Ask where the cursor is, open the pseudo-terminal and start the child on it.
fn start(launch: &Launch<'_>, rx: &Receiver<Event>, asking: &AtomicBool) -> Result<Started> {
    let mut deferred = VecDeque::new();
    let mut late = None;
    let position = ask_cursor(
        &mut std::io::stdout().lock(),
        asking,
        rx,
        &mut deferred,
        &mut late,
    );
    let (cols, rows) = size();
    let pty = native_pty_system()
        .openpty(PtySize {
            rows: rows.saturating_sub(1).max(1),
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
    let child = pty
        .slave
        .spawn_command(builder)
        .with_context(|| format!("starting {program}"))?;
    drop(pty.slave);
    Ok(Started {
        child,
        master: pty.master,
        position,
        deferred,
        late,
    })
}

/// Run the command under the host for a session on `seed`'s profile; returns its
/// exit code. `on_spawn` gets the child's pid once it runs (the session record), and the keyboard.
///
/// # Errors
/// When the pseudo-terminal or the child cannot be started, or the terminal cannot be written.
pub fn run(launch: Launch<'_>, on_spawn: impl FnOnce(u32, Typist)) -> Result<i32> {
    // Raw mode, and the keyboard's one reader, before anything asks the terminal a question
    // (its answer arrives on stdin) and before the child exists: a failure up to the spawn
    // leaves nothing running, nothing reading the keyboard, and the launcher starts the
    // program as it always did.
    let mut raw = Some(RawMode::enter().context("raw mode")?);
    let (tx, rx) = mpsc::sync_channel(QUEUE);
    spawn_resizes(&tx);
    let asking = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let input = spawn_input(tx.clone(), Arc::clone(&asking), Arc::clone(&stop));
    let started = match start(&launch, &rx, &asking) {
        Ok(started) => started,
        Err(error) => {
            stop.store(true, Ordering::SeqCst);
            let _ = input.join();
            return Err(error);
        }
    };
    let Started {
        child,
        master,
        position,
        deferred,
        late,
    } = started;
    let (cols, rows) = size();
    let reader = master.try_clone_reader()?;
    let mut writer = master.take_writer()?;
    spawn_output(reader, &tx);
    let pid = child.process_id().unwrap_or(0);
    on_spawn(pid, Typist(tx.clone()));
    trace(&format!(
        "start: size {cols}x{rows}, cursor {position:?}, pid {pid}"
    ));
    // A terminal that does not answer: take the cursor to be on the last row, so the whole screen
    // goes up into scrollback (a few blank lines at worst) rather than under the child's output.
    let mut out = std::io::stdout().lock();
    out.write_all(&clean_top(rows, position.unwrap_or(rows.saturating_sub(1))))?;
    spawn_ticks(&tx);
    spawn_signals(&tx);
    live::follow(launch.home.clone(), tx.clone());

    let self_stops = Arc::new(AtomicUsize::new(0));
    spawn_waiter(child, tx.clone(), Arc::clone(&self_stops));
    let mut host = Host::new(launch.seed, launch.home, tx, (cols, rows), pid);
    host.colour = Colour::for_terminal(&crate::model::env::Env::process(), true);
    host.self_stops = self_stops;
    host.asking = asking;
    host.deferred = deferred;
    host.late = late;
    host.read_input = launch.input;
    out.write_all(&host.filter.region())?;
    host.dirty = true;
    host.flush_bar(&mut out)?;

    let code = loop_events(
        &rx,
        &mut host,
        &mut out,
        &mut writer,
        master.as_ref(),
        &mut raw,
    )?;
    // The keyboard goes back to whoever has it next: the reader leaves within its wait (the
    // loop's end of the channel is closed first, so a reader blocked on a full queue leaves too).
    stop.store(true, Ordering::SeqCst);
    drop(rx);
    let _ = input.join();
    // Back as it was: the terminal as the child left it undone, the full screen as the region,
    // the bar row cleared, the cursor below the output.
    out.write_all(&terminal_reset(host.shadow.screen(), code > 128))?;
    out.write_all(bar_off(host.rows).as_bytes())?;
    out.flush()?;
    Ok(code)
}

fn loop_events(
    rx: &Receiver<Event>,
    host: &mut Host,
    out: &mut impl Write,
    writer: &mut impl Write,
    master: &dyn MasterPty,
    raw: &mut Option<RawMode>,
) -> Result<i32> {
    let mut exit = None;
    let mut output_done = false;
    loop {
        let event = match host.next(rx) {
            Next::Event(event) => Some(event),
            Next::Quiet => None,
            Next::Gone => break,
        };
        if let Some(event) = event {
            match event {
                Event::Output(bytes) => host.output(&bytes, out)?,
                Event::OutputDone => output_done = true,
                Event::Input(bytes) => host.input(&bytes, out, writer)?,
                Event::Resize => host.resized(out, master)?,
                Event::Tick => host.tick(),
                Event::Reply(bytes) => {
                    // An answer nobody is waiting for any more: typing, as far as it goes.
                    host.input(&bytes, out, writer)?;
                }
                Event::Live(live) => host.live_changed(live, out)?,
                Event::Notice(text) => host.noticed(text),
                // A stop the child came to by itself: the host follows it (no stop of its own).
                #[cfg(unix)]
                Event::Stopped if host.stop == Stop::No => host.stop = Stop::Wanted,
                #[cfg(unix)]
                Event::Stopped => {}
                #[cfg(unix)]
                Event::Signal(number) => host.terminate(number),
                Event::Exit(code) => exit = Some(code),
                Event::Look(tell) => {
                    let _ = tell.send(host.box_now());
                }
                Event::Type(words, tell) => {
                    let _ = tell.send(host.type_in(&words, writer));
                }
                Event::Settle(on, keys, tell) => {
                    let _ = tell.send(host.settle(on, keys, writer));
                }
                Event::Press(keys) => {
                    host.for_child.extend_from_slice(keys);
                    host.flush_child(writer);
                }
            }
        }
        // After every event, whatever it was: a held key's moment may have passed even while
        // output keeps arriving, and a child that has not left when told is killed.
        host.release_held(out, writer)?;
        host.send_typed(out, writer)?;
        if let Some(code) = host.overdue() {
            exit = Some(code);
            output_done = true;
        }
        if host.stop == Stop::Wanted {
            host.stop = Stop::Stopped;
            // The suspend key (or a stop of the child's own): the terminal goes back to the
            // shell and this process stops with the child, so the shell's job control sees
            // one suspended job; when the shell brings it back (`fg`), the child comes too.
            trace("stopped");
            host.stopped(out)?;
            out.flush()?;
            raw.take();
            trace(&format!("continued: {}", stop_self()));
            *raw = Some(RawMode::enter().context("raw mode")?);
            host.resumed(out, master, rx)?;
        }
        if exit.is_some() && output_done {
            break;
        }
        host.flush_bar(out)?;
    }
    // What was held back for a key that never completed is the child's after all; a menu
    // still open is closed, which shows what the child said meanwhile and leaves its screen.
    host.release_all(out, writer)?;
    if host.menu.is_some() {
        host.close_menu(out)?;
    }
    Ok(exit.map_or(1, |code| i32::try_from(code).unwrap_or(1)))
}

/// Where the host is in a stop of the whole session (the suspend key, or the child's own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// Not stopping.
    No,
    /// A stop has been asked for and the loop has not done it yet; a second suspend key
    /// before it is undone is not a second stop.
    Wanted,
    /// The loop is stopped, the shell has the terminal.
    Stopped,
}

/// What the loop got from waiting.
enum Next {
    Event(Event),
    /// Nothing came in time: a held key's moment, or the bar's.
    Quiet,
    /// Every sender is gone.
    Gone,
}

struct Host {
    cols: u16,
    rows: u16,
    filter: Filter,
    shadow: vt100::Parser,
    bar: Bar,
    colour: Colour,
    dirty: bool,
    menu: Option<Menu>,
    /// The child's output held while the menu is open.
    held: Vec<u8>,
    /// The machine as the daemon last said it is.
    live: Live,
    seed: Seed,
    home: Home,
    tx: Tx,
    /// The child's pid, for the stop and the SIGCONT after it (0: unknown).
    child_pid: u32,
    /// Stops the host asked for itself (its own SIGSTOP of the child): the waiter's report
    /// of one is not a stop of the child's own.
    self_stops: Arc<AtomicUsize>,
    /// Set while the host asks the terminal where the cursor is: the reader thread then
    /// brings it what the terminal answers, instead of passing it on as typing.
    asking: Arc<AtomicBool>,
    /// What came in while a question was open: handled first.
    deferred: VecDeque<Event>,
    /// Until when a cursor report is the answer to a question that timed out, not typing.
    late: Option<Instant>,
    /// A bracketed paste is open: what comes is the child's and never a key.
    in_paste: bool,
    /// Input whose tail may be the start of a key the host keeps, held from the child.
    held_input: Vec<u8>,
    held_until: Option<Instant>,
    /// What the person typed for the child in this read, written once the read is sorted.
    for_child: Vec<u8>,
    /// The child is gone (a write to it failed): what is typed has nowhere to go.
    child_gone: bool,
    stop: Stop,
    /// How many stops the host asked for (a second suspend key before the first is undone is
    /// not one).
    #[cfg(test)]
    suspends: usize,
    /// A signal was passed to the child: the number, and when it is killed instead.
    terminating: Option<(i32, Instant)>,
    /// The last action's result, and when it came: it shows for a moment.
    notice: Option<(String, Instant)>,
    /// When the child last wrote: the bar waits for a quiet moment.
    last_output: Instant,
    read_input: ReadInput,
    /// Words from elsewhere were typed then and are not sent yet.
    typing: Option<Instant>,
    /// What the person typed meanwhile.
    behind: Vec<u8>,
}

/// How long words typed from elsewhere stand in the box before they are sent.
const STANDS: Duration = Duration::from_millis(200);
/// How long they may take to show there.
const SHOWS: Duration = Duration::from_secs(2);
/// How often that is looked at.
const PEEK: Duration = Duration::from_millis(30);

/// How long the child's output must pause before the bar is drawn in between.
const QUIET: Duration = Duration::from_millis(25);
/// How long an escape on its own is held from the child for the rest of a key.
const HOLD_SEQ: Duration = Duration::from_secs(1);
/// How long a tail that may start a key is held from the child for the rest of the key.
const HOLD: Duration = Duration::from_millis(20);
/// How long an action's result stays in the bar.
const NOTICE_FOR: Duration = Duration::from_secs(5);

impl Host {
    fn new(seed: Seed, home: Home, tx: Tx, (cols, rows): (u16, u16), child_pid: u32) -> Self {
        let child_rows = rows.saturating_sub(1).max(1);
        Self {
            cols,
            rows,
            filter: Filter::new(child_rows),
            shadow: vt100::Parser::new(nonzero(child_rows), nonzero(cols), 0),
            bar: Bar::default(),
            colour: Colour::Truecolor,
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
            deferred: VecDeque::new(),
            late: None,
            in_paste: false,
            held_input: Vec::new(),
            held_until: None,
            for_child: Vec::new(),
            child_gone: false,
            stop: Stop::No,
            #[cfg(test)]
            suspends: 0,
            terminating: None,
            notice: None,
            last_output: Instant::now(),
            read_input: |_| Input::Away,
            typing: None,
            behind: Vec::new(),
        }
    }

    /// What the child's input box holds, for somebody elsewhere: nothing is theirs to use while
    /// the person is in the menu or in the middle of a key.
    fn box_now(&self) -> Input {
        let is_ours = self.menu.is_none()
            && self.stop == Stop::No
            && !self.child_gone
            && !self.in_paste
            && self.held_input.is_empty()
            && self.typing.is_none();
        if is_ours {
            (self.read_input)(self.shadow.screen())
        } else {
            Input::Away
        }
    }

    /// Words from elsewhere as one paste. They are sent when they stand in the box.
    fn type_in(&mut self, words: &str, writer: &mut impl Write) -> bool {
        if self.box_now() != Input::Free {
            return false;
        }
        self.for_child.extend_from_slice(b"\x1b[200~");
        self.for_child.extend_from_slice(words.as_bytes());
        self.for_child.extend_from_slice(b"\x1b[201~");
        self.flush_child(writer);
        self.typing = Some(Instant::now());
        !self.child_gone
    }

    /// Keys for one question, looked at and pressed in one step: nothing that the person does
    /// comes in between.
    fn settle(&mut self, on: Dialog, keys: &[u8], writer: &mut impl Write) -> bool {
        if self.box_now() != Input::Asks(on) {
            return false;
        }
        self.for_child.extend_from_slice(keys);
        self.flush_child(writer);
        !self.child_gone
    }

    fn send_typed(&mut self, out: &mut impl Write, writer: &mut impl Write) -> Result<()> {
        let Some(since) = self.typing else {
            return Ok(());
        };
        let is_shown = matches!((self.read_input)(self.shadow.screen()), Input::Holds(_));
        if since.elapsed() < STANDS || (!is_shown && since.elapsed() < SHOWS) {
            return Ok(());
        }
        self.typing = None;
        self.for_child.push(b'\r');
        self.flush_child(writer);
        let behind = std::mem::take(&mut self.behind);
        self.input(&behind, out, writer)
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

    /// The next thing to do: what was deferred, else an event within the moment the host
    /// has to wait (the bar's, a held key's, a signalled child's deadline), else a quiet turn.
    fn next(&mut self, rx: &Receiver<Event>) -> Next {
        if let Some(event) = self.deferred.pop_front() {
            return Next::Event(event);
        }
        match self.wait_for() {
            Some(wait) => match rx.recv_timeout(wait.max(Duration::from_millis(1))) {
                Ok(event) => Next::Event(event),
                Err(mpsc::RecvTimeoutError::Timeout) => Next::Quiet,
                Err(mpsc::RecvTimeoutError::Disconnected) => Next::Gone,
            },
            None => rx.recv().map_or(Next::Gone, Next::Event),
        }
    }

    /// How long the loop may wait for an event: until the bar may be drawn (not while the
    /// menu is open: nothing is drawn then, so a pending bar is no reason to wake), a held
    /// key's moment, or a signalled child's deadline; `None` is for as long as it takes.
    fn wait_for(&self) -> Option<Duration> {
        [
            (self.dirty && self.menu.is_none()).then_some(QUIET),
            self.held_until
                .map(|until| until.saturating_duration_since(Instant::now())),
            self.terminating
                .map(|(_, at)| at.saturating_duration_since(Instant::now())),
            self.typing.map(|_| PEEK),
        ]
        .into_iter()
        .flatten()
        .min()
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

    /// What the person typed. The keys the host keeps (menu, suspend) are taken out wherever
    /// they fall, in a row or split across reads, a paste is the child's whole, and the rest
    /// goes to the child, or to the menu's lines when the menu is open. Nothing reaches the
    /// child from another path.
    fn input(&mut self, bytes: &[u8], out: &mut impl Write, writer: &mut impl Write) -> Result<()> {
        if self.typing.is_some() {
            self.behind.extend_from_slice(bytes);
            return Ok(());
        }
        let mut data = std::mem::take(&mut self.held_input);
        self.held_until = None;
        data.extend_from_slice(bytes);
        // The late answer to a cursor question that timed out is the host's, not typing.
        if self.late.is_some_and(|until| Instant::now() < until)
            && let Some((_, 0, end)) = parse_report(&data)
        {
            data.drain(..end);
            self.late = None;
        }
        let (pieces, held) = keys::scan(&data, &mut self.in_paste);
        for piece in pieces {
            self.piece(piece, out, writer)?;
        }
        self.flush_child(writer);
        if !held.is_empty() {
            // An escape on its own may be followed by the rest of a sequence in the next read;
            // a sequence already started (`ESC [ ...` without its last letter) is never
            // something a person typed, so it can wait longer for that letter.
            let started = held.first() == Some(&0x1b) && held.get(1) == Some(&b'[');
            self.held_until = Some(Instant::now() + if started { HOLD_SEQ } else { HOLD });
            self.held_input = held;
        }
        Ok(())
    }

    fn piece(&mut self, piece: Piece, out: &mut impl Write, writer: &mut impl Write) -> Result<()> {
        match piece {
            Piece::Text(bytes) => self.text(&bytes, out)?,
            // The arrows are the menu's while it is open; any other sequence, and a paste,
            // is the child's only when the menu is closed.
            Piece::Sequence(bytes) => {
                if self.menu.is_some() {
                    self.text(&bytes, out)?;
                } else {
                    self.for_child.extend_from_slice(&bytes);
                }
            }
            Piece::Paste(bytes) => {
                if self.menu.is_none() {
                    self.for_child.extend_from_slice(&bytes);
                }
            }
            Piece::Key(found) => {
                self.flush_child(writer);
                // The child never saw this key's press, so it does not see its release.
                if found.release {
                    return Ok(());
                }
                match found.key {
                    Key::Menu if self.menu.is_some() => self.close_menu(out)?,
                    Key::Menu => self.open_menu(out)?,
                    Key::Suspend => {
                        if self.menu.is_some() {
                            self.close_menu(out)?;
                        }
                        self.suspend();
                    }
                }
            }
        }
        Ok(())
    }

    /// Typing: the menu's keys while it is open (and what follows the key that closes it is
    /// typing again), the child's otherwise.
    fn text(&mut self, bytes: &[u8], out: &mut impl Write) -> Result<()> {
        let (theme, columns) = (self.theme(), usize::from(self.cols));
        let Some(menu) = self.menu.as_mut() else {
            self.for_child.extend_from_slice(bytes);
            return Ok(());
        };
        let (picked, rest) = menu.feed(bytes, &self.live, &self.seed.profile, theme, columns);
        match picked {
            Picked::Nothing => {}
            Picked::Redraw => self.draw_menu(out)?,
            Picked::Close => self.close_menu(out)?,
            Picked::Say(text) => {
                self.close_menu(out)?;
                self.noticed(text);
            }
            Picked::Run(action) => {
                self.close_menu(out)?;
                self.run(action);
            }
        }
        // What followed the key that ended the menu's interest in this read: the child's now,
        // or the menu's if it is still open.
        if !rest.is_empty() {
            self.text(&rest, out)?;
        }
        Ok(())
    }

    /// What is for the child, written. A write that fails means the child is gone (it exited
    /// while the person typed ahead): the rest of the session is its exit, with its code.
    fn flush_child(&mut self, writer: &mut impl Write) {
        if self.for_child.is_empty() {
            return;
        }
        let bytes = std::mem::take(&mut self.for_child);
        if self.child_gone {
            return;
        }
        if let Err(error) = writer.write_all(&bytes).and_then(|()| writer.flush()) {
            trace(&format!("the child takes no more input: {error}"));
            self.child_gone = true;
        }
    }

    /// The suspend key: the child stops first (it is in a session of its own, so the shell's
    /// job control would never reach it), then the loop stops this process. Once per stop.
    fn suspend(&mut self) {
        if !cfg!(unix) {
            // Windows has no job control: the key does nothing there.
            return;
        }
        if self.stop != Stop::No {
            return;
        }
        trace("suspend key");
        self.stop = Stop::Wanted;
        #[cfg(test)]
        {
            self.suspends += 1;
        }
        self.stop_child();
    }

    fn stop_child(&mut self) {
        if self.child_pid == 0 {
            return;
        }
        // Counted before the signal, so the count is there when the waiter sees the stop.
        self.self_stops.fetch_add(1, Ordering::SeqCst);
        let stopped = signal_child(self.child_pid, ChildSignal::Stop);
        if stopped.is_err() {
            self.self_stops.fetch_sub(1, Ordering::SeqCst);
        }
        trace(&format!("child stopped by the host: {stopped:?}"));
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

    /// A tail held for a key that did not complete in its moment is the child's (or the
    /// menu's: a lone Escape closes it).
    fn release_held(&mut self, out: &mut impl Write, writer: &mut impl Write) -> Result<()> {
        if self.held_input.is_empty() || self.held_until.is_some_and(|until| Instant::now() < until)
        {
            return Ok(());
        }
        self.release_all(out, writer)
    }

    fn release_all(&mut self, out: &mut impl Write, writer: &mut impl Write) -> Result<()> {
        let held = std::mem::take(&mut self.held_input);
        self.held_until = None;
        if self.menu.is_some() {
            self.text(&held, out)?;
        } else {
            self.for_child.extend_from_slice(&held);
        }
        self.flush_child(writer);
        Ok(())
    }

    fn resized(&mut self, out: &mut impl Write, master: &dyn MasterPty) -> Result<()> {
        let (cols, rows) = size();
        trace(&format!("resize: {cols}x{rows}"));
        self.set_size(cols, rows, out)?;
        master.resize(self.pty_size(self.child_rows()))?;
        Ok(())
    }

    /// The size as the terminal now has it: the region follows and the cursor is put back
    /// where the child has it (setting a region homes it), the bar is redrawn; an open menu
    /// is drawn again at the new size, on its own screen.
    fn set_size(&mut self, cols: u16, rows: u16, out: &mut impl Write) -> Result<()> {
        self.cols = cols;
        self.rows = rows;
        self.filter.set_rows(self.child_rows());
        self.shadow
            .set_size(nonzero(self.child_rows()), nonzero(cols));
        self.dirty = true;
        if self.menu.is_some() {
            return self.draw_menu(out);
        }
        out.write_all(&self.filter.region())?;
        out.write_all(&cursor_back(self.shadow.screen()))?;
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
        master: &dyn MasterPty,
        rx: &Receiver<Event>,
    ) -> Result<()> {
        let (cols, rows) = size();
        let alt = self.shadow.screen().alternate_screen();
        let position = ask_cursor(out, &self.asking, rx, &mut self.deferred, &mut self.late);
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
        self.stop = Stop::No;
        self.self_stops.store(0, Ordering::SeqCst);
        if self.child_pid != 0 {
            let continued = signal_child(self.child_pid, ChildSignal::Continue);
            let repainted = signal_child(self.child_pid, ChildSignal::Repaint);
            trace(&format!(
                "continued the child: {continued:?}, asked it to repaint: {repainted:?}"
            ));
        }
        self.dirty = true;
        Ok(())
    }

    /// A signal reached the host: the child gets it too, and a moment to leave before it is
    /// killed.
    #[cfg(any(unix, test))]
    fn terminate(&mut self, number: i32) {
        trace(&format!("signal {number}: passed to the child"));
        if self.child_pid != 0 {
            let _ = signal_child(self.child_pid, ChildSignal::Pass(number));
        }
        self.terminating
            .get_or_insert((number, Instant::now() + LEAVE));
    }

    /// The exit code to give when the child did not leave in time after the host's signal: it
    /// is killed, and the host leaves as a shell reports a signal (128 plus it).
    fn overdue(&mut self) -> Option<u32> {
        let (number, at) = self.terminating?;
        if Instant::now() < at {
            return None;
        }
        trace("the child did not leave: killed");
        if self.child_pid != 0 {
            let _ = signal_child(self.child_pid, ChildSignal::Kill);
        }
        self.terminating = None;
        Some(u32::try_from(128 + number).unwrap_or(1))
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

    /// The bar as the launch picker's pieces draw it, for the machine as the daemon last said
    /// it is.
    fn bar_now(&self) -> Bar {
        let notice = self
            .notice
            .as_ref()
            .filter(|(_, at)| at.elapsed() < NOTICE_FOR)
            .map(|(text, _)| text.as_str());
        Bar::for_session(
            &self.live,
            &self.seed.profile,
            notice,
            self.colour,
            live::now(),
        )
    }

    /// The prompts' theme, on the bar's colour decision: what the menu is drawn in.
    fn theme(&self) -> Theme {
        Theme {
            colour: self.colour.on(),
        }
    }

    /// A reading from the daemon: nothing to draw when it says what the bar already says.
    fn live_changed(&mut self, live: Live, out: &mut impl Write) -> Result<()> {
        if live == self.live {
            return Ok(());
        }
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
            self.colour,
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

    fn draw_menu(&mut self, out: &mut impl Write) -> Result<()> {
        let theme = self.theme();
        let Some(menu) = self.menu.as_mut() else {
            return Ok(());
        };
        if !menu.repaint && !menu.entered {
            out.write_all(b"\x1b[?1049h")?;
            menu.entered = true;
        }
        let drawn = menu.draw(
            &self.live,
            &self.seed.profile,
            theme,
            usize::from(self.cols),
            live::now(),
        );
        out.write_all(drawn.as_bytes())?;
        out.flush()?;
        Ok(())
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
        // The menu hid the cursor on its own screen: the child's is shown again, unless the
        // child hides it.
        out.write_all(if self.shadow.screen().hide_cursor() {
            b"\x1b[?25l"
        } else {
            b"\x1b[?25h"
        })?;
        out.write_all(&self.filter.region())?;
        out.write_all(&cursor_back(self.shadow.screen()))?;
        let held = std::mem::take(&mut self.held);
        self.output(&held, out)?;
        self.dirty = true;
        Ok(())
    }
}

/// The signals the host sends its child (unix only; Windows has no job control).
#[derive(Clone, Copy)]
enum ChildSignal {
    Stop,
    Continue,
    Repaint,
    /// A signal the host itself was sent, passed on by its number.
    #[cfg(any(unix, test))]
    Pass(i32),
    Kill,
}

/// Send the child one of them; `Err` carries what went wrong, for the trace and the callers
/// that count on it.
#[cfg(unix)]
fn signal_child(pid: u32, signal: ChildSignal) -> Result<(), String> {
    use nix::sys::signal::{Signal, kill};
    let number = match signal {
        ChildSignal::Stop => Signal::SIGSTOP,
        ChildSignal::Continue => Signal::SIGCONT,
        ChildSignal::Repaint => Signal::SIGWINCH,
        ChildSignal::Kill => Signal::SIGKILL,
        ChildSignal::Pass(number) => Signal::try_from(number).map_err(|e| e.to_string())?,
    };
    let pid = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap_or(-1));
    kill(pid, number).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
fn signal_child(_pid: u32, _signal: ChildSignal) -> Result<(), String> {
    Err("no job control here".to_owned())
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

/// The pty's output, read as it comes: the reader blocks when the host has not caught up.
fn spawn_output(mut reader: Box<dyn Read + Send>, tx: &Tx) {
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

/// The child's exit, stop and continuation, as `waitpid` reports them (the
/// pseudo-terminal's own `wait` does not look at stops).
#[cfg(unix)]
fn spawn_waiter(
    child: Box<dyn portable_pty::Child + Send + Sync>,
    tx: Tx,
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

/// Without `waitpid`'s view of stops: the child's exit as the pseudo-terminal reports it.
#[cfg(not(unix))]
fn spawn_waiter(
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    tx: Tx,
    _self_stops: Arc<AtomicUsize>,
) {
    thread::spawn(move || {
        let code = child.wait().ok().map_or(1, |status| status.exit_code());
        let _ = tx.send(Event::Exit(code));
    });
}

/// The keyboard's one reader. It waits for input with a short timeout and looks at `stop`
/// between waits, so a host that does not start (or has ended) leaves the keyboard to
/// whoever has it next, without a thread holding a byte.
#[cfg(unix)]
fn spawn_input(tx: Tx, asking: Arc<AtomicBool>, stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use std::os::fd::AsFd as _;
    thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut buffer = [0u8; 4096];
        while !stop.load(Ordering::SeqCst) {
            let mut fds = [PollFd::new(stdin.as_fd(), PollFlags::POLLIN)];
            match poll(&mut fds, PollTimeout::from(100u8)) {
                // Nothing yet, or a signal (the host stopping and continuing) interrupted the
                // wait: look at `stop` and go on.
                Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
                Ok(_) => {}
                Err(_) => break,
            }
            let read = match nix::unistd::read(stdin.as_fd(), &mut buffer) {
                Ok(read) => read,
                Err(nix::errno::Errno::EINTR) => continue,
                Err(_) => break,
            };
            if !pass_input(
                &tx,
                &asking,
                buffer.get(..read).unwrap_or_default(),
                read == 0,
            ) {
                break;
            }
        }
    })
}

/// Windows has no `poll` on the console: the reader blocks in `read` and looks at `stop`
/// after each one, so a host that did not start leaves at most one keystroke with it.
#[cfg(not(unix))]
fn spawn_input(tx: Tx, asking: Arc<AtomicBool>, stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buffer = [0u8; 4096];
        while !stop.load(Ordering::SeqCst) {
            let read = match stdin.read(&mut buffer) {
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            if stop.load(Ordering::SeqCst)
                || !pass_input(
                    &tx,
                    &asking,
                    buffer.get(..read).unwrap_or_default(),
                    read == 0,
                )
            {
                break;
            }
        }
    })
}

/// What was read, to the loop: as an answer to the host's own question while it asks one,
/// else as typing. `false` when the reader should end (the input is closed, or the loop is gone).
fn pass_input(tx: &Tx, asking: &AtomicBool, bytes: &[u8], closed: bool) -> bool {
    let event = if asking.load(Ordering::SeqCst) {
        Event::Reply(bytes.to_vec())
    } else {
        Event::Input(bytes.to_vec())
    };
    !closed && tx.send(event).is_ok()
}

fn spawn_ticks(tx: &Tx) {
    let tx = tx.clone();
    thread::spawn(move || {
        while tx.send(Event::Tick).is_ok() {
            thread::sleep(Duration::from_secs(1));
        }
    });
}

#[cfg(unix)]
fn spawn_resizes(tx: &Tx) {
    use signal_hook::consts::SIGWINCH;
    use signal_hook::iterator::Signals;
    let tx = tx.clone();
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
fn spawn_resizes(tx: &Tx) {
    // No SIGWINCH: the size is compared once a second instead.
    let tx = tx.clone();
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

/// SIGTERM, SIGINT and SIGHUP, passed to the loop: the child is in a session of its own, so
/// a signal aimed at the host would never reach it, and the host must not be the one thing
/// that ignores a `kill`.
#[cfg(unix)]
fn spawn_signals(tx: &Tx) {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use signal_hook::iterator::Signals;
    let tx = tx.clone();
    if let Ok(mut signals) = Signals::new([SIGTERM, SIGINT, SIGHUP]) {
        thread::spawn(move || {
            for number in signals.forever() {
                if tx.send(Event::Signal(number)).is_err() {
                    break;
                }
            }
        });
    }
}

#[cfg(not(unix))]
fn spawn_signals(_tx: &Tx) {}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use crate::ui::ansi::strip_vt;
    use std::os::unix::process::ExitStatusExt as _;
    use std::sync::Mutex;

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

    /// A child's input that remembers when each write came.
    type Writes = Arc<Mutex<Vec<(Instant, Vec<u8>)>>>;

    #[derive(Clone, Default)]
    struct Timed(Writes);
    impl Write for Timed {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().push((Instant::now(), b.to_vec()));
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Timed {
        fn typed(&self) -> Vec<u8> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .flat_map(|(_, bytes)| bytes.clone())
                .collect()
        }
    }

    /// A child's input that is gone: every write fails as a pty does after its child left.
    struct Gone;
    impl Write for Gone {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from_raw_os_error(5))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::from_raw_os_error(5))
        }
    }

    fn host() -> (Host, Receiver<Event>, tempfile::TempDir) {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let dir = tempfile::tempdir().unwrap();
        let h = Host::new(
            Seed {
                profile: "work".into(),
                routed: false,
            },
            Home::at(dir.path()),
            tx,
            (80, 24),
            0,
        );
        (h, rx, dir)
    }

    fn master() -> Box<dyn MasterPty + Send> {
        native_pty_system()
            .openpty(PtySize {
                rows: 23,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap()
            .master
    }

    /// An Esc held for a key is the child's after its moment, even while output arrives
    /// faster than a millisecond apart (the interrupt key is the one pressed during a flood).
    #[test]
    fn a_held_escape_waits_for_the_output_to_pause() {
        let (mut h, rx, _dir) = host();
        let tx = h.tx.clone();
        let mut timed = Timed::default();
        let m = master();
        let sent = Instant::now();
        let feeder = thread::spawn(move || {
            tx.send(Event::Input(vec![0x1b])).unwrap();
            let flood = Instant::now();
            while flood.elapsed() < Duration::from_millis(400) {
                thread::sleep(Duration::from_micros(200));
                tx.send(Event::Output(b"x".to_vec())).unwrap();
            }
            tx.send(Event::Exit(0)).unwrap();
            tx.send(Event::OutputDone).unwrap();
        });
        let mut out = Vec::new();
        let mut child_input = timed.clone();
        loop_events(
            &rx,
            &mut h,
            &mut out,
            &mut child_input,
            m.as_ref(),
            &mut None,
        )
        .unwrap();
        feeder.join().unwrap();
        timed = child_input;
        let seen = timed.0.lock().unwrap();
        let after = seen
            .iter()
            .find(|(_, b)| b == &[0x1b])
            .map_or(Duration::MAX, |e| e.0.duration_since(sent));
        assert!(
            after < Duration::from_millis(100),
            "Esc released after {after:?}"
        );
    }

    /// A reading that says what the bar says already draws nothing, and does not redraw an
    /// open menu either.
    #[test]
    fn an_unchanged_reading_does_not_redraw() {
        let (mut h, _rx, _dir) = host();
        let mut out = Vec::new();
        h.live_changed(Live::AWAY, &mut out).unwrap();
        h.dirty = false;
        h.live_changed(Live::AWAY, &mut out).unwrap();
        assert!(!h.dirty, "identical Live marked the bar dirty");
        h.open_menu(&mut out).unwrap();
        out.clear();
        h.live_changed(Live::AWAY, &mut out).unwrap();
        assert!(out.is_empty(), "the open menu was drawn again: {out:?}");
    }

    /// After a resize the real terminal's cursor is where the child has it, not at the home
    /// position the new region left it at.
    #[test]
    fn a_resize_puts_the_cursor_back_where_the_child_had_it() {
        let (mut h, _rx, _dir) = host();
        let mut sink = Vec::new();
        h.output(b"\r\n\r\n\r\nabc", &mut sink).unwrap();
        let want = h.shadow.screen().cursor_position();
        let mut real = vt100::Parser::new(nonzero(30), nonzero(100), 0);
        real.process(&sink);
        let mut out = Vec::new();
        h.set_size(100, 30, &mut out).unwrap();
        real.process(&out);
        assert_eq!(real.screen().cursor_position(), want);
    }

    /// A resize with the menu open draws the menu again at the new size, on its own screen,
    /// and writes no region over it.
    #[test]
    fn a_resize_with_the_menu_open_redraws_the_menu() {
        let (mut h, _rx, _dir) = host();
        let mut out = Vec::new();
        h.open_menu(&mut out).unwrap();
        out.clear();
        h.set_size(100, 30, &mut out).unwrap();
        let text = strip_vt(&String::from_utf8_lossy(&out));
        assert!(
            text.contains("q close"),
            "the menu is drawn again: {text:?}"
        );
        assert!(
            !text.contains("\x1b[1;29r"),
            "no region over the menu's screen"
        );
        assert!(!text.contains("\x1b[?1049h"), "its screen is entered once");
    }

    /// The child leaves while the menu is open: the menu is closed (its screen left), what
    /// the child said meanwhile is shown, and the terminal is the shell's again.
    #[test]
    fn the_menu_is_closed_and_its_held_output_shown_when_the_child_exits() {
        let (mut h, rx, _dir) = host();
        let tx = h.tx.clone();
        let mut out = Vec::new();
        h.open_menu(&mut out).unwrap();
        out.clear();
        tx.send(Event::Output(b"last words\r\n".to_vec())).unwrap();
        tx.send(Event::Exit(0)).unwrap();
        tx.send(Event::OutputDone).unwrap();
        let m = master();
        loop_events(
            &rx,
            &mut h,
            &mut out,
            &mut Timed::default(),
            m.as_ref(),
            &mut None,
        )
        .unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(h.menu.is_none() && h.held.is_empty());
        assert!(
            text.contains("\x1b[?1049l"),
            "the menu's screen is left: {text:?}"
        );
        assert!(text.contains("last words"), "{text:?}");
    }

    /// An arrow key, Home or a mouse report in the menu is not the menu's key and not typing:
    /// the menu stays open and the child gets nothing.
    #[test]
    fn an_arrow_key_in_the_menu_is_not_typed_into_the_child() {
        let (mut h, _rx, _dir) = host();
        let mut out = Vec::new();
        h.open_menu(&mut out).unwrap();
        let mut writer = Timed::default();
        for sequence in [
            b"\x1b[A".as_slice(),
            b"\x1b[H",
            b"\x1b[3~",
            b"\x1b[<64;10;5M",
            b"\x1bOA",
        ] {
            h.input(sequence, &mut out, &mut writer).unwrap();
        }
        assert!(
            h.menu.is_some(),
            "the menu was closed by an escape sequence"
        );
        assert!(
            writer.typed().is_empty(),
            "the child received {:?}",
            writer.typed()
        );
        // A lone Escape, after its moment, closes it.
        h.input(b"\x1b", &mut out, &mut writer).unwrap();
        assert!(h.menu.is_some(), "an Escape waits to be one");
        h.held_until = Some(Instant::now());
        h.release_held(&mut out, &mut writer).unwrap();
        assert!(h.menu.is_none(), "a lone Escape closes the menu");
        assert_eq!(writer.typed(), Vec::<u8>::new());
    }

    /// `q`, `x`, then the menu key, in one read: the menu closes, the x is typing, and the
    /// key after it opens the menu again.
    #[test]
    fn a_menu_key_after_a_closing_key_and_typing_is_not_lost() {
        let (mut h, _rx, _dir) = host();
        let mut out = Vec::new();
        h.open_menu(&mut out).unwrap();
        let mut writer = Timed::default();
        h.input(b"qx\x1d", &mut out, &mut writer).unwrap();
        assert!(h.menu.is_some(), "the Ctrl-] that followed was swallowed");
        assert_eq!(writer.typed(), b"x".to_vec());
    }

    /// Two suspend keys in one read stop the session once: the second would stop the host
    /// with the child running.
    #[test]
    fn holding_ctrl_z_suspends_once() {
        let (mut h, _rx, _dir) = host();
        let mut out = Vec::new();
        let mut writer = Timed::default();
        h.input(b"\x1a\x1a", &mut out, &mut writer).unwrap();
        assert_eq!(h.suspends, 1);
        assert_eq!(h.stop, Stop::Wanted);
        h.stop = Stop::No; // back from the stop
        h.input(b"\x1a", &mut out, &mut writer).unwrap();
        assert_eq!(h.suspends, 2, "a later suspend is a new stop");
        assert!(
            writer.typed().is_empty(),
            "no suspend byte reaches the child"
        );
    }

    /// Typing after the child has gone is not an error: the session ends with the child's code.
    #[test]
    fn typing_after_the_child_exited_does_not_lose_its_exit_code() {
        let (mut h, rx, _dir) = host();
        let tx = h.tx.clone();
        let mut out = Vec::new();
        h.input(b"x", &mut out, &mut Gone).unwrap();
        assert!(h.child_gone);
        tx.send(Event::Input(b"/exit\r".to_vec())).unwrap();
        tx.send(Event::Exit(7)).unwrap();
        tx.send(Event::OutputDone).unwrap();
        let m = master();
        let code = loop_events(&rx, &mut h, &mut out, &mut Gone, m.as_ref(), &mut None).unwrap();
        assert_eq!(code, 7);
    }

    /// A pty whose child has left refuses a write with EIO on macOS; that is what `Gone` is.
    #[test]
    fn a_write_to_a_pty_whose_child_has_exited() {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut b = CommandBuilder::new("/usr/bin/true");
        b.env_clear();
        let mut child = pair.slave.spawn_command(b).unwrap();
        drop(pair.slave);
        let mut writer = pair.master.take_writer().unwrap();
        child.wait().unwrap();
        let (mut h, _rx, _dir) = host();
        let mut out = Vec::new();
        // Whatever the platform says to the write, the host takes it.
        h.input(b"typed ahead", &mut out, &mut writer).unwrap();
        h.input(b"more", &mut out, &mut writer).unwrap();
    }

    /// What the child set and left set when it was killed is undone for the shell.
    #[test]
    fn a_killed_child_s_terminal_modes_are_undone() {
        let mut shadow = vt100::Parser::new(nonzero(23), nonzero(80), 0);
        shadow.process(b"\x1b[?1049h\x1b[?25l\x1b[?2004h\x1b[?1000h\x1b[?1006h");
        let reset = String::from_utf8(terminal_reset(shadow.screen(), true)).unwrap();
        for undo in [
            "\x1b[?1049l",
            "\x1b[?25h",
            "\x1b[?2004l",
            "\x1b[?1000l",
            "\x1b[?1006l",
            "\x1b[?1004l",
            "\x1b[<u",
        ] {
            assert!(reset.contains(undo), "{undo:?} missing from {reset:?}");
        }
        let clean = vt100::Parser::new(nonzero(23), nonzero(80), 0);
        assert!(
            terminal_reset(clean.screen(), false).is_empty(),
            "nothing to undo for a child that left the terminal as it found it"
        );
    }

    /// A signal to the host is passed to the child, and a child that does not leave is killed.
    #[test]
    fn a_signal_to_the_host_reaches_the_child() {
        let (mut h, _rx, _dir) = host();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        h.child_pid = child.id();
        h.terminate(15);
        let status = child.wait().unwrap();
        assert_eq!(status.signal(), Some(15), "the child got the SIGTERM");
    }

    #[test]
    fn a_child_that_ignores_the_signal_is_killed_after_its_moment() {
        let (mut h, _rx, _dir) = host();
        let mut child = std::process::Command::new("sh")
            .args(["-c", "trap '' TERM; sleep 30"])
            .spawn()
            .unwrap();
        h.child_pid = child.id();
        thread::sleep(Duration::from_millis(200));
        h.terminate(15);
        assert_eq!(h.overdue(), None, "the child has its moment first");
        h.terminating = Some((15, Instant::now()));
        assert_eq!(
            h.overdue(),
            Some(143),
            "then it is killed, as a shell reports 128 plus 15"
        );
        let status = child.wait().unwrap();
        assert_eq!(status.signal(), Some(9));
    }

    /// A failed SIGSTOP leaves no stop counted, which would swallow the child's next real one.
    #[test]
    fn a_failed_stop_is_not_counted() {
        let (mut h, _rx, _dir) = host();
        h.child_pid = u32::try_from(i32::MAX).unwrap();
        h.stop_child();
        assert_eq!(h.self_stops.load(Ordering::SeqCst), 0);
    }

    /// With the menu open nothing is drawn, so a pending bar is no reason to wake every tick.
    #[test]
    fn an_open_menu_lets_the_loop_sleep() {
        let (mut h, _rx, _dir) = host();
        h.dirty = true;
        assert_eq!(h.wait_for(), Some(QUIET), "the bar is waiting to be drawn");
        h.menu = Some(Menu::new(false, false));
        assert_eq!(h.wait_for(), None);
    }

    /// The reader of the pty is held back when the host is behind, not buffered without limit:
    /// the child is slowed instead, and a key typed meanwhile waits behind a bounded queue.
    #[test]
    fn the_pty_reader_waits_when_the_host_is_behind() {
        struct Endless(Arc<AtomicUsize>);
        impl Read for Endless {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.0.fetch_add(1, Ordering::SeqCst);
                buf.fill(b'x');
                Ok(buf.len())
            }
        }
        let reads = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        spawn_output(Box::new(Endless(Arc::clone(&reads))), &tx);
        thread::sleep(Duration::from_millis(300));
        let read = reads.load(Ordering::SeqCst);
        assert!(
            read <= QUEUE + 2,
            "{read} chunks read with nobody listening: bounded at {QUEUE}"
        );
        drop(rx);
    }

    /// The terminal's report is `ESC [ row ; col R`, and nothing else is: a typed capital R is
    /// typing, what was typed before or after the report is kept, and a report that comes
    /// after the question timed out is dropped when it arrives.
    #[test]
    fn the_cursor_report_is_taken_whole_and_typing_around_it_is_kept() {
        assert_eq!(parse_report(b"\x1b[12;40R"), Some((11, 0, 8)));
        assert_eq!(parse_report(b"ab\x1b[3;1Rcd"), Some((2, 2, 8)));
        for not_a_report in [
            b"R".as_slice(),
            b"\x1b[R",
            b"\x1b[;1R",
            b"\x1b[1;R",
            b"\x1b[1;2",
            b"\x1b[x;2R",
        ] {
            assert_eq!(parse_report(not_a_report), None, "{not_a_report:?}");
        }
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let asking = AtomicBool::new(false);
        let mut deferred = VecDeque::new();
        let mut late = None;
        let feeder = thread::spawn(move || {
            tx.send(Event::Reply(b"R".to_vec())).unwrap();
            tx.send(Event::Reply(b"\x1b[5;9".to_vec())).unwrap();
            tx.send(Event::Reply(b"Rxy".to_vec())).unwrap();
        });
        let mut asked = Vec::new();
        let row = ask_cursor(&mut asked, &asking, &rx, &mut deferred, &mut late);
        feeder.join().unwrap();
        assert_eq!(asked, b"\x1b[6n".to_vec());
        assert_eq!(row, Some(4));
        assert!(late.is_none());
        let kept: Vec<u8> = deferred
            .iter()
            .filter_map(|e| match e {
                Event::Input(bytes) => Some(bytes.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(kept, b"Rxy".to_vec(), "typing before and after is kept");
        assert!(!asking.load(Ordering::SeqCst));
    }

    #[test]
    fn a_report_after_the_question_timed_out_is_not_typed_into_the_child() {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let asking = AtomicBool::new(false);
        let (mut h, _hrx, _dir) = host();
        let mut deferred = VecDeque::new();
        let mut late = None;
        // Nobody answers within the moment.
        let started = Instant::now();
        let row = ask_cursor(&mut Vec::new(), &asking, &rx, &mut deferred, &mut late);
        assert_eq!(row, None);
        assert!(started.elapsed() >= ANSWER);
        drop(tx);
        h.late = late;
        assert!(h.late.is_some());
        let mut writer = Timed::default();
        h.input(b"\x1b[12;1R", &mut Vec::new(), &mut writer)
            .unwrap();
        assert!(
            writer.typed().is_empty(),
            "the late report is not typing: {:?}",
            writer.typed()
        );
        h.input(b"\x1b[12;1R", &mut Vec::new(), &mut writer)
            .unwrap();
        assert_eq!(
            writer.typed(),
            b"\x1b[12;1R".to_vec(),
            "once it was dropped, a report is the child's own question's answer"
        );
    }
}
