//! The session host: runs Claude Code under a bar on the terminal's bottom row,
//! with its output passed straight through. The bar shows the session's account
//! as the daemon sees it (live.rs) and the menu on the menu key acts through the
//! daemon's API (menu.rs, actions.rs). The launcher starts every terminal
//! session under it ([`wanted`]); `cdeck host` is the debugging entry.
//!
//! Without a terminal on both ends the program runs directly, untouched.

mod actions;
pub(crate) mod bar;
mod console;
mod filter;
pub(crate) mod keys;
pub(crate) mod live;
pub(crate) mod menu;
pub(crate) mod session;

use std::io::IsTerminal;
use std::process::{Command, ExitCode};

use crate::launch::envs::process_vars;
use crate::model::env::Env;
use crate::model::paths::Home;

pub use console::{open_app, open_quietly};

/// What the launcher knows about the session the bar is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seed {
    /// The profile the session runs on: the bar's account, never a guess.
    pub profile: String,
    /// Routing was on when the session started (the consent to route was given before).
    pub routed: bool,
}

/// Whether a launch runs under the host: the launch allows it (a person's
/// terminal session, never an editor's wrapper), `CDECK_NO_BAR` is not set,
/// and there is a terminal on both ends of this process.
#[must_use]
pub fn wanted(allowed: bool, opted_out: bool, terminals: bool) -> bool {
    allowed && !opted_out && terminals
}

/// A terminal on both ends of this process.
#[must_use]
pub fn terminals() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// `cdeck host [--profile NAME] [-- program args...]`: the debugging entry.
/// The program is `claude` when none is named; the profile names the account
/// the bar shows (the launcher passes the one it started the session with).
pub fn main(args: &[String]) -> ExitCode {
    let (profile, command) = match parse(args) {
        Ok(parsed) => parsed,
        Err(why) => {
            eprintln!("cdeck host: {why}");
            return ExitCode::from(2);
        }
    };
    if !terminals() {
        return plain(&command);
    }
    let seed = Seed {
        profile: profile.unwrap_or_else(|| "cdeck host".to_owned()),
        routed: false,
    };
    let home = match Home::from_env(&Env::process()) {
        Ok(home) => home,
        Err(error) => {
            eprintln!("cdeck host: {error}");
            return ExitCode::FAILURE;
        }
    };
    let vars = process_vars();
    match session::run(
        session::Launch {
            command: &command,
            env: &vars,
            seed,
            home,
            input: |_| crate::harness::seat::Input::Away,
        },
        |_, _| {},
    ) {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(error) => {
            eprintln!("cdeck host: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// The debugging entry's arguments: the profile the bar is for (none: no account segments)
/// and the program after `--` (`claude` when there is none). Anything else before the `--` is
/// refused, not dropped.
fn parse(args: &[String]) -> Result<(Option<String>, Vec<String>), String> {
    let (profile, rest) = match args.first().map(String::as_str) {
        Some("--profile") => match args.get(1) {
            Some(name) => (Some(name.clone()), args.get(2..).unwrap_or_default()),
            None => return Err("--profile needs a name".to_owned()),
        },
        _ => (None, args),
    };
    let command = match rest.iter().position(|arg| arg == "--") {
        Some(0) => rest.get(1..).unwrap_or_default().to_vec(),
        Some(_) => {
            return Err(format!(
                "`{}` before `--`: the program goes after it (`cdeck host -- {} ...`)",
                rest.first().map_or("", String::as_str),
                rest.first().map_or("", String::as_str)
            ));
        }
        None if rest.is_empty() => vec!["claude".to_string()],
        None => rest.to_vec(),
    };
    if command.is_empty() {
        return Err("no program to run".to_owned());
    }
    Ok((profile, command))
}

/// The program on the terminal as it is.
fn plain(command: &[String]) -> ExitCode {
    let Some((program, rest)) = command.split_first() else {
        return ExitCode::from(2);
    };
    Command::new(program)
        .args(rest)
        .status()
        .ok()
        .map(crate::launch::exit_code)
        .and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_runs_only_for_an_allowed_launch_with_a_terminal_and_no_opt_out() {
        assert!(wanted(true, false, true), "a person's terminal session");
        assert!(
            !wanted(false, false, true),
            "an editor's wrapper, or no session seed"
        );
        assert!(!wanted(true, true, true), "CDECK_NO_BAR");
        assert!(!wanted(true, false, false), "a pipe on either end");
    }

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn the_debugging_entry_takes_a_profile_then_the_command() {
        assert_eq!(
            parse(&words(&["--profile", "work", "--", "claude", "-c"])),
            Ok((Some("work".into()), words(&["claude", "-c"])))
        );
        assert_eq!(parse(&[]), Ok((None, words(&["claude"]))));
        assert_eq!(parse(&words(&["--", "sh"])), Ok((None, words(&["sh"]))));
        assert_eq!(
            parse(&words(&["--profile", "work", "--"])),
            Err("no program to run".to_owned())
        );
        assert_eq!(
            parse(&words(&["sh", "-c", "x"])),
            Ok((None, words(&["sh", "-c", "x"])))
        );
    }

    /// `cdeck host claude -- foo` is refused, not run as `foo` with `claude` dropped.
    #[test]
    fn a_word_before_the_double_dash_is_refused_not_dropped() {
        let refused = parse(&words(&["claude", "--", "foo"])).unwrap_err();
        assert!(refused.contains("before `--`"), "{refused}");
        assert!(parse(&words(&["--profile"])).is_err());
    }

    /// The program run plainly passes its exit code through, and a signal as a shell does
    /// (128 plus it).
    #[cfg(unix)]
    #[test]
    fn the_plain_run_passes_the_exit_code_and_a_signal_as_a_shell_does() {
        assert_eq!(
            format!("{:?}", plain(&words(&["sh", "-c", "exit 7"]))),
            format!("{:?}", ExitCode::from(7))
        );
        assert_eq!(
            format!("{:?}", plain(&words(&["sh", "-c", "kill -TERM $$"]))),
            format!("{:?}", ExitCode::from(143))
        );
    }
}
