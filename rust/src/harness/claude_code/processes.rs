//! Which processes of this machine are Claude Code sessions, and the config directory each was started with.
//! The sessions list shows what is found here; the renewal of logins keeps away from it.

use std::process::Command;

/// The subcommands that make a claude invocation something other than a session (`claude mcp
/// serve`, `claude auth status`): the first argument, since `ps` cannot tell a prompt's words
/// from arguments, and a prompt only comes after `-p`.
const NOT_A_SESSION_COMMANDS: [&str; 2] = ["mcp", "auth"];

/// The flags that do the same (a helper that never ends, a one-line answer), looked for in what
/// comes before `-p`, never in the prompt after it.
const NOT_A_SESSION_FLAGS: [&str; 3] = ["--chrome-native-host", "--version", "-v"];

/// `ps` with these arguments: its stdout, or `None` when it could not run.
pub type Ps<'a> = &'a dyn Fn(&[&str]) -> Option<String>;

/// The real `ps`, the one binary cdeck asks about processes.
#[must_use]
pub fn system_ps(args: &[&str]) -> Option<String> {
    let out = Command::new("/bin/ps").args(args).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The words of a command line as `ps` prints it (it shows a script's arguments
/// unquoted, so this is a best effort, which is all a census needs).
fn words(command: &str) -> Vec<&str> {
    command.split_whitespace().collect()
}

/// Whether a command line runs the claude CLI as a session: its program is `claude`
/// (the native binary) or `claude.js` under `node` (the npm install), and it is not one of
/// [`NOT_A_SESSION_COMMANDS`] or [`NOT_A_SESSION_FLAGS`]. The desktop app is not the CLI.
fn is_claude_cli(command: &str) -> bool {
    let words = words(command);
    let Some((program, mut args)) = words.split_first() else {
        return false;
    };
    let name = program.rsplit('/').next().unwrap_or(program);
    let cli = match name {
        "claude" => true,
        // `node /x/claude.js -p hi`: the script is the program; what follows is its arguments.
        "node" => match args.split_first() {
            Some((script, rest)) if script.rsplit('/').next() == Some("claude.js") => {
                args = rest;
                true
            }
            _ => false,
        },
        // cdeck itself (the launcher, or the editor wrapper `cdeck exec --wrapper -- .../claude`)
        // names claude in its arguments; the session is the claude it started, recorded on its own.
        _ => false,
    };
    let subcommand = args
        .first()
        .is_some_and(|first| NOT_A_SESSION_COMMANDS.contains(first));
    let flagged = args
        .iter()
        .take_while(|a| !matches!(**a, "-p" | "--print"))
        .any(|a| NOT_A_SESSION_FLAGS.contains(a));
    cli && !subcommand && !flagged
}

/// The account's own id.
#[cfg(unix)]
fn uid() -> String {
    nix::unistd::Uid::current().as_raw().to_string()
}

#[cfg(not(unix))]
fn uid() -> String {
    String::new()
}

/// What `ps` prints of this user's processes only: another user's claude is never a session on this
/// person's accounts. (`-ax` would list everyone's: `-U` is added to what `-a` and `-x` select, not
/// taken from it.) `None` when `ps` could not run. Windows has no `ps`, and there no process tells
/// which config directory it was started with, so one found could be nobody's: what cdeck started is
/// on record, and nothing else is listed.
#[must_use]
pub fn listing(ps: Ps<'_>) -> Option<String> {
    if cfg!(windows) {
        return Some(String::new());
    }
    of_this_user("pid=,command=", ps)
}

/// `columns` is the `-o` list.
fn of_this_user(columns: &str, ps: Ps<'_>) -> Option<String> {
    ps(&["-U", &uid(), "-o", columns])
}

/// Every session in a [`listing`].
#[must_use]
pub fn sessions_in(listing: &str) -> Vec<u32> {
    listing
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim().split_once(' ')?;
            // A pid has at most ten digits: a longer number is no pid.
            let pid: u32 = pid.parse().ok().filter(|_| pid.len() <= 10)?;
            is_claude_cli(command).then_some(pid)
        })
        .collect()
}

