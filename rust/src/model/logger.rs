//! The run log every command writes under `~/.zclaude/logs` (Node's logger.js):
//! one JSON-lines file per run, kept to a bounded count, every line redacted
//! before it is written. Owned by the self area.
//!
//! It is a `tracing` layer: `tracing::info!(target: "auth", key = 1, "message")`
//! becomes `{"ts","t","seq","level","cat":"auth","msg":"message","key":1}`. The
//! target is the category; a target that is a zclaude crate's module path
//! (`crate::router::server`) is filed under the crate's area (`router`), and
//! events from other crates are not logged. Lines go to a writer thread that
//! writes them in batches, so no caller waits on the disk.

mod files;
mod redact;

use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde_json::{Map, Value, json};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::{Layer, Registry};

use crate::model::cli::Parsed;
use crate::model::env::Env;

pub use files::{
    DEFAULT_KEEP, format_entry, keep_count, list_logs, list_logs_in, logs_dir, prune, read_log,
    run_log_name,
};
pub use redact::{forget_secret, redact, register_secret};

const LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];

/// The subsystems a log line can be filed under; a filter naming anything else is reported.
pub const CATEGORIES: [&str; 28] = [
    "cli",
    "config",
    "profile",
    "auth",
    "callback",
    "provision",
    "store",
    "zai",
    "swap",
    "usage",
    "renew",
    "http",
    "claude",
    "console",
    "auto",
    "sessions",
    "vscode",
    "router",
    "self",
    "accounts",
    "launch",
    "ops",
    "service",
    "sync",
    "host",
    "core",
    "update",
    "daemon",
];

/// What a run asks of its log: the command line's flags and the process.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `--log-level`: error, warn, info, debug, trace, or off.
    pub level: Option<String>,
    /// `--log-file`: write here instead of a new file under the logs directory.
    pub file: Option<PathBuf>,
    /// `--no-log`, or a command that must not log.
    pub disabled: bool,
    /// The arguments of this run, for the header line.
    pub argv: Vec<String>,
    /// The version in the header line.
    pub version: String,
    /// Also print events at this level or more severe to stderr (the daemon's own output).
    pub stderr: Option<Level>,
}

impl Options {
    /// The options Node's `main` derives from a command line: `self log` reads the
    /// previous run's log and `self uninstall` deletes the logs directory, so neither writes one; the editor's polling `api` calls write
    /// none unless `ZCLAUDE_LOG` or `--log-file` names a file.
    #[must_use]
    pub fn for_command(parsed: &Parsed, env: &Env, argv: &[String], version: &str) -> Self {
        let reading_log =
            parsed.command == "self" && matches!(parsed.arg(0), Some("log" | "uninstall"));
        let editor_call = parsed.command == "api"
            && env.pick("ZCLAUDE_LOG").is_none()
            && parsed.value("logFile").is_none();
        Self {
            level: parsed.value("logLevel").map(str::to_owned),
            file: parsed.value("logFile").map(PathBuf::from),
            disabled: parsed.flag("noLog") || reading_log || editor_call,
            argv: argv.to_vec(),
            version: version.to_owned(),
            stderr: None,
        }
    }
}

/// `off`, `none` or `silent` is `None` (no log); an unknown name is the fallback.
fn parse_level(value: Option<&str>, fallback: usize) -> Option<usize> {
    let name = value.unwrap_or_default().trim().to_lowercase();
    if ["off", "none", "silent"].contains(&name.as_str()) {
        return None;
    }
    Some(LEVELS.iter().position(|l| *l == name).unwrap_or(fallback))
}

/// `auth,http` includes only those; `-http,!console` excludes. Mixed forms combine.
#[must_use]
pub fn parse_categories(value: &str) -> (Option<Vec<String>>, Vec<String>) {
    let mut include = Vec::new();
    let mut exclude = Vec::new();
    for raw in value.split(',') {
        let token = raw.trim().to_lowercase();
        if let Some(name) = token.strip_prefix('-').or_else(|| token.strip_prefix('!')) {
            exclude.push(name.to_owned());
        } else if !token.is_empty() {
            include.push(token);
        }
    }
    ((!include.is_empty()).then_some(include), exclude)
}

