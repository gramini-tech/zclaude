//! The permission mode's flags (Node's `withPermissionMode`). The mode itself
//! is core's `settings::permission_mode`; the host and this launcher read the
//! same setting and add the same flags.

use crate::model::paths::CLAUDE_COMMANDS;

/// Words after which claude is not starting a session.
const NOT_A_SESSION: [&str; 4] = ["--version", "-v", "--help", "-h"];

fn mode_flags(mode: &str) -> &'static [&'static str] {
    match mode {
        "auto" => &["--permission-mode", "auto"],
        "edits" => &["--permission-mode", "acceptEdits"],
        "bypass" => &["--dangerously-skip-permissions"],
        _ => &[],
    }
}

/// Whether what the person or the editor passed starts a session: `claude mcp list` and
/// `claude --version` start none.
#[must_use]
pub fn is_a_session(input: &[String]) -> bool {
    let is_command = input
        .first()
        .is_some_and(|first| !first.starts_with('-') && CLAUDE_COMMANDS.contains(&first.as_str()));
    let only_says = input.iter().any(|a| NOT_A_SESSION.contains(&a.as_str()));
    !is_command && !only_says
}

/// The arguments a session starts with in `mode`: the mode's flags first,
/// unless the launch already chose a permission mode (the editor's own setting
/// wins) or is not a session at all.
/// `input` is what the person or the editor passed; `args` is the whole list.
#[must_use]
pub fn with_permission_mode(args: Vec<String>, input: &[String], mode: &str) -> Vec<String> {
    let flags = mode_flags(mode);
    if flags.is_empty() {
        return args;
    }
    let chosen = args
        .iter()
        .any(|a| a == "--dangerously-skip-permissions" || a.starts_with("--permission-mode"));
    if chosen || !is_a_session(input) {
        return args;
    }
    flags.iter().map(|f| (*f).to_owned()).chain(args).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn each_mode_adds_its_flags_in_front() {
        let input = words("-p hi");
        assert_eq!(
            with_permission_mode(input.clone(), &input, "auto"),
            words("--permission-mode auto -p hi")
        );
        assert_eq!(
            with_permission_mode(input.clone(), &input, "edits"),
            words("--permission-mode acceptEdits -p hi")
        );
        assert_eq!(
            with_permission_mode(input.clone(), &input, "bypass"),
            words("--dangerously-skip-permissions -p hi")
        );
        assert_eq!(with_permission_mode(input.clone(), &input, "claude"), input);
        assert_eq!(
            with_permission_mode(input.clone(), &input, "unknown"),
            input
        );
    }

    #[test]
    fn a_choice_already_made_or_a_non_session_is_left_alone() {
        for line in [
            "--permission-mode plan",
            "--permission-mode=plan",
            "--dangerously-skip-permissions",
            "mcp list",
            "--version",
            "-p x --help",
        ] {
            let input = words(line);
            assert_eq!(
                with_permission_mode(input.clone(), &input, "bypass"),
                input,
                "{line}"
            );
        }
        let input = words("hello world");
        assert_eq!(
            with_permission_mode(input.clone(), &input, "auto").len(),
            4,
            "a plain word is a prompt, not a command"
        );
    }

    #[test]
    fn profile_flags_do_not_hide_the_editors_own_choice() {
        let args = words("--settings /s --permission-mode plan");
        assert_eq!(
            with_permission_mode(args.clone(), &words("--permission-mode plan"), "auto"),
            args
        );
    }
}
