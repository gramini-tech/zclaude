//! The way back to a process of ours for the programs that it started: it listens on this machine
//! only, and answers who knows the word that it gave them. One call is one line of JSON; the
//! answer is what comes until the end.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A call is at most this long.
const CALL_MAX: u64 = 32 * 1024 * 1024;
/// How long a caller may take to say what it wants.
const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
struct Knock {
    word: String,
    what: Value,
}

/// Open as long as it is held.
#[derive(Debug)]
pub struct Door {
    port: u16,
    word: String,
    is_closed: Arc<AtomicBool>,
}

impl Door {
    /// Each call is `heard` on a thread of its own, with the way to answer it.
    pub fn open(heard: impl Fn(Value, TcpStream) + Send + Sync + 'static) -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let door = Self {
            port: listener.local_addr()?.port(),
            word: crate::session::ids::RequestId::fresh().0,
            is_closed: Arc::default(),
        };
        let (word, is_closed) = (door.word.clone(), Arc::clone(&door.is_closed));
        let heard = Arc::new(heard);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if is_closed.load(Ordering::SeqCst) {
                    return;
                }
                let (word, heard) = (word.clone(), Arc::clone(&heard));
                std::thread::spawn(move || {
                    if let Some(what) = listen(&stream, &word) {
                        heard(what, stream);
                    }
                });
            }
        });
        Ok(door)
    }

    /// `port:word`, for the one variable that says where it is.
    #[must_use]
    pub fn address(&self) -> String {
        format!("{}:{}", self.port, self.word)
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.is_closed.store(true, Ordering::SeqCst);
        // The listener waits for a caller: be one.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
    }
}

fn listen(stream: &TcpStream, word: &str) -> Option<Value> {
    stream.set_read_timeout(Some(PATIENCE)).ok()?;
    let mut line = String::new();
    BufReader::new(stream.take(CALL_MAX))
        .read_line(&mut line)
        .ok()?;
    let knock: Knock = serde_json::from_str(&line).ok()?;
    (knock.word == word).then_some(knock.what)
}

/// Say `what` at the door `at`, and wait for all of the answer.
pub fn call(at: &str, what: Value) -> std::io::Result<Vec<u8>> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "no address");
    let (port, word) = at.split_once(':').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    let mut line = serde_json::to_vec(&Knock {
        word: word.to_owned(),
        what,
    })?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut said = Vec::new();
    stream.read_to_end(&mut said)?;
    Ok(said)
}