const fn level_index(level: Level) -> usize {
    match level {
        Level::ERROR => 0,
        Level::WARN => 1,
        Level::INFO => 2,
        Level::DEBUG => 3,
        Level::TRACE => 4,
    }
}

/// The category an event is filed under, or `None` for another crate's event: a named
/// category as its target (`target: "auth"`), else the area of the module it came from
/// (`zclaude::router::server` is `router`; `model` and `admin` keep the names they had as
/// crates, `core` and `self`), and the binary's own `cli`.
fn category_of(target: &str) -> Option<String> {
    if CATEGORIES.contains(&target) {
        return Some(target.to_owned());
    }
    let mut parts = target.split("::");
    if parts.next() != Some("zclaude") {
        return None;
    }
    let area = match parts.next() {
        Some("model") => "core",
        Some("admin") => "self",
        Some(area) if CATEGORIES.contains(&area) => area,
        // The binary itself (`zclaude`), or a module that is no area.
        _ => "cli",
    };
    Some(area.to_owned())
}

/// What the writer thread is told.
enum Message {
    Line(String),
    Flush(Sender<()>),
}

/// Writes lines to the run log in batches, opening the file with its first line.
struct Writer {
    path: PathBuf,
    file: Option<std::fs::File>,
    failed: bool,
}

impl Writer {
    fn open(&mut self) -> std::io::Result<&mut std::fs::File> {
        if self.file.is_none() {
            self.file = Some(match open_log(&self.path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if let Some(dir) = self.path.parent() {
                        make_log_dir(dir)?;
                    }
                    open_log(&self.path)?
                }
                other => other?,
            });
        }
        self.file
            .as_mut()
            .ok_or_else(|| std::io::Error::other("run log not open"))
    }

    fn write(&mut self, batch: &str) {
        if self.failed {
            return;
        }
        let result = self.open().and_then(|f| f.write_all(batch.as_bytes()));
        if let Err(error) = result {
            self.failed = true;
            let _ = writeln!(std::io::stderr(), "zclaude: run log disabled ({error})");
        }
    }
}

#[cfg(unix)]
fn make_log_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn make_log_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
}

fn run_writer(mut writer: Writer, inbox: &Receiver<Message>, prune_dir: Option<(PathBuf, usize)>) {
    if let Some((dir, keep)) = prune_dir {
        prune(&dir, keep, chrono::Local::now().timestamp_millis());
    }
    while let Ok(first) = inbox.recv() {
        let mut batch = String::new();
        let mut waiting = Vec::new();
        for message in std::iter::once(first).chain(inbox.try_iter()) {
            match message {
                Message::Line(line) => batch.push_str(&line),
                Message::Flush(ack) => waiting.push(ack),
            }
        }
        if !batch.is_empty() {
            writer.write(&batch);
        }
        for ack in waiting {
            let _ = ack.send(());
        }
    }
}

/// The layer that turns events into run log lines.
struct RunLog {
    inbox: Mutex<Sender<Message>>,
    level: usize,
    include: Option<Vec<String>>,
    exclude: Vec<String>,
    started: Instant,
    seq: AtomicU64,
    stderr: Option<Level>,
    live: AtomicBool,
}

/// Collects an event's fields as JSON.
#[derive(Default)]
struct Fields {
    message: Option<String>,
    rest: Map<String, Value>,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_owned());
        } else {
            self.rest.insert(field.name().to_owned(), json!(value));
        }
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.rest.insert(field.name().to_owned(), json!(value));
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.rest.insert(field.name().to_owned(), json!(value));
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.rest.insert(field.name().to_owned(), json!(value));
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.rest.insert(field.name().to_owned(), json!(value));
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        } else {
            self.rest
                .insert(field.name().to_owned(), json!(format!("{value:?}")));
        }
    }
}

