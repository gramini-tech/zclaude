//! `z <tool> '<json>'`: the tools as commands, for the scripts that a session's shell runs. The
//! program under a second name sends the call to the session's worker and prints what comes back.
//! The worker listens on this machine only and answers who knows the word that it gave its own
//! commands.

use std::ffi::{OsStr, OsString};
use std::io::Write as _;
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cancel::Cancel;
use super::tools::{self, Cx};
use crate::model::door;
use crate::session::block::say_all;
use crate::session::event::RunEnd;

/// Where to reach the worker (see [`door::Door`]).
pub const VAR: &str = "CDECK_Z";
/// What a script does not need: it is a command already, and nobody can answer it.
const NOT_HERE: [&str; 2] = ["shell", "ask"];

#[derive(Serialize, Deserialize)]
struct Ask {
    tool: String,
    input: Value,
}

/// The worker's side, open as long as it is held.
pub struct Door {
    door: door::Door,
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
        let runtime = tokio::runtime::Handle::current();
        let door = door::Door::open(move |what, stream| {
            let mut cx = cx.clone();
            let now = cancel.lock().unwrap_or_else(PoisonError::into_inner);
            cx.cancel = now.clone();
            drop(now);
            // Some tools reach out, which needs the runtime.
            let _inside = runtime.enter();
            if let Err(error) = serve(what, stream, &cx) {
                tracing::debug!(%error, "a call from a script was not answered");
            }
        })?;
        Ok(Self { door, names })
    }

    /// What the commands of the session need: a folder for their PATH, and the value of [`VAR`].
    #[must_use]
    pub fn vars(&self) -> (PathBuf, String) {
        (self.names.clone(), self.door.address())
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

fn serve(what: Value, mut stream: TcpStream, cx: &Cx) -> std::io::Result<()> {
    let (is_ok, said) = answer(&serde_json::from_value(what)?, cx);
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
    let ask = Ask {
        tool: tool.to_owned(),
        input,
    };
    let said = door::call(at, serde_json::to_value(ask)?)?;
    match said.split_first() {
        Some((first, said)) => Ok((*first == b'0', said.to_vec())),
        None => Err(std::io::Error::other("it said nothing")),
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
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(send(&at, "look", json!({})).is_err());
    }
}
