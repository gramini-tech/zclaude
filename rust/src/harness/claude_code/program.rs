//! Claude Code as a process that is spoken to: how it is started, and lines in and out.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;
use tokio::process::Child;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::Harness;
use crate::model::lines;

/// Lines of its standard error that a fault may quote.
const LAST_WORDS: usize = 10;

/// The last lines of its standard error.
pub type LastWords = Arc<Mutex<VecDeque<String>>>;

/// The running program: lines in, lines out.
pub struct Program {
    say: UnboundedSender<String>,
    pub heard: UnboundedReceiver<String>,
    last_words: LastWords,
}

impl Program {
    /// One that runs elsewhere.
    pub(crate) const fn of(
        say: UnboundedSender<String>,
        heard: UnboundedReceiver<String>,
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
        self,
        mut to: impl FnMut(Result<String, String>) + Send + 'static,
    ) -> UnboundedSender<String> {
        let (mut heard, last_words) = (self.heard, self.last_words);
        tokio::spawn(async move {
            while let Some(line) = heard.recv().await {
                to(Ok(line));
            }
            to(Err(said(&last_words)));
        });
        self.say
    }

    pub fn start(command: Command) -> std::io::Result<Self> {
        let mut child = tokio::process::Command::from(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (say, to_say) = unbounded_channel();
        let (hear, heard) = unbounded_channel();
        let last_words = LastWords::default();
        if let Some(stdin) = child.stdin.take() {
            tokio::spawn(lines::write(to_say, stdin));
        }
        tokio::spawn(hear_out(child, hear, Arc::clone(&last_words)));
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

/// Pass on what it says until it ends. Its last words are all there before its end is told.
async fn hear_out(mut child: Child, hear: UnboundedSender<String>, last_words: LastWords) {
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let words = async {
        let Some(stderr) = stderr else { return };
        lines::each(stderr, |line| {
            let mut words = last_words.lock().unwrap_or_else(PoisonError::into_inner);
            if words.len() == LAST_WORDS {
                words.pop_front();
            }
            words.push_back(line);
            true
        })
        .await;
    };
    let lines = async {
        if let Some(stdout) = stdout {
            lines::each(stdout, |line| hear.send(line).is_ok()).await;
        }
        child.wait().await
    };
    if let (Err(error), ()) = tokio::join!(lines, words) {
        tracing::warn!(%error, "the harness's process could not be waited for");
    }
}

fn said(last_words: &LastWords) -> String {
    let words = last_words.lock().unwrap_or_else(PoisonError::into_inner);
    let words = words
        .iter()
        .filter(|line| !line.starts_with("exit ") && !line.trim().is_empty());
    words.cloned().collect::<Vec<_>>().join("\n")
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
