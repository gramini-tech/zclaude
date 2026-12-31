//! The command line's shared parts: the argument grammar (Node's cli.js
//! `parseArgs`, same flags and the same rule that anything cdeck does not
//! know goes to Claude Code), exit codes (errors.js `EXIT`), the error a command
//! fails with, and console output (ui/log.js: `·` info, `✓` success, `!` warn,
//! `✗` error on stderr, colour only on a terminal without `NO_COLOR`).

use std::collections::BTreeMap;
use std::io::{IsTerminal as _, Write as _};

use crate::model::api::{ApiError, ErrorKind};
use crate::model::env::Env;

/// Exit codes, as Node's errors.js.
pub mod exit {
    pub const OK: i32 = 0;
    pub const INTERNAL: i32 = 1;
    pub const USAGE: i32 = 2;
    pub const NO_CLAUDE: i32 = 3;
    pub const AUTH: i32 = 4;
    pub const KEY_REJECTED: i32 = 5;
    pub const NETWORK: i32 = 6;
    pub const INTERRUPTED: i32 = 130;
}

/// Commands that collect their subcommands and names as `args` (cli.js `COMMAND_GROUPS`).
const COMMAND_GROUPS: [&str; 22] = [
    "sessions", "attach", "account", "router", "sync", "setup", "self", "use", "pin", "help",
    "mode", "open", "move", "house", "remember", "rules", "stats", "acp", "box", "machines",
    "slop", "fleet",
];

const VALUE_FLAGS: [(&str, &str); 28] = [
    ("--at", "at"),
    ("--on", "on"),
    ("--harness", "harness"),
    ("--as", "as"),
    ("--callback-port", "callbackPort"),
    ("--account", "profile"),
    ("--provider", "provider"),
    ("--share", "share"),
    ("--email", "email"),
    ("--project", "project"),
    ("--limits", "limits"),
    ("--way", "way"),
    ("--set", "set"),
    ("--client-id", "client-id"),
    ("--client-secret", "client-secret"),
    ("--log-level", "logLevel"),
    ("--stand-in", "stand-in"),
    ("--tier", "tier"),
    ("--log-file", "logFile"),
    ("--model", "model"),
    ("--subagent-model", "subagentModel"),
    ("--fast-model", "fastModel"),
    ("--dir", "dir"),
    ("--url", "url"),
    ("--for", "for"),
    ("--days", "days"),
    ("--why", "why"),
    ("-n", "number"),
];

const BOOL_FLAGS: [(&str, &str); 36] = [
    ("--shared", "shared"),
    ("--plain", "plain"),
    ("--editor", "editor"),
    ("--no-banner", "noBanner"),
    ("--reconfigure", "reconfigure"),
    ("--no-login", "noLogin"),
    ("--no-browser", "noBrowser"),
    ("--paste", "paste"),
    ("--api-key", "apiKey"),
    ("--verbose", "verbose"),
    ("--json", "json"),
    ("--quiet", "quiet"),
    ("--no-log", "noLog"),
    ("--keep-config", "keepConfig"),
    ("--path", "pathOnly"),
    ("--yes", "yes"),
    ("--fix", "fix"),
    ("--force", "force"),
    ("--replace", "replace"),
    ("--usage", "usage"),
    ("--sso", "sso"),
    ("--console", "console"),
    ("--print", "print"),
    ("--clear", "clear"),
    ("--wrapper", "wrapper"),
    ("--balanced", "balanced"),
    ("--remove", "remove"),
    ("--restart", "restart"),
    ("--init", "init"),
    ("--forget", "forget"),
    ("--erase", "erase"),
    ("--lan", "lan"),
    ("--sticky", "sticky"),
    ("--acp", "acp"),
    ("--default", "default"),
    ("--all", "all"),
];

/// A parsed command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    /// The command, or `launch` when none was named (the profile and Claude Code's own arguments follow).
    pub command: String,
    /// A command group's subcommand and names, in order.
    pub args: Vec<String>,
    /// Value flags by their option name (`--model x` is `model`).
    pub values: BTreeMap<&'static str, String>,
    /// Boolean flags given, by option name.
    pub flags: Vec<&'static str>,
    /// What goes to Claude Code untouched: everything after `--`, or from the first argument cdeck does not know.
    pub passthrough: Vec<String>,
}

