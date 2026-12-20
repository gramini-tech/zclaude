//! The macOS native receiver for the `zcode://` OAuth redirect. Z.ai only allows
//! that scheme as redirect target, so for the duration of one login zclaude owns
//! it: a tiny background-only `AppleScript` app whose `open location` handler
//! writes the URL to a private file, registered with `LaunchServices` as the
//! default handler, waited for, then the previous handler put back and the app
//! deleted. A recovery journal lets the next run clean up if this one dies
//! half-way.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::model::env::Env;
use getrandom::fill;
use serde_json::json;

pub const BUNDLE_PREFIX: &str = "dev.zclaude.oauth-callback.";
pub const APP_PREFIX: &str = "zclaude OAuth Callback ";
const JOURNAL_NAME: &str = "oauth-handler-recovery.json";

const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
const OSASCRIPT: &str = "/usr/bin/osascript";
const OSACOMPILE: &str = "/usr/bin/osacompile";
const PLUTIL: &str = "/usr/bin/plutil";

const CURRENT_HANDLER_JXA: &str = r#"
ObjC.import("AppKit");
function run(argv) {
  const url = $.NSURL.URLWithString(argv[0] + "://");
  const appUrl = $.NSWorkspace.sharedWorkspace.URLForApplicationToOpenURL(url);
  if (!appUrl || appUrl.isNil()) return "";
  const bundle = $.NSBundle.bundleWithURL(appUrl);
  return !bundle || bundle.isNil() ? "" : ObjC.unwrap(bundle.bundleIdentifier);
}
"#;

const SET_HANDLER_JXA: &str = r#"
ObjC.import("CoreServices");
function run(argv) {
  return String(Number($.LSSetDefaultHandlerForURLScheme($(argv[0]), $(argv[1]))));
}
"#;

/// What one external command answered.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ran {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// The commands the receiver runs; injectable so tests never touch `LaunchServices`.
pub trait Runner {
    fn run(&self, program: &str, args: &[&str]) -> Ran;
}

/// The real one.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, program: &str, args: &[&str]) -> Ran {
        match std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .output()
        {
            Ok(output) => Ran {
                code: output.status.code().unwrap_or(1),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            },
            Err(error) => Ran {
                code: -1,
                stdout: String::new(),
                stderr: error.to_string(),
            },
        }
    }
}

fn checked(
    runner: &dyn Runner,
    program: &str,
    args: &[&str],
    step: &str,
) -> Result<String, String> {
    let ran = runner.run(program, args);
    if ran.code != 0 {
        let detail = match ran.stderr.trim() {
            "" => match ran.stdout.trim() {
                "" => format!("status {}", ran.code),
                text => text.to_owned(),
            },
            text => text.to_owned(),
        };
        return Err(format!(
            "{step}: {} failed: {detail}",
            Path::new(program)
                .file_name()
                .map_or_else(|| program.to_owned(), |n| n.to_string_lossy().into_owned())
        ));
    }
    Ok(ran.stdout.trim().to_owned())
}

fn current_handler(runner: &dyn Runner, scheme: &str) -> Result<String, String> {
    checked(
        runner,
        OSASCRIPT,
        &["-l", "JavaScript", "-e", CURRENT_HANDLER_JXA, scheme],
        "reading the current URL handler",
    )
}

fn set_handler(
    runner: &dyn Runner,
    scheme: &str,
    bundle_id: &str,
    step: &str,
) -> Result<(), String> {
    let status = checked(
        runner,
        OSASCRIPT,
        &[
            "-l",
            "JavaScript",
            "-e",
            SET_HANDLER_JXA,
            scheme,
            if bundle_id.is_empty() {
                "none"
            } else {
                bundle_id
            },
        ],
        step,
    )?;
    if status != "0" {
        return Err(format!(
            "{step}: LSSetDefaultHandlerForURLScheme returned {status}"
        ));
    }
    Ok(())
}

fn apple_script_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

/// `AppleScript` source lines for the callback app.
#[must_use]
pub fn callback_apple_script(
    callback_path: &str,
    scheme: &str,
    previous_handler: &str,
) -> Vec<String> {
    let restore = [
        OSASCRIPT.to_owned(),
        "-l".to_owned(),
        "JavaScript".to_owned(),
        "-e".to_owned(),
        SET_HANDLER_JXA.to_owned(),
        scheme.to_owned(),
        restore_target(previous_handler).clone(),
    ]
    .iter()
    .map(|part| shell_quote(part))
    .collect::<Vec<_>>()
    .join(" ");
    vec![
        "on open location theURL".to_owned(),
        format!(
            "set outputFile to POSIX file {}",
            apple_script_string(callback_path)
        ),
        "try".to_owned(),
        "set fileHandle to open for access outputFile with write permission".to_owned(),
        "set eof fileHandle to 0".to_owned(),
        "write theURL to fileHandle as «class utf8»".to_owned(),
        "close access fileHandle".to_owned(),
        "on error".to_owned(),
        "try".to_owned(),
        "close access outputFile".to_owned(),
        "end try".to_owned(),
        "end try".to_owned(),
        "try".to_owned(),
        format!("do shell script {}", apple_script_string(&restore)),
        "end try".to_owned(),
        "quit".to_owned(),
        "end open location".to_owned(),
    ]
}

