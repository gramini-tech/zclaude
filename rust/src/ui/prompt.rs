//! The prompt engine (@inquirer/core `createPrompt`): a view draws a frame,
//! keys and timers change it, each change redraws the frame in place, and a
//! settled prompt leaves its answer on screen. `Io` is where the keys come
//! from and the frame goes to, so the same engine runs on a terminal and over
//! a recorded script.

use std::io::Write;
use std::time::{Duration, Instant};

use super::keys::{Keypress, Line, Parser, Signal};
use super::screen::Screen;
use super::theme::Theme;

/// One frame as a view draws it: the prompt (its last line is where the cursor rests) and what goes under it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub content: String,
    pub bottom: String,
}

impl Frame {
    #[must_use]
    pub fn content(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            bottom: String::new(),
        }
    }
}

/// What a running prompt reads and writes.
pub struct Io<'a> {
    /// The keys typed, waiting at most the given time (`None` when nothing arrived).
    pub read: &'a mut dyn FnMut(Option<Duration>) -> Option<String>,
    /// Where the frames go (stdout, or a buffer in tests).
    pub out: &'a mut dyn Write,
    /// The terminal's columns, for wrapping (`cliWidth`: 80 when none is known).
    pub columns: usize,
    /// The output's columns as readline sees them (`None` when it reports none).
    pub line_columns: Option<usize>,
    pub theme: Theme,
}

/// Why a prompt ended without an answer: Ctrl-C, or the input closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupted;

/// A prompt: its state, what a key does to it, and the frame it draws.
pub trait View {
    type Answer;
    /// Apply a key; the line editor has already taken it, and the screen has
    /// put the cursor where the line's cursor is.
    fn key(&mut self, key: &Keypress, rl: &mut Line, now: Instant);
    /// The frame for the state now in.
    fn frame(&mut self, rl: &mut Line, theme: &Theme, columns: usize) -> Frame;
    /// The answer, once the prompt has settled.
    fn answer(&self) -> Option<Self::Answer>;
    /// Whether the last key changed anything (a change redraws).
    fn take_changed(&mut self) -> bool;
    /// After a frame is drawn, take the next step of what waited on it (a
    /// validation after its loading frame); true draws the frame again and asks again.
    fn after_draw(&mut self, _rl: &mut Line) -> bool {
        false
    }
    /// When the view wants a turn of its own next (a spinner, a typed prefix to forget), if ever.
    fn next_tick(&self) -> Option<Instant> {
        None
    }
    /// A turn.
    fn tick(&mut self, _rl: &mut Line) {}
}

/// Run a prompt to its answer: the first frame, then a frame per change, then
/// the answer line left on screen. The line editor starts with an empty line.
pub fn run<V: View>(view: &mut V, io: &mut Io<'_>) -> Result<V::Answer, Interrupted> {
    let mut rl = Line::default();
    rl.columns = io.line_columns;
    let mut screen = Screen::new(rl.cursor_pos());
    let mut parser = Parser::default();
    let lost = |_| Interrupted;
    draw(view, io, &mut rl, &mut screen).map_err(lost)?;
    // The first frame is drawn; what the view changed to make it is no reason for a second.
    view.take_changed();
    loop {
        let wait = view
            .next_tick()
            .into_iter()
            .chain(parser.escape_deadline())
            .map(|at| at.saturating_duration_since(Instant::now()))
            .min();
        // The terminal sees every frame before the prompt waits for a key.
        let _ = io.out.flush();
        match (io.read)(wait) {
            Some(text) if text.is_empty() => {
                let _ = screen.done(io.out, false);
                let _ = io.out.flush();
                return Err(Interrupted);
            }
            Some(text) => {
                for keypress in parser.feed(&text) {
                    if let Some(answer) = handle(view, io, &mut rl, &mut screen, &keypress)? {
                        return Ok(answer);
                    }
                }
            }
            None => {
                if let Some(keypress) = parser.escape_if_timed_out()
                    && let Some(answer) = handle(view, io, &mut rl, &mut screen, &keypress)?
                {
                    return Ok(answer);
                }
                if view.next_tick().is_some_and(|at| at <= Instant::now()) {
                    view.tick(&mut rl);
                    if view.take_changed() {
                        draw(view, io, &mut rl, &mut screen).map_err(lost)?;
                    }
                    if let Some(answer) = view.answer() {
                        return finish(&mut screen, io, answer);
                    }
                }
            }
        }
    }
}

/// One key, in the order Node's listeners see it: the line editor, the screen's
/// cursor check, the prompt's own handler, then a frame if anything changed.
fn handle<V: View>(
    view: &mut V,
    io: &mut Io<'_>,
    rl: &mut Line,
    screen: &mut Screen,
    keypress: &Keypress,
) -> Result<Option<V::Answer>, Interrupted> {
    let lost = |_| Interrupted;
    if matches!(
        rl.write(keypress, Instant::now()),
        Some(Signal::Interrupt | Signal::Eof)
    ) {
        let _ = screen.done(io.out, false);
        let _ = io.out.flush();
        return Err(Interrupted);
    }
    screen.check_cursor_pos(io.out, rl).map_err(lost)?;
    view.key(keypress, rl, Instant::now());
    if view.take_changed() {
        draw(view, io, rl, screen).map_err(lost)?;
    }
    match view.answer() {
        Some(answer) => finish(screen, io, answer).map(Some),
        None => Ok(None),
    }
}

