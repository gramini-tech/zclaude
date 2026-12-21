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
        let stdout_is_terminal = std::io::IsTerminal::is_terminal(&std::io::stdout());
        Self {
            columns: crate::model::view::columns(env),
            line_columns: super::terminal::columns(),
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

    /// Read stdin for up to `till`, carrying an incomplete character to the next read.
    /// `None`: nothing arrived, or a signal cut the wait. `Some("")`: the input is closed or
    /// gone (a tty after a hangup reads EIO, and is ended the same way); the engine ends
    /// the prompt on it.
    #[cfg(unix)]
    fn read(till: Option<Duration>, tail: &mut Vec<u8>) -> Option<String> {
        use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
        use std::os::fd::AsFd as _;
        let stdin = std::io::stdin();
        let mut fd = [PollFd::new(stdin.as_fd(), PollFlags::POLLIN)];
        let timeout = PollTimeout::try_from(till.map_or(i32::MAX, |d| {
            i32::try_from(d.as_millis()).unwrap_or(i32::MAX)
        }))
        .unwrap_or(PollTimeout::MAX);
        // A signal in the middle of the wait (SIGWINCH) is a moment with no key; a poll that
        // cannot be done at all means the input is gone, which ends the prompt.
        let ready = match poll(&mut fd, timeout) {
            Ok(ready) => ready,
            Err(nix::errno::Errno::EINTR) => return None,
            Err(_) => return Some(String::new()),
        };
        if ready == 0 {
            return None;
        }
        let mut bytes = [0u8; 1024];
        let read = match nix::unistd::read(stdin.as_fd(), &mut bytes) {
            Ok(read) => read,
            Err(nix::errno::Errno::EINTR) => return None,
            // A closed input (EBADF), or a terminal that went away (EIO): ended.
            Err(_) => return Some(String::new()),
        };
        if read == 0 {
            // A closed input reads nothing; the engine ends the prompt on it.
            return Some(String::new());
        }
        Self::take(tail, bytes.get(..read).unwrap_or_default())
    }

    /// Read stdin for up to `till`. Windows has no `poll` on the console: a thread reads stdin
    /// and hands each read over, and this waits for one. An incomplete character waits for
    /// the next read, and a closed input is the end, as above.
    #[cfg(not(unix))]
    fn read(till: Option<Duration>, tail: &mut Vec<u8>) -> Option<String> {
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
        if bytes.is_empty() {
            return Some(String::new());
        }
        Self::take(tail, &bytes)
    }

    /// What one read's bytes spell, whole characters only: an incomplete character at the
    /// end stays in `tail` for the next read. `None` when the read only carried such a tail.
    fn take(tail: &mut Vec<u8>, read: &[u8]) -> Option<String> {
        tail.extend_from_slice(read);
        let whole = match std::str::from_utf8(tail) {
            Ok(_) => tail.len(),
            Err(error) => error.valid_up_to(),
        };
        let text = String::from_utf8_lossy(tail.get(..whole).unwrap_or_default()).into_owned();
        tail.drain(..whole);
        (!text.is_empty()).then_some(text)
    }

    /// Whether raw mode cannot be set on this terminal: a prompt that reads a secret must
    /// then not run (the typed text would be echoed into the clear and the scrollback).
    #[must_use]
    pub fn refuses_raw() -> bool {
        super::terminal::RawMode::is_terminal() && super::terminal::RawMode::for_prompt().is_err()
    }

    /// Run `f` with the terminal's `Io`: raw mode on for the duration, off again after
    /// however `f` ends.
    pub fn with_io<R>(&self, f: impl FnOnce(&mut Io<'_>) -> R) -> R {
        let _raw = super::terminal::RawMode::is_terminal()
            .then(super::terminal::RawMode::for_prompt)
            .and_then(Result::ok);
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let mut tail = Vec::new();
        let mut read = |till: Option<Duration>| Self::read(till, &mut tail);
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

#[cfg(test)]
mod terminal_tests {
    use super::*;

    /// The child half of the closed-stdin test: fd 0 closed, then reads. It reports on
    /// stdout, which the parent reads.
    #[cfg(unix)]
    #[test]
    #[ignore = "run by the parent test below"]
    #[allow(clippy::print_stdout)]
    fn child_reads_a_closed_stdin() {
        nix::unistd::close(0).unwrap();
        let started = Instant::now();
        let mut tail = Vec::new();
        while started.elapsed() < Duration::from_secs(1) {
            if Terminal::read(None, &mut tail).is_some_and(|text| text.is_empty()) {
                println!("READ-ENDED");
                return;
            }
        }
        println!("STILL-ASKING");
    }

    /// A stdin that is closed or gone ends the prompt instead of making it spin forever.
    #[cfg(unix)]
    #[test]
    fn a_closed_stdin_ends_the_prompt() {
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(exe)
            .args([
                "--ignored",
                "--exact",
                "ui::prompt::terminal_tests::child_reads_a_closed_stdin",
                "--nocapture",
            ])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("READ-ENDED"),
            "the read never reported the closed input: {text}"
        );
    }

    /// A character split across two reads comes out whole (a paste over 1 KiB with a wide
    /// character on the boundary).
    #[test]
    fn a_character_split_across_reads_is_not_corrupted() {
        let mut tail = Vec::new();
        assert_eq!(
            Terminal::take(&mut tail, &[0x61, 0xce]),
            Some("a".to_owned())
        );
        assert_eq!(tail, vec![0xce]);
        assert_eq!(
            Terminal::take(&mut tail, &[0xa9, 0x7a, 0xf0, 0x9f]),
            Some("Ωz".to_owned())
        );
        assert_eq!(tail, vec![0xf0, 0x9f], "the emoji's first bytes wait");
        assert_eq!(
            Terminal::take(&mut tail, &[0x98, 0x80]),
            Some("😀".to_owned())
        );
        assert_eq!(tail, Vec::<u8>::new());
    }
}
