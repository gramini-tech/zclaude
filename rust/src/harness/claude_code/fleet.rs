//! What Claude Code is started with to reach the user's other machines: our server beside its own
//! ones, and leave to use it. Its settings and its list of servers stay as they are.

use std::path::Path;

use serde_json::json;
use std::process::Command;

use crate::harness::Start;
use crate::harness::desk::{self, SERVER, VERB};
use crate::model::door::Door;
use crate::model::paths::Home;
use crate::native::speaker::Speaker;
use crate::native::team::Team;
use crate::session::fleet::GIVEN;
use crate::session::journal::Journal;

/// Where the calls of a session that no window shows come in.
pub(super) fn door(start: &Start) -> std::io::Result<Door> {
    let speaker = Speaker::unjudged(&start.journal, Team::speaking(&start.models));
    desk::open(move |call| speaker.clone().called(call.fleet, call.input))
}

/// Have Claude Code, as `command` starts it, know its session and reach the fleet through `door`.
pub(super) fn reaches(command: &mut Command, journal: &Journal, program: &Path, door: &Door) {
    command
        .args(flags(journal.home(), program))
        .env(desk::SESSION, journal.opened().id.as_str())
        .env(desk::VAR, door.address());
}

/// Several of each add up, so that what the person asks for still holds.
#[must_use]
pub fn flags(home: &Home, program: &Path) -> [String; 3] {
    let servers = json!({ "mcpServers": { SERVER: { "command": program, "args": VERB } } });
    [
        format!("--mcp-config={servers}"),
        format!("--allowedTools=mcp__{SERVER}"),
        // What other agents sent along lies with the session.
        format!(
            "--allowedTools=Read({}/*/{GIVEN}/**)",
            from_root(&home.sessions())
        ),
    ]
}

/// A path as a rule has it: from the root of the disk with two slashes.
fn from_root(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    match path.split_once(":/") {
        Some((drive, rest)) => format!("//{}/{rest}", drive.to_lowercase()),
        None => format!("/{path}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_names_a_path_from_the_root_of_its_disk() {
        for (path, rule) in [
            ("/home/a/.cdeck", "//home/a/.cdeck"),
            (r"C:\Users\a", "//c/Users/a"),
        ] {
            assert_eq!(from_root(Path::new(path)), rule);
        }
    }
}
