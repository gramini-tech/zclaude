//! A program in a terminal of its own: the one place that opens one.

use std::io::{Error, Read, Result, Write};
use std::sync::{Arc, Mutex, PoisonError};

use portable_pty::{Child, CommandBuilder, MasterPty, PtyPair, PtySize, native_pty_system};

/// The terminal's keyboard: the person's side of it types there, and the terminal itself answers what
/// programs ask it.
#[derive(Clone)]
pub struct Keyboard(Arc<Mutex<Box<dyn Write + Send>>>);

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
pub struct Answers(pub Vec<u8>);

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

/// A program at work in its terminal.
pub struct Opened {
    pub child: Box<dyn Child + Send + Sync>,
    pub keyboard: Keyboard,
    pub drawn: Box<dyn Read + Send>,
    /// The terminal itself, which has a size and a name.
    pub master: Box<dyn MasterPty + Send>,
}

impl Opened {
    /// The process that leads all that runs there.
    #[must_use]
    pub fn leader(&self) -> u32 {
        self.child.process_id().unwrap_or_default()
    }
}

#[must_use]
pub const fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Start `command` in a terminal of this size.
pub fn open(command: CommandBuilder, size: PtySize) -> Result<Opened> {
    let opened = native_pty_system().openpty(size);
    // The end of the program is the end of what is read only when nobody else holds its side.
    let PtyPair { master, slave } = opened.map_err(Error::other)?;
    let keyboard = master.take_writer().map_err(Error::other)?;
    Ok(Opened {
        drawn: master.try_clone_reader().map_err(Error::other)?,
        keyboard: Keyboard(Arc::new(Mutex::new(keyboard))),
        child: slave.spawn_command(command).map_err(Error::other)?,
        master,
    })
}