impl Parsed {
    #[must_use]
    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(&name)
    }

    #[must_use]
    pub fn value(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    /// The `n`th of `args` (0 is the subcommand of a group).
    #[must_use]
    pub fn arg(&self, n: usize) -> Option<&str> {
        self.args.get(n).map(String::as_str)
    }

    /// The same invocation one level down: `account add work` becomes `add work` under `account`.
    #[must_use]
    pub fn shifted(&self) -> Self {
        Self {
            args: self.args.iter().skip(1).cloned().collect(),
            ..self.clone()
        }
    }
}

/// Parse argv (without the program name), as cli.js `parseArgs`.
pub fn parse(argv: &[String]) -> Result<Parsed, CliError> {
    let mut parsed = Parsed::default();
    let mut command: Option<String> = None;
    let mut i = 0;
    while let Some(arg) = argv.get(i) {
        if arg == "--" {
            parsed.passthrough = argv.get(i + 1..).unwrap_or_default().to_vec();
            break;
        }
        let ours = arg.starts_with("--") || (command.is_some() && arg.starts_with('-'));
        if ours && let Some((key, value, consumed)) = value_flag(argv, i)? {
            parsed.values.insert(key, value);
            i += consumed;
            continue;
        }
        if let Some((_, key)) = BOOL_FLAGS.iter().find(|(flag, _)| flag == arg) {
            parsed.flags.push(key);
            i += 1;
            continue;
        }
        if arg == "-h" || arg == "--help" {
            parsed.args = command.into_iter().collect();
            "help".clone_into(&mut parsed.command);
            return Ok(parsed);
        }
        if arg == "-V" || arg == "--version" {
            "version".clone_into(&mut parsed.command);
            return Ok(parsed);
        }
        if command.is_none()
            && !arg.starts_with('-')
            && crate::model::paths::OWN_COMMANDS.contains(&arg.as_str())
        {
            command = Some(arg.clone());
            i += 1;
            // A prompt is not a list of names: `run` reads the rest itself.
            if arg == "run"
                && argv
                    .get(i)
                    .is_none_or(|next| next != "-h" && next != "--help")
            {
                parsed.passthrough = argv.get(i..).unwrap_or_default().to_vec();
                break;
            }
            continue;
        }
        if let Some(named) = &command {
            if COMMAND_GROUPS.contains(&named.as_str()) && !arg.starts_with('-') {
                parsed.args.push(arg.clone());
                i += 1;
                continue;
            }
            return Err(
                CliError::usage(format!("Unknown argument for `cdeck {named}`: {arg}"))
                    .with_hint("Run `cdeck --help` for the list of options."),
            );
        }
        parsed.passthrough = argv.get(i..).unwrap_or_default().to_vec();
        break;
    }
    parsed.command = command.unwrap_or_else(|| "launch".to_owned());
    Ok(parsed)
}

fn value_flag(
    argv: &[String],
    i: usize,
) -> Result<Option<(&'static str, String, usize)>, CliError> {
    let Some(arg) = argv.get(i) else {
        return Ok(None);
    };
    let (name, inline) = match arg.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (arg.as_str(), None),
    };
    let Some((_, key)) = VALUE_FLAGS.iter().find(|(flag, _)| *flag == name) else {
        return Ok(None);
    };
    let value = inline.or_else(|| argv.get(i + 1).map(String::as_str));
    match value {
        Some(v) if !v.is_empty() && (inline.is_some() || !v.starts_with('-')) => Ok(Some((
            key,
            v.to_owned(),
            if inline.is_some() { 1 } else { 2 },
        ))),
        _ => Err(CliError::usage(format!("{name} needs a value."))
            .with_hint(format!("Example: cdeck {name} glm-5.3"))),
    }
}

/// A command's failure: what went wrong, what to do, and the exit code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct CliError {
    pub message: String,
    pub hint: Option<String>,
    pub code: i32,
}

impl CliError {
    #[must_use]
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hint: None,
            code,
        }
    }

    #[must_use]
    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(exit::USAGE, message)
    }

    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(exit::INTERNAL, message)
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl From<ApiError> for CliError {
    fn from(error: ApiError) -> Self {
        let code = match error.kind {
            ErrorKind::Invalid | ErrorKind::NotFound | ErrorKind::Conflict => exit::USAGE,
            ErrorKind::Upstream => exit::NETWORK,
            ErrorKind::Internal => exit::INTERNAL,
        };
        Self {
            message: error.message,
            hint: error.hint,
            code,
        }
    }
}

