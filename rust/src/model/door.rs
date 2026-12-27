//! The way back to a process of ours for the programs that it started: it listens on this machine
//! only, and answers who knows the word that it gave them. One call is one line of JSON; the
//! answer is what comes until the end.

use std::io::{Read as _, Write as _};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{AbortHandle, JoinSet};

/// A call is at most this long.
const CALL_MAX: u64 = 32 * 1024 * 1024;
/// How long a caller may take to say what it wants.
const PATIENCE: Duration = Duration::from_secs(10);
/// How long it waits when the system has no room for one more caller.
const BREATH: Duration = Duration::from_millis(50);

#[derive(Serialize, Deserialize)]
struct Knock {
    word: String,
    what: Value,
}

/// Open as long as it is held, and so are the calls that came in by it.
#[derive(Debug)]
pub struct Door {
    port: u16,
    word: String,
    listening: AbortHandle,
}

impl Door {
    /// Each call is `heard` in a task of its own, with the way to answer it. Must be called within
    /// a runtime.
    pub fn open<F>(
        heard: impl Fn(Value, TcpStream) -> F + Send + Sync + 'static,
    ) -> std::io::Result<Self>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let word = crate::session::ids::RequestId::fresh().0;
        let listening = listen(
            TcpListener::from_std(listener)?,
            word.clone(),
            Arc::new(heard),
        );
        Ok(Self {
            port,
            word,
            listening: tokio::spawn(listening).abort_handle(),
        })
    }

    /// `port:word`, for the one variable that says where it is.
    #[must_use]
    pub fn address(&self) -> String {
        format!("{}:{}", self.port, self.word)
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

async fn listen<H, F>(listener: TcpListener, word: String, heard: Arc<H>)
where
    H: Fn(Value, TcpStream) -> F + Send + Sync + 'static,
    F: Future<Output = ()> + Send + 'static,
{
    let mut calls = JoinSet::new();
    loop {
        tokio::select! {
            caller = listener.accept() => match caller {
                Ok((mut stream, _)) => {
                    let (word, heard) = (word.clone(), Arc::clone(&heard));
                    calls.spawn(async move {
                        let said = tokio::time::timeout(PATIENCE, asked(&mut stream, &word));
                        if let Ok(Some(what)) = said.await {
                            heard(what, stream).await;
                        }
                    });
                }
                Err(_) => tokio::time::sleep(BREATH).await,
            },
            Some(_) = calls.join_next() => {}
        }
    }
}

async fn asked(stream: &mut TcpStream, word: &str) -> Option<Value> {
    let mut line = String::new();
    let mut from = BufReader::new(stream.take(CALL_MAX));
    from.read_line(&mut line).await.ok()?;
    let knock: Knock = serde_json::from_str(&line).ok()?;
    (knock.word == word).then_some(knock.what)
}

/// Say `what` at the door `at`, and wait for all of the answer: for a program that does only this.
pub fn call(at: &str, what: Value) -> std::io::Result<Vec<u8>> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "no address");
    let (port, word) = at.split_once(':').ok_or_else(bad)?;
    let port: u16 = port.parse().map_err(|_| bad())?;
    let mut stream = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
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