/// Only trust journal entries that point at things we created.
#[must_use]
pub fn is_managed_journal(record: &serde_json::Value, home: &Path) -> bool {
    let root = format!(
        "{}{}",
        applications_dir(home).display(),
        std::path::MAIN_SEPARATOR
    );
    let Some(app_path) = record.get("appPath").and_then(serde_json::Value::as_str) else {
        return false;
    };
    let Some(bundle) = record.get("bundleId").and_then(serde_json::Value::as_str) else {
        return false;
    };
    record
        .get("pid")
        .and_then(serde_json::Value::as_i64)
        .is_some()
        && record
            .get("previousHandler")
            .and_then(serde_json::Value::as_str)
            .is_some()
        && record
            .get("scheme")
            .and_then(serde_json::Value::as_str)
            .is_some()
        && app_path.starts_with(&root)
        && Path::new(app_path)
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(APP_PREFIX))
        && bundle.starts_with(BUNDLE_PREFIX)
}

/// Should a restore put back `previous`, or clear the handler entirely?
#[must_use]
pub fn restore_target(previous: &str) -> String {
    // Our own leftovers, or other tools' temporary handlers that are gone by now,
    // must not be re-registered.
    let temporary = previous.is_empty()
        || previous.starts_with(BUNDLE_PREFIX)
        || previous.starts_with("dev.omp.oauth-callback.")
        || previous.starts_with("dev.zcode.cli.oauth-callback.");
    if temporary {
        "none".to_owned()
    } else {
        previous.to_owned()
    }
}

fn journal_path(env: &Env) -> PathBuf {
    let home = match env.pick("ZCLAUDE_HOME") {
        Some(home) => PathBuf::from(home),
        None => PathBuf::from(env.pick("HOME").unwrap_or_default()).join(".zclaude"),
    };
    home.join(JOURNAL_NAME)
}

fn applications_dir(home: &Path) -> PathBuf {
    home.join("Applications")
}

fn process_alive(pid: i64) -> bool {
    pid > 0 && crate::model::router_state::pid_alive(u32::try_from(pid).unwrap_or(0))
}

fn read_journal(path: &Path, home: &Path) -> Option<serde_json::Value> {
    let parsed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    is_managed_journal(&parsed, home).then_some(parsed)
}

fn unregister_app(runner: &dyn Runner, app_path: &str) {
    let _ = runner.run(LSREGISTER, &["-u", app_path]);
}

/// Clean up after a previous login that did not finish. Fails when another
/// Z.ai sign-in is still alive and waiting.
pub fn recover_stale_handler(env: &Env, home: &Path, runner: &dyn Runner) -> Result<(), String> {
    let path = journal_path(env);
    let Some(record) = read_journal(&path, home) else {
        let _ = std::fs::remove_file(&path);
        return Ok(());
    };
    let pid = record
        .get("pid")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    if pid != i64::from(std::process::id()) && process_alive(pid) {
        return Err(format!(
            "Another Z.ai sign-in (pid {pid}) is already waiting for the browser."
        ));
    }
    let scheme = record
        .get("scheme")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let bundle = record
        .get("bundleId")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let app_path = record
        .get("appPath")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let previous = record
        .get("previousHandler")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let current = current_handler(runner, scheme).unwrap_or_default();
    if current == bundle {
        let _ = set_handler(
            runner,
            scheme,
            &restore_target(previous),
            "restoring the previous URL handler",
        );
    }
    unregister_app(runner, app_path);
    let _ = std::fs::remove_dir_all(app_path);
    let _ = std::fs::remove_file(&path);
    Ok(())
}

struct State {
    callback_file: PathBuf,
    temp_dir: PathBuf,
    app_path: PathBuf,
    bundle_id: String,
    scheme: String,
    previous_handler: String,
    handler_changed: bool,
    disposed: bool,
    runner: Arc<dyn Runner + Send + Sync>,
    journal: PathBuf,
    home: PathBuf,
}

/// A live receiver: poll [`State::ready`], take the URL, then dispose.
#[derive(Clone)]
pub struct Receiver {
    state: Arc<Mutex<State>>,
}

impl Receiver {
    /// Create the receiver, owning the scheme until disposed. Fails when any
    /// setup step fails; the caller then falls back to pasting.
    pub fn create(scheme: &str, env: &Env) -> Result<Self, String> {
        Self::with_runner(scheme, env, Arc::new(SystemRunner))
    }