impl From<std::io::Error> for CliError {
    fn from(error: std::io::Error) -> Self {
        Self::internal(error.to_string())
    }
}

/// What a command returns: its exit code, or why it failed.
pub type Outcome = Result<i32, CliError>;

/// Console styles (ui/log.js `CODES`).
#[derive(Debug, Clone, Copy)]
pub enum Style {
    Bold,
    Dim,
    Red,
    Green,
    Yellow,
    Cyan,
    Grey,
    White,
}

impl Style {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Bold => "\u{1b}[1m",
            Self::Dim => "\u{1b}[2m",
            Self::Red => "\u{1b}[31m",
            Self::Green => "\u{1b}[32m",
            Self::Yellow => "\u{1b}[33m",
            Self::Cyan => "\u{1b}[36m",
            Self::Grey => "\u{1b}[90m",
            Self::White => "\u{1b}[97m",
        }
    }
}

/// Which stream a painted text is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// Whether colour is on for a stream (ui/log.js `colorEnabled`).
#[must_use]
pub fn color_enabled(stream: Stream, env: &Env) -> bool {
    let terminal = match stream {
        Stream::Stdout => std::io::stdout().is_terminal(),
        Stream::Stderr => std::io::stderr().is_terminal(),
    };
    color_enabled_on(terminal, env)
}

