//! A command in a terminal of its own: what it draws goes to the output as it comes, and what comes
//! through the pipe is typed.

use std::ffi::OsString;
use std::io::{Error, Read, Result, Write};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::Duration;

use portable_pty::{Child, CommandBuilder, PtyPair, PtySize, native_pty_system};

use super::Kept;
use crate::native::screen::{COLS, ROWS, blank};

/// How long the last of the output may take to come once the command has ended.
const REST: Duration = Duration::from_millis(500);
const LOOK: Duration = Duration::from_millis(20);

/// The terminal's keyboard: the person's side of it types there, and the terminal itself answers what
/// programs ask it.
#[derive(Clone)]
struct Keyboard(Arc<Mutex<Box<dyn Write + Send>>>);

impl Write for Keyboard {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        let mut to = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        to.write_all(bytes)?;
        to.flush().map(|()| bytes.len())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// What a program has asked the terminal, answered. One that gets no answer waits, or thinks that it
/// has no terminal.
#[derive(Default)]
struct Answers(Vec<u8>);

impl vt100::Callbacks for Answers {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        _: Option<u8>,
        params: &[&[u16]],
        what: char,
    ) {
        let asked = params.first().and_then(|param| param.first());
        let answer = match (first, asked, what) {
            (None, Some(6), 'n') => {
                let (row, col) = screen.cursor_position();
                format!("\x1b[{};{}R", row + 1, col + 1)
            }
            (None, Some(5), 'n') => "\x1b[0n".to_owned(),
            (None, _, 'c') => "\x1b[?62;22c".to_owned(),
            _ => return,
        };
        self.0.extend_from_slice(answer.as_bytes());
    }
}

/// Start `command` in a terminal, wait for its end, and give its process and its exit code.
pub(super) fn run(
    command: &[OsString],
    kept: &Mutex<Kept>,
    out: impl Write + Send + 'static,
) -> Result<(u32, i32)> {
    let PtyPair { master, slave } = opened().map_err(Error::other)?;
    let keyboard = master.take_writer().map_err(Error::other)?;
    let keyboard = Keyboard(Arc::new(Mutex::new(keyboard)));
    let screen = master.try_clone_reader().map_err(Error::other)?;
    let drawn = draw(screen, keyboard.clone(), out);
    let mut child = {
        // The end of the pipe waits until there is something to end.
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        let child = slave.spawn_command(here(command)).map_err(Error::other)?;
        kept.begin(leader(&*child), Some(Box::new(keyboard)));
        child
    };
    // The end of the program is the end of what is read only when nobody else holds its side.
    drop(slave);
    let status = child.wait();
    finish(&drawn);
    let code = status?.exit_code();
    Ok((leader(&*child), i32::try_from(code).unwrap_or(-1)))
}

fn opened() -> std::result::Result<PtyPair, impl Into<Box<dyn std::error::Error + Send + Sync>>> {
    native_pty_system().openpty(PtySize {
        rows: ROWS,
        cols: COLS,
        pixel_width: 0,
        pixel_height: 0,
    })
}

/// The command as it is started in this folder.
fn here(command: &[OsString]) -> CommandBuilder {
    let mut builder = CommandBuilder::from_argv(command.to_vec());
    builder.cwd(std::env::current_dir().unwrap_or_default());
    builder
}

fn leader(child: &dyn Child) -> u32 {
    child.process_id().unwrap_or_default()
}

/// Wait a moment for the last of the output.
fn finish(drawn: &JoinHandle<()>) {
    let looks = REST.as_millis() / LOOK.as_millis();
    let _ = (0..looks).find(|_| {
        sleep(LOOK);
        drawn.is_finished()
    });
}

/// Pass on what is drawn, and answer what the program asks its terminal.
fn draw(
    mut from: Box<dyn Read + Send>,
    mut keyboard: Keyboard,
    mut out: impl Write + Send + 'static,
) -> JoinHandle<()> {
    spawn(move || {
        let mut terminal = blank(Answers::default());
        let mut piece = [0u8; 16 * 1024];
        // On Linux the end of the program is an error here.
        while let Ok(n @ 1..) = from.read(&mut piece) {
            let piece = piece.get(..n).unwrap_or_default();
            let passed_on = out.write_all(piece).and_then(|()| out.flush());
            terminal.process(piece);
            let answers = std::mem::take(&mut terminal.callbacks_mut().0);
            let _ = keyboard.write_all(&answers);
            if passed_on.is_err() {
                break;
            }
        }
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::native::screen::shown;

    /// Output that a test reads.
    #[derive(Clone, Default)]
    struct Paper(Arc<Mutex<Vec<u8>>>);

    impl Write for Paper {
        fn write(&mut self, bytes: &[u8]) -> Result<usize> {
            let mut paper = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            paper.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_program_has_a_terminal_that_hears_keys_and_answers() {
        // It asks where the cursor is, and reads the answer up to its last letter.
        let script = "stty size; printf 'ab\\033[6n'; stty -echo -icanon; \
                      IFS=';' read -r -d R _ column; echo \"/$column/\"; read -r key; echo \"got $key\"; exit 3";
        let command: Vec<OsString> = ["bash", "-c", script].map(OsString::from).into();
        let (kept, paper) = (Mutex::new(Kept::default()), Paper::default());
        let kept = Arc::new(kept);
        let typist = Arc::clone(&kept);
        let seen = paper.clone();
        spawn(move || {
            while !shown(&seen.0.lock().unwrap()).contains("/3/") {
                sleep(LOOK);
            }
            typist.lock().unwrap().hand_on(b"yes\r");
        });
        let (leader, code) = run(&command, &kept, paper.clone()).unwrap();
        let drawn = shown(&paper.0.lock().unwrap());
        assert!(leader > 1);
        assert_eq!(code, 3, "{drawn}");
        assert!(drawn.contains(&format!("{ROWS} {COLS}")), "{drawn}");
        assert!(drawn.contains("got yes"), "{drawn}");
    }
}
