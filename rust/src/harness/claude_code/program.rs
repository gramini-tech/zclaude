//! Claude Code as a process that is spoken to: how it is started, and lines in and out.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use tokio::sync::mpsc;

use super::Harness;

/// Lines of its standard error that a fault may quote.
const LAST_WORDS: usize = 10;

/// The last lines of its standard error.
pub type LastWords = Arc<Mutex<VecDeque<String>>>;

/// The running program: lines in, lines out.
pub struct Program {
    say: std::sync::mpsc::Sender<String>,
    pub heard: mpsc::UnboundedReceiver<String>,
    last_words: LastWords,
}

impl Program {
    /// One that runs elsewhere.
    pub(crate) const fn of(
        say: std::sync::mpsc::Sender<String>,
        heard: mpsc::UnboundedReceiver<String>,
        last_words: LastWords,
    ) -> Self {
        Self {
            say,
            heard,
            last_words,
        }
    }

    /// Give `to` each line that it says, and its last words when it has ended. It ends when what is
    /// given back is dropped.
    pub(crate) fn said_by(
        mut self,
        mut to: impl FnMut(Result<String, String>) + Send + 'static,
    ) -> std::sync::mpsc::Sender<String> {
        let say = self.say.clone();
        std::thread::spawn(move || {
            // Only the one given back keeps it alive.
            let words = Arc::clone(&self.last_words);
            drop(std::mem::replace(
                &mut self.say,
                std::sync::mpsc::channel().0,
            ));
            while let Some(line) = self.heard.blocking_recv() {
                to(Ok(line));
            }
            to(Err(said(&words)));
        });
        say
    }

    pub fn start(command: &mut Command) -> std::io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (say, to_say) = std::sync::mpsc::channel::<String>();
        let (hear, heard) = mpsc::unbounded_channel();
        let last_words = LastWords::default();
        let (stdin, stdout, stderr) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take());
        // Of its own, so that a program that is slow to read holds up nothing that it says.
        std::thread::spawn(move || {
            let Some(mut stdin) = stdin else { return };
            for line in to_say {
                if stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.write_all(b"\n"))
                    .is_err()
                {
                    return;
                }
            }
        });
        let words = Arc::clone(&last_words);
        let errors = std::thread::spawn(move || {
            for line in stderr
                .into_iter()
                .flat_map(|e| BufReader::new(e).lines())
                .map_while(Result::ok)
            {
                let mut words = words.lock().unwrap_or_else(PoisonError::into_inner);
                if words.len() == LAST_WORDS {
                    words.pop_front();
                }
                words.push_back(line);
            }
        });
        std::thread::spawn(move || {
            for line in stdout
                .into_iter()
                .flat_map(|o| BufReader::new(o).lines())
                .map_while(Result::ok)
            {
                if hear.send(line).is_err() {
                    break;
                }
            }
            reap(child);
            // Its last words are all there before its end is told.
            let _ = errors.join();
            drop(hear);
        });
        Ok(Self {
            say,
            heard,
            last_words,
        })
    }

    pub fn say(&self, line: &Value) {
        // A program that is gone is noticed by its output's end.
        let _ = self.say.send(line.to_string());
    }

    pub fn last_words(&self) -> String {
        said(&self.last_words)
    }
}

fn said(last_words: &LastWords) -> String {
    let words = last_words.lock().unwrap_or_else(PoisonError::into_inner);
    let words = words
        .iter()
        .filter(|line| !line.starts_with("exit ") && !line.trim().is_empty());
    words.cloned().collect::<Vec<_>>().join("\n")
}

fn reap(mut child: Child) {
    if let Err(error) = child.wait() {
        tracing::warn!(%error, "the harness's process could not be waited for");
    }
}

/// It speaks in lines, both ways.
pub const STREAMS: [&str; 7] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--include-partial-messages",
];

/// `cdeck keep` ends whatever Claude Code starts, and `cdeck` starts it on the session's account:
/// the one launch path, whoever launches.
pub fn through(cdeck: &Path, profile: Option<&str>) -> Vec<OsString> {
    let mut all: Vec<OsString> = vec!["keep".into(), "--talk".into(), "--".into(), cdeck.into()];
    match profile {
        Some(profile) => {
            // Whatever the account is set to run on: this is that program's own start.
            let on = Harness::id(&super::ClaudeCode);
            all.extend(
                [
                    "--quiet",
                    "--no-banner",
                    "--on",
                    on,
                    "--account",
                    profile,
                    "--",
                ]
                .map(Into::into),
            );
        }
        None => all.extend(["exec", "--"].map(Into::into)),
    }
    all
}
