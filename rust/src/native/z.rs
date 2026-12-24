//! `z <tool> '<json>'`: the tools as commands, for the scripts that a session's shell runs. The
//! program under a second name sends the call to the session's worker and prints what comes back.
//! The worker listens on this machine only and answers who knows the word that it gave its own
//! commands.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cancel::Cancel;
use super::tools::{self, Cx};
use crate::session::block::say_all;
use crate::session::event::RunEnd;
use crate::session::ids::RequestId;

/// Where to reach the worker, as `port:word`.
pub const VAR: &str = "CDECK_Z";
/// A call is at most this long: whole files go through `edit`.
const CALL_MAX: u64 = 32 * 1024 * 1024;
/// How long a caller may take to say what it wants.
const PATIENCE: Duration = Duration::from_secs(10);
/// What a script does not need: it is a command already, and nobody can answer it.
const NOT_HERE: [&str; 2] = ["shell", "ask"];

#[derive(Serialize, Deserialize)]
struct Ask {
    word: String,
    tool: String,
    input: Value,
}

/// The worker's side, open as long as it is held.
pub struct Door {
    port: u16,
    word: String,
    is_closed: Arc<AtomicBool>,
    /// The folder with the program under its second name.
    names: PathBuf,
}

impl Door {
    /// Listen for the calls of this session's commands. Must be called within the runtime.
    /// `cancel` is always the running turn's.
    pub fn open(
        cx: Cx,
        cancel: Arc<Mutex<Cancel>>,
        program: &Path,
        folder: &Path,
    ) -> std::io::Result<Self> {
        let names = folder.join("bin");
        name_it(program, &names)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let door = Self {
            port: listener.local_addr()?.port(),
            word: RequestId::fresh().0,
            is_closed: Arc::default(),
            names,
        };
        let (word, is_closed) = (door.word.clone(), Arc::clone(&door.is_closed));
        let runtime = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if is_closed.load(Ordering::SeqCst) {
                    return;
                }
                let (mut cx, word, runtime) = (cx.clone(), word.clone(), runtime.clone());
                let now = cancel.lock().unwrap_or_else(PoisonError::into_inner);
                cx.cancel = now.clone();
                drop(now);
                std::thread::spawn(move || {
                    // Some tools reach out, which needs the runtime.
                    let _inside = runtime.enter();
                    if let Err(error) = serve(stream, &word, &cx) {
                        tracing::debug!(%error, "a call from a script was not answered");
                    }
                });
            }
        });
        Ok(door)
    }

    /// What the commands of the session need: a folder for their PATH, and the value of [`VAR`].
    #[must_use]
    pub fn vars(&self) -> (PathBuf, String) {
        (self.names.clone(), format!("{}:{}", self.port, self.word))
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.is_closed.store(true, Ordering::SeqCst);
        // The listener waits for a caller: be one.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
    }
}

/// Put `program` into `folder` as `z`.
fn name_it(program: &Path, folder: &Path) -> std::io::Result<()> {
    let name = folder.join(if cfg!(windows) { "z.exe" } else { "z" });
    std::fs::create_dir_all(folder)?;
    // It may be there from an earlier worker, and name a version that is gone.
    let _ = std::fs::remove_file(&name);
    #[cfg(unix)]
    return std::os::unix::fs::symlink(program, name);
    #[cfg(not(unix))]
    return std::fs::hard_link(program, name);
}

fn serve(mut stream: TcpStream, word: &str, cx: &Cx) -> std::io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    let mut line = String::new();
    BufReader::new((&stream).take(CALL_MAX)).read_line(&mut line)?;
    let Ok(ask) = serde_json::from_str::<Ask>(&line) else {
        return Ok(());
    };
    if ask.word != word {
        return Ok(());
    }
    let (is_ok, said) = answer(&ask, cx);
    stream.write_all(if is_ok { b"0" } else { b"1" })?;
    stream.write_all(said.as_bytes())?;
    stream.shutdown(Shutdown::Write)
}