fn finish<A>(screen: &mut Screen, io: &mut Io<'_>, answer: A) -> Result<A, Interrupted> {
    screen.done(io.out, false).map_err(|_| Interrupted)?;
    let _ = io.out.flush();
    Ok(answer)
}

fn draw<V: View>(
    view: &mut V,
    io: &mut Io<'_>,
    rl: &mut Line,
    screen: &mut Screen,
) -> std::io::Result<()> {
    loop {
        let frame = view.frame(rl, &io.theme, io.columns);
        screen.render(io.out, rl, &frame.content, &frame.bottom, io.columns)?;
        if !view.after_draw(rl) {
            return Ok(());
        }
    }
}

/// The terminal itself: stdin in raw mode while `f` runs, its bytes as keys,
/// stdout for the frames. The mode is put back however `f` ends.
pub struct Terminal {
    columns: usize,
    line_columns: Option<usize>,
    theme: Theme,
}

impl Terminal {
    /// The terminal the process is attached to.
    #[must_use]
    pub fn detect(env: &crate::model::env::Env) -> Self {
        let size = terminal_size::terminal_size();
        let stdout_is_terminal = std::io::IsTerminal::is_terminal(&std::io::stdout());
        Self {
            columns: env
                .get("CLI_WIDTH")
                .and_then(|w| w.parse::<usize>().ok())
                .filter(|w| *w > 0)
                .or_else(|| size.map(|(w, _)| usize::from(w.0)))
                .unwrap_or(80),
            line_columns: size.map(|(w, _)| usize::from(w.0)),
            theme: Theme::detect(env, stdout_is_terminal),
        }
    }

    /// A terminal of `columns` columns with the given colour.
    #[must_use]
    pub fn at(columns: usize, theme: Theme) -> Self {
        Self {
            columns,
            line_columns: Some(columns),
            theme,
        }
    }

    /// Read stdin for up to `till`.
    #[cfg(unix)]
    fn read(till: Option<Duration>) -> Option<String> {
        use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
        use std::os::fd::AsFd as _;
        let stdin = std::io::stdin();
        let mut fd = [PollFd::new(stdin.as_fd(), PollFlags::POLLIN)];
        let timeout = PollTimeout::try_from(till.map_or(i32::MAX, |d| {
            i32::try_from(d.as_millis()).unwrap_or(i32::MAX)
        }))
        .unwrap_or(PollTimeout::MAX);
        let ready = poll(&mut fd, timeout).ok()?;
        if ready == 0 {
            return None;
        }
        let mut bytes = [0u8; 1024];
        let n = nix::unistd::read(stdin.as_fd(), &mut bytes).ok()?;
        // A closed input reads nothing; the engine ends the prompt on it.
        Some(if n == 0 {
            String::new()
        } else {
            String::from_utf8_lossy(bytes.get(..n).unwrap_or_default()).into_owned()
        })
    }

    /// Read stdin for up to `till`. Windows has no `poll` on the console: a thread reads stdin
    /// and hands each read over, and this waits for one.
    #[cfg(not(unix))]
    fn read(till: Option<Duration>) -> Option<String> {
        use std::io::Read as _;
        use std::sync::mpsc::{Receiver, channel};
        use std::sync::{Mutex, OnceLock};
        static INPUT: OnceLock<Mutex<Receiver<Vec<u8>>>> = OnceLock::new();
        let input = INPUT.get_or_init(|| {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let mut stdin = std::io::stdin().lock();
                let mut bytes = [0u8; 1024];
                loop {
                    let n = stdin.read(&mut bytes).unwrap_or(0);
                    if tx
                        .send(bytes.get(..n).unwrap_or_default().to_vec())
                        .is_err()
                        || n == 0
                    {
                        break;
                    }
                }
            });
            Mutex::new(rx)
        });
        let input = input
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bytes = match till {
            Some(wait) => input.recv_timeout(wait).ok()?,
            None => input.recv().unwrap_or_default(),
        };
        // A closed input reads nothing; the engine ends the prompt on it.
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Run `f` with the terminal's `Io`: raw mode on for the duration, off again after.
    pub fn with_io<R>(&self, f: impl FnOnce(&mut Io<'_>) -> R) -> R {
        struct RawMode(bool);
        impl Drop for RawMode {
            fn drop(&mut self) {
                if self.0 {
                    let _ = crossterm::terminal::disable_raw_mode();
                }
            }
        }
        let on = std::io::IsTerminal::is_terminal(&std::io::stdin());
        let _raw = RawMode(on && crossterm::terminal::enable_raw_mode().is_ok());
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let mut read = Self::read;
        let mut io = Io {
            read: &mut read,
            out: &mut out,
            columns: self.columns,
            line_columns: self.line_columns,
            theme: self.theme,
        };
        let result = f(&mut io);
        let _ = io.out.flush();
        result
    }
}

/// Read a prompt's answer on the terminal: `Err(Interrupted)` is exit 130.
pub fn ask<V: View>(view: &mut V) -> Result<V::Answer, Interrupted> {
    Terminal::detect(&crate::model::env::Env::process()).with_io(|io| run(view, io))
}
