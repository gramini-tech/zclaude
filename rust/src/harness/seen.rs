//! A session's log with the lines of another harness's record in the places where the log points
//! to them. Whoever reads a session reads it through this, and never knows whose words it holds.

use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};

use super::Harness;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::event::{Body, Event, Opened};

/// What every pointing line of a log holds.
const SEEN: &[u8] = b"\"event\":\"seen\"";

pub struct Seen {
    harness: Option<&'static dyn Harness>,
    file: Option<File>,
    opened: Opened,
    home: Home,
    env: Env,
}

impl Seen {
    #[must_use]
    pub fn of(opened: Opened, home: Home) -> Self {
        Self {
            harness: super::find(&opened.harness),
            file: None,
            opened,
            home,
            env: Env::process(),
        }
    }

    /// Look for the record as somebody with these variables would.
    #[cfg(test)]
    pub fn look_in(&mut self, env: Env) {
        self.env = env;
    }

    /// A line of the log, with what it points to in its place. A line whose record is gone stays
    /// as it is: that something happened there is still true.
    #[must_use]
    pub fn line(&mut self, line: Vec<u8>) -> Vec<u8> {
        if !line.windows(SEEN.len()).any(|w| w == SEEN) {
            return line;
        }
        let Ok(event) = serde_json::from_slice::<Event>(&line) else {
            return line;
        };
        serde_json::to_vec(&self.event(event)).unwrap_or(line)
    }

    #[must_use]
    pub fn event(&mut self, event: Event) -> Event {
        let Body::Seen { from, len } = event.body else {
            return event;
        };
        match self.read(from, len) {
            Some(body) => Event { body, ..event },
            None => event,
        }
    }

    fn read(&mut self, from: u64, len: u32) -> Option<Body> {
        let harness = self.harness?;
        if self.file.is_none() {
            let path = harness.transcript(&self.opened, &self.home, &self.env)?;
            self.file = Some(File::open(path).ok()?);
        }
        let file = self.file.as_mut()?;
        let mut line = Vec::new();
        file.seek(SeekFrom::Start(from)).ok()?;
        file.take(u64::from(len)).read_to_end(&mut line).ok()?;
        harness.meaning(&line)
    }
}