impl RunLog {
    fn wants(&self, level: usize, category: &str) -> bool {
        level <= self.level
            && !self.exclude.iter().any(|c| c == category)
            && self
                .include
                .as_ref()
                .is_none_or(|inc| inc.iter().any(|c| c == category))
    }

    fn line(
        &self,
        level: usize,
        category: &str,
        message: &str,
        fields: Map<String, Value>,
    ) -> String {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut entry = Map::new();
        entry.insert(
            "ts".into(),
            json!(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        );
        entry.insert(
            "t".into(),
            json!(u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)),
        );
        entry.insert("seq".into(), json!(seq));
        entry.insert(
            "level".into(),
            json!(LEVELS.get(level).copied().unwrap_or("info")),
        );
        entry.insert("cat".into(), json!(category));
        entry.insert("msg".into(), json!(message));
        entry.extend(fields);
        format!("{}\n", redact(&Value::Object(entry).to_string()))
    }

    fn send(&self, line: String) {
        let sent = self
            .inbox
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send(Message::Line(line));
        if sent.is_err() {
            self.live.store(false, Ordering::Relaxed);
        }
    }

    fn to_stderr(
        &self,
        event_level: Level,
        category: &str,
        message: &str,
        fields: &Map<String, Value>,
    ) {
        if self
            .stderr
            .is_none_or(|limit| level_index(event_level) > level_index(limit))
        {
            return;
        }
        let extra = if fields.is_empty() {
            String::new()
        } else {
            format!(" {}", Value::Object(fields.clone()))
        };
        let text = redact(&format!("{event_level:>5} {category}: {message}{extra}"));
        let _ = writeln!(std::io::stderr(), "{text}");
    }
}

impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for RunLog {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let Some(category) = category_of(meta.target()) else {
            return;
        };
        let mut fields = Fields::default();
        event.record(&mut fields);
        let message = fields.message.unwrap_or_default();
        self.to_stderr(*meta.level(), &category, &message, &fields.rest);
        let level = level_index(*meta.level());
        if self.live.load(Ordering::Relaxed) && self.wants(level, &category) {
            self.send(self.line(level, &category, &message, fields.rest));
        }
    }
}

/// Holds the run log's writer; dropping it writes what is waiting. Hold it in
/// `main` until the command is done (the writer thread ends with the process).
pub struct Guard {
    inbox: Sender<Message>,
}

