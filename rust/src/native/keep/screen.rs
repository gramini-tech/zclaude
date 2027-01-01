//! A command in a terminal of its own: what it draws goes to the output as it comes, and what comes
//! through the pipe is typed.

use std::ffi::OsString;
use std::io::{Read, Result, Write};
use std::sync::{Mutex, PoisonError};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::Duration;

use portable_pty::CommandBuilder;

use super::Kept;
use super::pty::{Answers, Keyboard, Opened, open, size};
use crate::native::screen::{COLS, ROWS, blank};

/// How long the last of the output may take to come once the command has ended.
const REST: Duration = Duration::from_millis(500);
const LOOK: Duration = Duration::from_millis(20);

/// Start `command` in a terminal, wait for its end, and give its process and its exit code.
pub(super) fn run(
    command: &[OsString],
    kept: &Mutex<Kept>,
    out: impl Write + Send + 'static,
) -> Result<(u32, i32)> {
    let Opened {
        mut child,
        keyboard,
        drawn,
        master,
    } = {
        // The end of the pipe waits until there is something to end.
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        let opened = open(here(command), size(COLS, ROWS))?;
        kept.begin(opened.leader(), Some(Box::new(opened.keyboard.clone())));
        opened
    };
    let drawn = draw(drawn, keyboard, out);
    let leader = child.process_id().unwrap_or_default();
    let status = child.wait();
    finish(&drawn);
    drop(master);
    let code = status?.exit_code();
    Ok((leader, i32::try_from(code).unwrap_or(-1)))
}

/// The command as it is started in this folder.
fn here(command: &[OsString]) -> CommandBuilder {
    let mut builder = CommandBuilder::from_argv(command.to_vec());
    builder.cwd(std::env::current_dir().unwrap_or_default());
    builder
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
    use std::sync::Arc;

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