/// The `CLAUDE_CONFIG_DIR` a process was started with: a path, `""` for none
/// (the default login), `None` when its environment cannot be read.
pub fn config_dir(pid: u32, known: &[String], ps: Ps<'_>) -> Option<String> {
    if cfg!(target_os = "linux") {
        let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        let text = String::from_utf8_lossy(&raw);
        return Some(
            text.split('\0')
                .find_map(|line| line.strip_prefix("CLAUDE_CONFIG_DIR="))
                .unwrap_or_default()
                .to_owned(),
        );
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let shown = ps(&["-wwE", "-o", "command=", "-p", &pid.to_string()])?;
    dir_in(shown.trim(), known)
}

/// The config directory in what `ps -E` shows of a process: the environment stands behind the command
/// line with nothing between two values but a space, so a value is matched against the directories it
/// could be, the longest first.
fn dir_in(shown: &str, known: &[String]) -> Option<String> {
    if shown.is_empty() {
        return None;
    }
    let Some((_, rest)) = shown.split_once(" CLAUDE_CONFIG_DIR=") else {
        return Some(String::new());
    };
    let ends_here = |dir: &&String| {
        rest.strip_prefix(dir.as_str())
            .is_some_and(|after| after.is_empty() || after.starts_with(' '))
    };
    let first_word = || rest.split(' ').next().unwrap_or_default().to_owned();
    let exact = known.iter().filter(ends_here).max_by_key(|dir| dir.len());
    Some(exact.cloned().unwrap_or_else(first_word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claude_cli_is_told_from_the_desktop_app_and_helpers() {
        assert!(is_claude_cli("/Users/u/.local/bin/claude --resume"));
        assert!(is_claude_cli("claude"));
        assert!(is_claude_cli("node /x/claude.js -p hi"));
        assert!(!is_claude_cli(
            "/Applications/Claude.app/Contents/MacOS/Claude"
        ));
        assert!(!is_claude_cli("claude mcp serve"));
        assert!(!is_claude_cli("claude --chrome-native-host"));
        assert!(!is_claude_cli("/usr/bin/claudette"));
        assert!(!is_claude_cli("vim notes-about-claude"));
        assert!(
            !is_claude_cli(
                "/Users/u/.cdeck/bin/cdeck exec --wrapper -- /Users/u/.vscode/extensions/anthropic.claude-code-2/resources/native-binary/claude"
            ),
            "the editor wrapper is cdeck, its claude child is the session"
        );
        assert!(!is_claude_cli(
            "/opt/homebrew/bin/node /Users/u/.cdeck/app/bin/cdeck.js exec --wrapper -- /x/claude"
        ));
        assert!(is_claude_cli(
            "/Users/u/.vscode/extensions/anthropic.claude-code-2/resources/native-binary/claude --settings /s.json"
        ));
    }

    #[test]
    fn the_process_listing_yields_pids_only_for_sessions() {
        let listing = "  101 /bin/zsh -l\n  202 /Users/u/.local/bin/claude -c\n  303 claude auth status\n  304 /bin/tail -f /var/log/claude\n  305 less /home/u/work/claude\n  306 claude -p add a mcp serve command\n";
        assert_eq!(sessions_in(listing), vec![202, 306]);
    }

    #[test]
    fn only_a_real_session_is_counted_whatever_the_prompt_says() {
        let cases = [
            (
                "/Users/u/.local/bin/claude -p explain the auth flow in this repo",
                true,
            ),
            ("claude --model opus -p fix the oauth login", true),
            ("claude -p add a mcp serve command to the cli", true),
            ("tail -f /var/log/claude", false),
            ("less /home/u/work/claude", false),
            ("/Users/u/.local/bin/claude", true),
        ];
        for (cmd, want) in cases {
            assert_eq!(is_claude_cli(cmd), want, "{cmd}");
        }
        let listing = cases
            .iter()
            .map(|(cmd, _)| format!("  1 {cmd}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(sessions_in(&listing), vec![1, 1, 1, 1]);
    }

    #[cfg(unix)]
    #[test]
    fn the_census_lists_only_this_users_processes() {
        let owners = of_this_user("ruid=", &system_ps).unwrap();
        let mine = uid();
        let seen: Vec<&str> = owners.split_whitespace().collect();
        assert!(!seen.is_empty(), "this test process is listed");
        assert!(
            seen.iter().all(|u| *u == mine),
            "{seen:?} are not all {mine}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_system_without_ps_knows_of_no_session_beside_those_on_record() {
        assert_eq!(listing(&system_ps), Some(String::new()));
    }

    #[test]
    fn a_config_directory_with_a_space_is_found_among_the_known_ones() {
        let known = ["/p/one".to_owned(), "/p/one two".to_owned()];
        let of = |shown| dir_in(shown, &known);
        assert_eq!(of(""), None);
        assert_eq!(of("claude HOME=/h"), Some(String::new()));
        let two = "claude -c HOME=/h CLAUDE_CONFIG_DIR=/p/one two TERM=x";
        assert_eq!(of(two).unwrap(), "/p/one two");
        assert_eq!(of("claude CLAUDE_CONFIG_DIR=/p/one").unwrap(), "/p/one");
        assert_eq!(of("claude CLAUDE_CONFIG_DIR=/q A=b").unwrap(), "/q");
    }
}