impl Guard {
    /// Block until every line logged so far is on disk.
    pub fn flush(&self) {
        let (ack, done) = channel();
        if self.inbox.send(Message::Flush(ack)).is_ok() {
            let _ = done.recv();
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.flush();
    }
}

static CURRENT: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn set_current(path: Option<PathBuf>) {
    *CURRENT
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = path;
}

/// The file this run is logging to, or `None` when logging is off.
#[must_use]
pub fn log_file_path() -> Option<PathBuf> {
    CURRENT
        .get()
        .and_then(|m| m.lock().ok().and_then(|p| p.clone()))
}

/// Where this run logs: an explicit file, `ZCLAUDE_LOG` naming one, or a new file under the logs directory.
fn target_file(env: &Env, options: &Options) -> Option<(PathBuf, Option<(PathBuf, usize)>)> {
    let named = options.file.clone().or_else(|| {
        env.pick("ZCLAUDE_LOG")
            .filter(|v| !v.eq_ignore_ascii_case("off"))
            .map(PathBuf::from)
    });
    if let Some(path) = named {
        return Some((path, None));
    }
    let dir = logs_dir(env)?;
    let name = run_log_name(&chrono::Local::now(), std::process::id());
    Some((dir.join(name), Some((dir, keep_count(env)))))
}

fn logging_off(env: &Env, options: &Options, level: Option<usize>) -> bool {
    options.disabled
        || env.flag("ZCLAUDE_NO_LOG")
        || env
            .pick("ZCLAUDE_LOG")
            .is_some_and(|v| v.eq_ignore_ascii_case("off"))
        || level.is_none()
}

/// Start this run's log and install it as the process's `tracing` subscriber.
/// Returns the guard to hold until the run ends, or `None` when logging is off
/// (`--no-log`, `ZCLAUDE_NO_LOG`, `ZCLAUDE_LOG=off`, level `off`) or the file
/// cannot be placed; events to stderr still work when `options.stderr` is set.
#[must_use]
pub fn init(env: &Env, options: &Options) -> Option<Guard> {
    let level = parse_level(
        options
            .level
            .as_deref()
            .or_else(|| env.get("ZCLAUDE_LOG_LEVEL")),
        3,
    );
    let (include, exclude) =
        parse_categories(env.get("ZCLAUDE_LOG_CATEGORIES").unwrap_or_default());
    warn_unknown(include.as_deref().unwrap_or_default(), &exclude);
    let target = if logging_off(env, options, level) {
        None
    } else {
        target_file(env, options)
    };
    let (inbox, outbox) = channel();
    let layer = RunLog {
        inbox: Mutex::new(inbox.clone()),
        level: level.unwrap_or(0),
        include,
        exclude,
        started: Instant::now(),
        seq: AtomicU64::new(0),
        stderr: options.stderr,
        live: AtomicBool::new(target.is_some()),
    };
    let header = target
        .is_some()
        .then(|| layer.line(2, "cli", "run started", header_fields(env, options, &layer)));
    let logging = target.is_some();
    set_current(target.as_ref().map(|(path, _)| path.clone()));
    if let Some((path, prune_dir)) = target {
        let writer = Writer {
            path,
            file: None,
            failed: false,
        };
        std::thread::spawn(move || run_writer(writer, &outbox, prune_dir));
    }
    if let Some(header) = header {
        layer.send(header);
    }
    let _ = tracing::subscriber::set_global_default(Registry::default().with(layer));
    // Lazily: a guard made and dropped with no writer thread would wait forever on its flush.
    logging.then(|| Guard { inbox })
}

fn warn_unknown(include: &[String], exclude: &[String]) {
    let unknown: Vec<&str> = include
        .iter()
        .chain(exclude)
        .map(String::as_str)
        .filter(|name| !CATEGORIES.contains(name))
        .collect();
    if !unknown.is_empty() {
        let _ = writeln!(
            std::io::stderr(),
            "zclaude: unknown log categories ignored: {} (known: {})",
            unknown.join(", "),
            CATEGORIES.join(", ")
        );
    }
}

/// The run header's fields, as Node's `run started` line carries them.
fn header_fields(env: &Env, options: &Options, layer: &RunLog) -> Map<String, Value> {
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    let mut env_set: Vec<String> = env
        .vars()
        .map(|(k, _)| k.to_owned())
        .filter(|k| {
            [
                "ZCLAUDE_",
                "ZAI_",
                "ANTHROPIC_",
                "CLAUDE_CODE_",
                "CLAUDE_CONFIG_DIR",
                "NO_COLOR",
            ]
            .iter()
            .any(|p| k.starts_with(p))
                || k == "CI"
        })
        .filter(|k| env.get(k).is_some())
        .collect();
    env_set.sort();
    let Value::Object(fields) = json!({
        "version": options.version,
        "platform": platform,
        "arch": arch,
        "pid": std::process::id(),
        "argv": options.argv,
        "cwd": std::env::current_dir().ok().map(|d| d.display().to_string()),
        "tty": { "stdin": std::io::stdin().is_terminal(), "stdout": std::io::stdout().is_terminal() },
        "envSet": env_set,
        "logLevel": LEVELS.get(layer.level).copied().unwrap_or("debug"),
        "categories": { "include": layer.include, "exclude": layer.exclude },
    }) else {
        return Map::new();
    };
    fields
}

#[cfg(test)]
mod layer_tests;
