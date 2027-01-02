//! What an agent is told of a command that failed for want of rights.

use crate::native::gate::Gate;

/// How programs say that they want the rights of root, in small letters.
const AS_ROOT: [&str; 8] = [
    "no new privileges",
    "must be root",
    "must be run as root",
    "need to be root",
    "are you root",
    "requires root",
    "superuser",
    "effective uid is not 0",
];
const SUDO: &str = "It wants the rights of root. Give `shell` the command that needs them by itself, beginning with `sudo`, and the user runs it.";
const FENCE: &str = "A write outside the folders that commands may write in is refused by the system. If the task needs it, say why in `outside`.";

/// What `output`, of a command in the fence that failed, calls for.
pub(super) fn of(output: &str, gate: &Gate) -> Option<&'static str> {
    if wants_root(output) && !gate.is_contained() {
        return Some(SUDO);
    }
    gate.laws().fence.was_hit(output).then_some(FENCE)
}

fn wants_root(output: &str) -> bool {
    let output = output.to_lowercase();
    // On macOS the fence does not let `sudo` start at all.
    let is_sudo = |line: &str| line.contains("sudo: ") && line.contains("not permitted");
    AS_ROOT.iter().any(|says| output.contains(says)) || output.lines().any(is_sudo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_wanted_root_is_known_by_what_it_says() {
        for says in [
            "sudo: The \"no new privileges\" flag is set, which prevents sudo from running as root.",
            "bash: /usr/bin/sudo: Operation not permitted",
            "E: Unable to lock the directory, are you root?",
            "This script must be run as root",
        ] {
            assert!(wants_root(says), "{says}");
        }
        for says in [
            "touch: /etc/a: Operation not permitted",
            "the root of the tree is missing",
            "use sudo if that fails\ncp: /etc/a: Operation not permitted",
        ] {
            assert!(!wants_root(says), "{says}");
        }
    }
}
