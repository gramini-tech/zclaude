//! A program spoken to over its pipes, one JSON message a line.

use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::process::{Child, ChildStdout};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender, unbounded_channel};

use super::inbox::{Inbox, Said};
use super::{McpError, locked};
use crate::model::lines;

/// Its input closes with this, which is how it is told to end.
pub struct Pipes {
    say: UnboundedSender<String>,
    inbox: Arc<Inbox>,
    /// The last it said on its error stream.
    complaint: Arc<Mutex<String>>,
}

impl Pipes {
    pub fn open(command: Command, inbox: Arc<Inbox>) -> Result<Self, McpError> {
        let mut child = tokio::process::Command::from(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| McpError::Gone(error.to_string()))?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(McpError::Gone("it has no pipes".to_owned()));
        };
        let (say, to_say) = unbounded_channel();
        let pipes = Self {
            complaint: Arc::default(),
            inbox: Arc::clone(&inbox),
            say,
        };
        tokio::spawn(lines::write(to_say, stdin));
        let complaint = Arc::clone(&pipes.complaint);
        tokio::spawn(lines::each(stderr, move |line| {
            // The keeper's own word about how it ended says less than the program's.
            if !line.starts_with("exit ") && !line.trim().is_empty() {
                *locked(&complaint) = line.chars().take(300).collect();
            }
            true
        }));
        tokio::spawn(heard(child, stdout, inbox, pipes.say.downgrade()));
        Ok(pipes)
    }

    pub fn say(&self, message: &Value) {
        // That it is gone is seen by whoever reads from it.
        let _ = self.say.send(message.to_string());
    }

    pub async fn ask(&self, id: u64, message: &Value) -> Said {
        let Some(answer) = self.inbox.wait(id) else {
            return Err(self.gone());
        };
        let _asked = Asked { pipes: self, id };
        self.say(message);
        answer.await.unwrap_or_else(|_| Err(self.gone()))
    }

    fn gone(&self) -> McpError {
        let why = locked(&self.complaint).clone();
        McpError::Gone(if why.is_empty() {
            "it ended".to_owned()
        } else {
            why
        })
    }
}

/// A question that the program has not answered yet. When nobody waits any more it hears so.
struct Asked<'a> {
    pipes: &'a Pipes,
    id: u64,
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        if self.pipes.inbox.forget(self.id) {
            self.pipes.say(&json!({
                "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": self.id },
            }));
        }
    }
}

/// Give everybody who waits what the program answers, until it ends.
async fn heard(
    mut child: Child,
    stdout: ChildStdout,
    inbox: Arc<Inbox>,
    say: WeakUnboundedSender<String>,
) {
    lines::each(stdout, |line| {
        for answer in inbox.take(line.as_bytes(), None) {
            if let Some(say) = say.upgrade() {
                let _ = say.send(answer.to_string());
            }
        }
        true
    })
    .await;
    inbox.close();
    let _ = child.wait().await;
}