/// `color_enabled` for a stream known to be (or not to be) a terminal.
#[must_use]
pub fn color_enabled_on(is_terminal: bool, env: &Env) -> bool {
    if env.get("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    // `FORCE_COLOR`: 0 off, anything else on (the one rule, for the prompts, the banner and the log).
    match env.get("FORCE_COLOR") {
        Some("0") => return false,
        Some(_) => return true,
        None => {}
    }
    if env.get("TERM") == Some("dumb") {
        return false;
    }
    is_terminal
}

/// `text` in `style` when `stream` takes colour.
#[must_use]
pub fn paint(text: &str, style: Style, stream: Stream) -> String {
    if color_enabled(stream, &Env::process()) {
        format!("{}{text}\u{1b}[0m", style.code())
    } else {
        text.to_owned()
    }
}

static QUIET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static VERBOSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `--quiet` keeps warnings and errors, drops info and success lines; `--verbose` shows debug lines.
pub fn set_levels(quiet: bool, verbose: bool) {
    QUIET.store(quiet, std::sync::atomic::Ordering::Relaxed);
    VERBOSE.store(verbose, std::sync::atomic::Ordering::Relaxed);
}

fn line(prefix: &str, style: Style, message: &str, show: bool) {
    tracing::info!(target: "console", "{message}");
    if show {
        let _ = writeln!(
            std::io::stderr(),
            "{} {message}",
            paint(prefix, style, Stream::Stderr)
        );
    }
}

fn quiet() -> bool {
    QUIET.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn info(message: &str) {
    line("·", Style::Cyan, message, !quiet());
}

pub fn success(message: &str) {
    line("✓", Style::Green, message, !quiet());
}

pub fn warn(message: &str) {
    line("!", Style::Yellow, message, true);
}

pub fn error(message: &str) {
    line("✗", Style::Red, message, true);
}

pub fn debug(message: &str) {
    line(
        "»",
        Style::Grey,
        &paint(message, Style::Grey, Stream::Stderr),
        VERBOSE.load(std::sync::atomic::Ordering::Relaxed),
    );
}

/// A command's result on stdout as JSON (2-space indent, as Node's `--json`).
pub fn print_json(value: &serde_json::Value) {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    let _ = writeln!(std::io::stdout(), "{text}");
}

/// A line on stdout.
pub fn out(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

/// Only the last four characters of a secret (ui/log.js `mask`).
#[must_use]
pub fn mask(secret: &str) -> String {
    match secret.chars().count() {
        0 => "(none)".to_owned(),
        n if n <= 8 => "****".to_owned(),
        n => format!("****{}", secret.chars().skip(n - 4).collect::<String>()),
    }
}

/// Whether both stdin and stderr are terminals, so a command may ask a question (cli.js `isInteractive`).
#[must_use]
pub fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn a_session_to_attach_to_is_named_and_shown_plainly_on_request() {
        let argv = ["attach", "cd4f", "--plain"].map(str::to_owned);
        let parsed = parse(&argv).unwrap();
        assert_eq!(
            (parsed.command.as_str(), parsed.arg(0)),
            ("attach", Some("cd4f"))
        );
        assert!(parsed.flag("plain"));
    }

    #[test]
    fn sessions_takes_its_verb_its_session_and_its_flags() {
        let stop = parse(&argv("sessions stop --all")).unwrap();
        assert_eq!(
            (stop.command.as_str(), stop.arg(0)),
            ("sessions", Some("stop"))
        );
        assert!(stop.flag("all"));
        let gone = parse(&argv("sessions rm cd4f --yes")).unwrap();
        assert_eq!((gone.arg(0), gone.arg(1)), (Some("rm"), Some("cd4f")));
        assert!(gone.flag("yes") && !gone.flag("all"));
    }

    #[test]
    fn no_command_is_a_launch_with_everything_passed_through() {
        let parsed = parse(&argv("work -p hello --verbose")).unwrap();
        assert_eq!(parsed.command, "launch");
        assert_eq!(parsed.passthrough, argv("work -p hello --verbose"));
    }

    #[test]
    fn our_flags_before_the_profile_are_read_and_the_rest_passes() {
        let parsed = parse(&argv("--model glm-5.3 --yes work --resume")).unwrap();
        assert_eq!(parsed.value("model"), Some("glm-5.3"));
        assert!(parsed.flag("yes"));
        assert_eq!(parsed.passthrough, argv("work --resume"));
    }

    #[test]
    fn a_group_collects_its_words_and_flags() {
        let parsed = parse(&argv("account add work --provider=zai --no-login")).unwrap();
        assert_eq!(parsed.command, "account");
        assert_eq!(parsed.args, argv("add work"));
        assert_eq!(parsed.value("provider"), Some("zai"));
        assert!(parsed.flag("noLogin"));
        assert_eq!(parsed.shifted().args, argv("work"));
    }

    #[test]
    fn a_short_flag_is_ours_only_after_a_command() {
        assert_eq!(
            parse(&argv("sessions -n 5")).unwrap().value("number"),
            Some("5")
        );
        assert_eq!(parse(&argv("-n 5")).unwrap().passthrough, argv("-n 5"));
    }

    #[test]
    fn a_stray_word_after_a_plain_command_is_refused() {
        let error = parse(&argv("usage work")).unwrap_err();
        assert_eq!(error.code, exit::USAGE);
    }

    #[test]
    fn a_value_flag_without_a_value_is_refused() {
        assert_eq!(parse(&argv("--model")).unwrap_err().code, exit::USAGE);
        assert_eq!(parse(&argv("--model --yes")).unwrap_err().code, exit::USAGE);
    }

    #[test]
    fn help_after_a_command_names_its_page() {
        let parsed = parse(&argv("router --help")).unwrap();
        assert_eq!(
            (parsed.command.as_str(), parsed.args.as_slice()),
            ("help", &argv("router")[..])
        );
    }

    #[test]
    fn a_double_dash_hands_the_rest_to_claude() {
        let parsed = parse(&argv("exec -- --help")).unwrap();
        assert_eq!(parsed.command, "exec");
        assert_eq!(parsed.passthrough, argv("--help"));
    }

    #[test]
    fn secrets_show_their_last_four() {
        assert_eq!(mask(""), "(none)");
        assert_eq!(mask("short"), "****");
        assert_eq!(mask("sk-0123456789abcd"), "****abcd");
    }
}

#[cfg(test)]
mod colour_tests {
    use super::*;

    /// The one colour rule, for every word the command line writes.
    #[test]
    fn no_color_wins_then_force_color_then_the_terminal() {
        for (env, terminal, colour) in [
            (
                Env::from_pairs([("FORCE_COLOR", "1"), ("NO_COLOR", "1")]),
                true,
                false,
            ),
            (Env::from_pairs([("FORCE_COLOR", "0")]), true, false),
            (Env::from_pairs([("FORCE_COLOR", "false")]), false, true),
            (Env::from_pairs([("FORCE_COLOR", "3")]), false, true),
            (Env::default(), true, true),
            (Env::default(), false, false),
            (Env::from_pairs([("TERM", "dumb")]), true, false),
        ] {
            assert_eq!(
                color_enabled_on(terminal, &env),
                colour,
                "{env:?} terminal={terminal}"
            );
        }
    }
}
