//! What a harness that is not ours calls of cdeck: its session speaks to the fleet through the
//! process that keeps its log. The harness starts `cdeck mcp fleet` as a server of tools, and that
//! passes each call on to the door that one variable names.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;

use crate::model::door::{self, Door};
use crate::native::mcp::{How, Server};
use crate::native::speaker::offers;

/// Says to our programs in a harness where its session's process is.
pub const VAR: &str = "CDECK_SEAT";
/// Set by a worker that starts Claude Code: the session it does so for.
pub const SESSION: &str = "CDECK_SESSION";
/// And what it asks for, where that is no turn of the session's own.
pub const WHY: &str = "CDECK_WHY";
/// The kind of session that its requests come from, where another one has started that session.
pub const AGENT: &str = "CDECK_AGENT";
/// The server's name. A person's own is hardly called so.
pub const SERVER: &str = "cdeck-fleet";
/// What starts it, after the program.
pub const VERB: [&str; 2] = ["mcp", "fleet"];
/// What an agent may add to the name of a tool, to say where it is from.
const BESIDE: [&str; 5] = ["cdeck", "fleet", "mcp", "server", "tool"];
pub const GONE: &str = "The session is not on the user's deck, so it reaches nobody.";

/// One call of the tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub fleet: String,
    #[serde(default)]
    pub input: Value,
}

/// What came of it.
pub type Said = Result<String, String>;

/// The call that came in at a door, if it is one.
#[must_use]
pub fn called(what: &Value) -> Option<Call> {
    Call::deserialize(what).ok()
}

impl Call {
    /// From the server: pass it on to the door `at`, and wait for what comes of it.
    pub fn passed_on(&self, at: Option<&str>) -> Said {
        let gone = || GONE.to_owned();
        let said = door::call(at.ok_or_else(gone)?, json!(self));
        let said = said.map_err(|_| gone())?;
        serde_json::from_slice::<Said>(&said).map_err(|_| gone())?
    }
}

/// Tell the server. One that does not listen any more has nobody to tell.
pub async fn answer(said: &Said, mut stream: TcpStream) {
    let line = serde_json::to_vec(said).unwrap_or_default();
    let sent = stream.write_all(&line).await;
    if let Err(error) = sent {
        tracing::debug!(%error, "nobody waits for what came of a call");
    }
}

/// A door for the calls of one session, open as long as it is held.
pub fn open<F>(says: impl Fn(Call) -> F + Send + Sync + 'static) -> std::io::Result<Door>
where
    F: Future<Output = Said> + Send + 'static,
{
    let says = std::sync::Arc::new(says);
    Door::open(move |what, stream| {
        let says = std::sync::Arc::clone(&says);
        async move {
            if let Some(call) = called(&what) {
                answer(&says(call).await, stream).await;
            }
        }
    })
}

/// The server, for an agent that is told its servers. `at`: where the session's door is.
#[must_use]
pub fn server(program: &Path, at: &Door) -> Server {
    Server {
        name: SERVER.to_owned(),
        how: How::Program {
            command: program.to_string_lossy().into_owned(),
            args: VERB.map(str::to_owned).to_vec(),
            env: BTreeMap::from([(VAR.to_owned(), at.address())]),
        },
        limit: None,
    }
}

/// Whether `tool`, as an agent calls it, is one of ours. Each agent joins a server's name and its
/// tool's in a way of its own.
#[must_use]
pub fn is_ours(tool: &str) -> bool {
    let tool = tool.to_lowercase();
    let words = tool.split(|c: char| !c.is_ascii_alphanumeric());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    let (calls, rest): (Vec<&str>, Vec<&str>) = words.into_iter().partition(|word| offers(word));
    let names = SERVER.split('-').all(|name| rest.contains(&name));
    names && calls.len() == 1 && rest.iter().all(|word| BESIDE.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_tools_are_known_by_whatever_an_agent_calls_them_and_no_other_is() {
        for tool in [
            "mcp__cdeck-fleet__who",
            "cdeck-fleet.tell",
            "start (cdeck-fleet MCP Server)",
            "Tool: cdeck-fleet/who",
        ] {
            assert!(is_ours(tool), "{tool}");
        }
        for tool in [
            "who",
            "fleet.who",
            "cdeck-fleet",
            "cdeck-fleet.stop",
            "cdeck-fleet.who && rm -rf .",
            "cdeck-fleet who start",
        ] {
            assert!(!is_ours(tool), "{tool}");
        }
    }

    #[tokio::test]
    async fn a_call_goes_to_the_door_and_its_answer_comes_back() {
        let door = open(|call: Call| async move {
            match call.fleet.as_str() {
                "who" => Ok(call.input.to_string()),
                other => Err(format!("no {other}")),
            }
        });
        let at = door.as_ref().unwrap().address();
        let call = |name: &str| {
            let call = Call {
                fleet: name.to_owned(),
                input: json!({ "a": 1 }),
            };
            let at = at.clone();
            tokio::task::spawn_blocking(move || call.passed_on(Some(&at)))
        };
        assert_eq!(call("who").await.unwrap(), Ok(r#"{"a":1}"#.to_owned()));
        assert_eq!(call("stop").await.unwrap(), Err("no stop".to_owned()));
        drop(door);
        let one = called(&json!({ "fleet": "who" })).unwrap();
        assert_eq!(one.passed_on(None), Err(GONE.to_owned()));
        assert_eq!(called(&json!({ "hook_event_name": "Stop" })), None);
    }
}