    fn with_runner(
        scheme: &str,
        env: &Env,
        runner: Arc<dyn Runner + Send + Sync>,
    ) -> Result<Self, String> {
        if !cfg!(target_os = "macos") {
            return Err("native scheme capture is only available on macOS".to_owned());
        }
        if scheme.is_empty()
            || !scheme
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase())
            || !scheme.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.')
            })
        {
            return Err(format!("invalid scheme \"{scheme}\""));
        }
        let home = PathBuf::from(env.pick("HOME").unwrap_or_default());
        recover_stale_handler(env, &home, runner.as_ref())?;
        let mut bytes = [0u8; 16];
        let _ = fill(&mut bytes);
        let nonce: String = crate::model::paths::hex(&bytes);
        let bundle_id = format!("{BUNDLE_PREFIX}{nonce}");
        let app_path = applications_dir(&home).join(format!(
            "{}{}.app",
            APP_PREFIX,
            nonce.get(..10).unwrap_or(&nonce)
        ));
        let temp_dir = std::env::temp_dir().join(format!("zclaude-oauth-{nonce}"));
        let callback_file = temp_dir.join("callback.url");
        let journal = journal_path(env);
        let mut state = State {
            callback_file,
            temp_dir,
            app_path,
            bundle_id,
            scheme: scheme.to_owned(),
            previous_handler: String::new(),
            handler_changed: false,
            disposed: false,
            runner,
            journal,
            home,
        };
        let result = setup(&mut state);
        if let Err(error) = result {
            cleanup(&state);
            return Err(error);
        }
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
        })
    }

    /// Whether the receiver is still taking answers.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.state.lock().is_ok_and(|state| !state.disposed)
    }

    /// The URL the browser handed back, when it has.
    #[must_use]
    pub fn take(&self) -> Option<String> {
        let state = self.state.lock().ok()?;
        if state.disposed {
            return None;
        }
        std::fs::read_to_string(&state.callback_file)
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    }

    /// Put the previous handler back and delete the app.
    pub fn dispose(&self) {
        if let Ok(mut state) = self.state.lock()
            && !state.disposed
        {
            state.disposed = true;
            cleanup(&state);
        }
    }
}

fn setup(state: &mut State) -> Result<(), String> {
    let runner = Arc::clone(&state.runner);
    state.previous_handler = current_handler(runner.as_ref(), &state.scheme)?;
    crate::accounts::fsx::mkdir_private(&applications_dir(&state.home))
        .map_err(|e| e.to_string())?;
    crate::accounts::fsx::mkdir_private(&state.home.join(".zclaude")).map_err(|e| e.to_string())?;
    crate::accounts::fsx::mkdir_private(&state.temp_dir).map_err(|e| e.to_string())?;
    crate::model::store::write_text_atomic(&state.callback_file, "", 0o600)
        .map_err(|e| e.to_string())?;
    let script = callback_apple_script(
        &state.callback_file.display().to_string(),
        &state.scheme,
        &restore_target(&state.previous_handler),
    );
    let app_path = state.app_path.to_string_lossy().into_owned();
    let mut compile: Vec<&str> = vec!["-o", app_path.as_str()];
    for line in &script {
        compile.push("-e");
        compile.push(line.as_str());
    }
    checked(
        runner.as_ref(),
        OSACOMPILE,
        &compile,
        "compiling the callback app",
    )?;
    let plist = state.app_path.join("Contents").join("Info.plist");
    let plist = plist.to_string_lossy().into_owned();
    checked(
        runner.as_ref(),
        PLUTIL,
        &[
            "-insert",
            "CFBundleIdentifier",
            "-string",
            &state.bundle_id,
            &plist,
        ],
        "setting CFBundleIdentifier",
    )?;
    checked(
        runner.as_ref(),
        PLUTIL,
        &["-insert", "LSUIElement", "-bool", "true", &plist],
        "setting LSUIElement",
    )?;
    checked(
        runner.as_ref(),
        LSREGISTER,
        &["-f", state.app_path.to_string_lossy().as_ref()],
        "registering the callback app",
    )?;
    let journal = json!({
        "appPath": state.app_path,
        "bundleId": state.bundle_id,
        "pid": std::process::id(),
        "previousHandler": state.previous_handler,
        "scheme": state.scheme,
    });
    crate::model::store::write_json_atomic(&state.journal, &journal, 0o600)
        .map_err(|e| e.to_string())?;
    set_handler(
        runner.as_ref(),
        &state.scheme,
        &state.bundle_id,
        "registering the callback handler",
    )?;
    state.handler_changed = true;
    Ok(())
}

fn cleanup(state: &State) {
    let runner = state.runner.as_ref();
    let current = current_handler(runner, &state.scheme).unwrap_or_default();
    if state.handler_changed && current == state.bundle_id {
        let _ = set_handler(
            runner,
            &state.scheme,
            &restore_target(&state.previous_handler),
            "restoring the previous URL handler",
        );
    }
    unregister_app(runner, state.app_path.to_string_lossy().as_ref());
    let _ = std::fs::remove_dir_all(&state.app_path);
    let _ = std::fs::remove_dir_all(&state.temp_dir);
    if read_journal(&state.journal, &state.home)
        .and_then(|r| {
            r.get("bundleId")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .is_some_and(|bundle| bundle == state.bundle_id)
    {
        let _ = std::fs::remove_file(&state.journal);
    }
}
