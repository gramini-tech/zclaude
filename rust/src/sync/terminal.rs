//! Reading from the terminal in a way another thread can stop: a passphrase typed
//! without echo, a line, a yes or no. Reads poll the descriptor in short steps so a
//! prompt that lost its race (the approval arrived first) ends at once and leaves the
//! terminal as it was; Ctrl-C while typing a passphrase is read as a key, so the
//! echo is always restored.

use std::sync::atomic::{AtomicBool, Ordering};

/// The person pressed Ctrl-C.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupted;

/// Bytes read from the descriptor and not yet used, shared by the prompts of one command.
#[derive(Default)]
pub struct Input {
    pending: Vec<u8>,
    ended: bool,
}

#[cfg(unix)]
mod platform {
    use std::io::{IsTerminal as _, Write as _};
    use std::os::fd::AsFd as _;
    use std::sync::atomic::{AtomicBool, Ordering};

    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use nix::sys::termios::{
        LocalFlags, SetArg, SpecialCharacterIndices, Termios, tcgetattr, tcsetattr,
    };

    use super::Input;

    /// Wait up to 100 ms for the descriptor, then read what is there. `None`: nothing yet, or the end.
    pub fn read_some(input: &mut Input, abort: &AtomicBool) -> Option<Vec<u8>> {
        let stdin = std::io::stdin();
        while !abort.load(Ordering::Relaxed) {
            let mut fds = [PollFd::new(stdin.as_fd(), PollFlags::POLLIN)];
            match poll(&mut fds, PollTimeout::from(100_u16)) {
                Ok(0) | Err(_) => {}
                Ok(_) => {
                    let mut buffer = [0_u8; 256];
                    return match nix::unistd::read(&stdin, &mut buffer) {
                        Ok(n) if n > 0 => buffer.get(..n).map(<[u8]>::to_vec),
                        _ => {
                            input.ended = true;
                            None
                        }
                    };
                }
            }
        }
        None
    }

    pub fn is_tty() -> bool {
        std::io::stdin().is_terminal()
    }

    /// The terminal as it was, put back when this drops.
    pub struct Quiet(Option<Termios>);

    impl Quiet {
        /// No echo, no line editing, no signal keys; `None` where stdin is not a terminal.
        pub fn start() -> Self {
            let stdin = std::io::stdin();
            let saved = tcgetattr(&stdin).ok();
            if let Some(saved) = &saved {
                let mut raw = saved.clone();
                raw.local_flags
                    .remove(LocalFlags::ECHO | LocalFlags::ICANON | LocalFlags::ISIG);
                for (index, value) in [
                    (SpecialCharacterIndices::VMIN as usize, 1),
                    (SpecialCharacterIndices::VTIME as usize, 0),
                ] {
                    if let Some(slot) = raw.control_chars.get_mut(index) {
                        *slot = value;
                    }
                }
                let _ = tcsetattr(&stdin, SetArg::TCSANOW, &raw);
            }
            Self(saved)
        }
    }

    impl Drop for Quiet {
        fn drop(&mut self) {
            if let Some(saved) = &self.0 {
                let _ = tcsetattr(std::io::stdin(), SetArg::TCSANOW, saved);
            }
        }
    }

    pub fn prompt(text: &str) {
        let mut err = std::io::stderr();
        let _ = write!(err, "{text}");
        let _ = err.flush();
    }
}

#[cfg(not(unix))]
mod platform {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::Input;
    use crate::ui::terminal::{RawMode, typed};

    /// Wait for input in short steps, so that `abort` ends the wait.
    pub fn read_some(input: &mut Input, abort: &AtomicBool) -> Option<Vec<u8>> {
        while !abort.load(Ordering::Relaxed) {
            match typed(Some(Duration::from_millis(100))) {
                None => {}
                Some(bytes) if bytes.is_empty() => {
                    input.ended = true;
                    return None;
                }
                Some(bytes) => return Some(bytes),
            }
        }
        None
    }

    pub fn is_tty() -> bool {
        RawMode::is_terminal()
    }

    /// The console without echo, put back when this drops.
    pub struct Quiet(#[allow(dead_code)] Option<RawMode>);

    impl Quiet {
        pub fn start() -> Self {
            Self(RawMode::for_prompt().ok())
        }
    }

    pub fn prompt(text: &str) {
        eprint!("{text}");
    }
}

impl Input {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The next line (without its newline), or `None` when `abort` fired or the input ended.
    pub fn line(&mut self, abort: &AtomicBool) -> Option<String> {
        loop {
            if let Some(at) = self.pending.iter().position(|b| *b == b'\n') {
                let rest = self.pending.split_off(at + 1);
                let line = std::mem::replace(&mut self.pending, rest);
                let text = String::from_utf8_lossy(line.get(..at).unwrap_or_default()).into_owned();
                return Some(text.trim_end_matches('\r').to_owned());
            }
            if self.ended || abort.load(Ordering::Relaxed) {
                return None;
            }
            let chunk = platform::read_some(self, abort)?;
            self.pending.extend(chunk);
        }
    }

    /// A secret typed without echo (a dot per character), ended by Enter.
    pub fn secret(
        &mut self,
        prompt: &str,
        abort: &AtomicBool,
    ) -> Result<Option<String>, Interrupted> {
        platform::prompt(&format!("{prompt}: "));
        if !platform::is_tty() {
            return Ok(self.line(abort));
        }
        let _quiet = platform::Quiet::start();
        let mut typed: Vec<u8> = Vec::new();
        let outcome = loop {
            if self.pending.is_empty() {
                match platform::read_some(self, abort) {
                    Some(chunk) => self.pending.extend(chunk),
                    None => break Ok(None),
                }
            }
            let bytes = std::mem::take(&mut self.pending);
            let mut done = None;
            for (at, byte) in bytes.iter().enumerate() {
                match byte {
                    b'\r' | b'\n' => {
                        self.pending = bytes.get(at + 1..).unwrap_or_default().to_vec();
                        done = Some(Ok(Some(String::from_utf8_lossy(&typed).into_owned())));
                        break;
                    }
                    3 => {
                        done = Some(Err(Interrupted));
                        break;
                    }
                    4 if typed.is_empty() => {
                        done = Some(Ok(None));
                        break;
                    }
                    8 | 127 => {
                        while typed.pop().is_some_and(|b| b & 0xC0 == 0x80) {}
                        platform::prompt("\u{8} \u{8}");
                    }
                    // Escape sequences (arrow keys) and other controls are not part of the secret.
                    b if *b < 32 => {}
                    b => {
                        if b & 0xC0 != 0x80 {
                            platform::prompt("•");
                        }
                        typed.push(*b);
                    }
                }
            }
            if let Some(result) = done {
                break result;
            }
        };
        platform::prompt("\n");
        outcome
    }
}

#[cfg(test)]
mod terminal_tests;