fn answer(ask: &Ask, cx: &Cx) -> (bool, String) {
    let found = tools::find(&ask.tool).filter(|t| !NOT_HERE.contains(&t.name()));
    let Some(tool) = found else {
        let names: Vec<&str> = tools::all()
            .iter()
            .map(|t| t.name())
            .filter(|n| !NOT_HERE.contains(n))
            .collect();
        return (
            false,
            format!(
                "There is no {:?} here. There is {}.",
                ask.tool,
                names.join(", ")
            ),
        );
    };
    let done = cx.gate.perform(tool, None, &ask.input, cx);
    (done.how == RunEnd::Ok, say_all(&done.shown))
}

/// Whether this process was started as `z` by a session's command.
#[must_use]
pub fn is_meant(program: Option<&OsStr>) -> bool {
    program
        .and_then(|p| Path::new(p).file_stem())
        .is_some_and(|name| name == "z")
        && std::env::var_os(VAR).is_some()
}

/// `z <tool> ['<json>']`; without the JSON, or with `-`, it is read from the input.
pub fn main(args: &[OsString]) -> ExitCode {
    let mut out = std::io::stdout();
    match call(args) {
        Ok((is_ok, said)) => {
            let _ = out.write_all(&said);
            if !said.ends_with(b"\n") {
                let _ = out.write_all(b"\n");
            }
            if is_ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(why) => {
            let _ = writeln!(std::io::stderr(), "z: {why}");
            ExitCode::from(2)
        }
    }
}

fn call(args: &[OsString]) -> Result<(bool, Vec<u8>), String> {
    let usage = || "usage: z <tool> '<json>', or the JSON on its input".to_owned();
    let (tool, input) = match args {
        [tool] => (tool, None),
        [tool, input] if input == "-" => (tool, None),
        [tool, input] => (tool, Some(input.to_string_lossy().into_owned())),
        _ => return Err(usage()),
    };
    let input = match input {
        Some(input) => input,
        None => std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())?,
    };
    let input = serde_json::from_str(&input).map_err(|e| format!("the input is no JSON: {e}"))?;
    let at = std::env::var(VAR).map_err(|_| "it works only in a session's commands".to_owned())?;
    send(&at, &tool.to_string_lossy(), input)
        .map_err(|e| format!("the session does not answer: {e}"))
}

fn send(at: &str, tool: &str, input: Value) -> std::io::Result<(bool, Vec<u8>)> {
    let bad = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_owned());
    let (port, word) = at.split_once(':').ok_or_else(|| bad("no address"))?;
    let port: u16 = port.parse().map_err(|_| bad("no address"))?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    let ask = Ask {
        word: word.to_owned(),
        tool: tool.to_owned(),
        input,
    };
    let mut line = serde_json::to_vec(&ask)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut said = Vec::new();
    stream.read_to_end(&mut said)?;
    match said.split_first() {
        Some((first, said)) => Ok((*first == b'0', said.to_vec())),
        None => Err(bad("it said nothing")),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use serde_json::json;

    use super::super::tools::testkit::cx;
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_reaches_the_tools_of_its_session_and_nobody_else_does() {
        let (dir, cx) = cx();
        let door =
            Door::open(cx.clone(), Arc::default(), Path::new("/bin/ls"), dir.path()).unwrap();
        let (names, at) = door.vars();
        assert_eq!(
            std::fs::read_link(names.join("z")).unwrap(),
            Path::new("/bin/ls")
        );
        let edit = json!({"changes":[{"path":"a","create":"x\n"}]});
        assert!(send(&at, "edit", edit).unwrap().0);
        assert_eq!(std::fs::read_to_string(cx.cwd.join("a")).unwrap(), "x\n");
        let (is_ok, said) = send(&at, "look", json!({"ops":[{"read":{"path":"a"}}]})).unwrap();
        assert!(is_ok && String::from_utf8(said).unwrap().contains('x'));
        assert!(
            !send(&at, "look", json!({"ops":[{"read":{"path":"b"}}]}))
                .unwrap()
                .0
        );
        let (is_ok, said) = send(&at, "shell", json!({"run":"true"})).unwrap();
        assert!(!is_ok && String::from_utf8(said).unwrap().contains("look, edit"));
        let (port, _) = at.split_once(':').unwrap();
        assert!(send(&format!("{port}:guess"), "look", json!({})).is_err());
        drop(door);
        std::thread::sleep(Duration::from_millis(50));
        assert!(send(&at, "look", json!({})).is_err());
    }
}
