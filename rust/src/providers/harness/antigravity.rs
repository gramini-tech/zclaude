//! Google Antigravity's CLI as a harness: the unmodified `agy` binary serving ACP
//! (`agy acp`), signed in by the owner through its own terminal login in an environment of
//! its own. zclaude never reads, copies or swaps its credential, never passes
//! `--dangerously-skip-permissions`, and hands it whole tasks (Antigravity's terms, section
//! 6), never a model call at a time.
//!
//! Nothing here has run against the real `agy`: the command line follows its public ACP guide,
//! the usage parser follows a synthetic fixture (see [`tests`]), and the isolation variable is
//! [`CONFIG_ROOT_ENV`].

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::acp::{AcpModel, launch_line};
use super::{Command, Harness, HarnessId, HarnessLogin, models_over_acp};
use crate::model::tiers::{Tier, Tiers};
use crate::providers::{Isolation, ModelEntry, Window, WindowSource, WindowStatus};

/// The variable that moves `agy`'s configuration and credential to a login's own root. The
/// isolation proof (which variable moves them, whether the keyring entry is keyed per root, and
/// the file-store fallback) decides it; until then `HOME`, which `agy`'s `~/.gemini` paths
/// follow on every platform.
pub const CONFIG_ROOT_ENV: &str = "HOME";

/// The limit on `agy usage --json`.
const USAGE_LIMIT: Duration = Duration::from_secs(30);

/// The `agy` harness.
#[derive(Debug, Clone)]
pub struct Antigravity {
    program: String,
    sandbox: bool,
    tiers: Tiers,
}

impl Antigravity {
    /// `agy` on the PATH, without its terminal sandbox, tiers from `tiers`.
    #[must_use]
    pub fn new(tiers: Tiers) -> Self {
        Self {
            program: "agy".to_owned(),
            sandbox: false,
            tiers,
        }
    }

    /// Start it with `--sandbox` (set where the login's machine offers the terminal sandbox).
    #[must_use]
    pub fn with_sandbox(mut self, available: bool) -> Self {
        self.sandbox = available;
        self
    }

    /// A different binary path (an absolute path, as editors require; a test double).
    #[must_use]
    pub fn with_program(mut self, program: &str) -> Self {
        program.clone_into(&mut self.program);
        self
    }

    fn env(root: &Path) -> Vec<(String, String)> {
        vec![(
            CONFIG_ROOT_ENV.to_owned(),
            root.to_string_lossy().into_owned(),
        )]
    }

    /// The model of `tier` among a session's models (`None`: the agent's own default).
    #[must_use]
    pub fn model_for(&self, models: &[AcpModel], tier: Tier) -> Option<String> {
        models
            .iter()
            .find(|m| self.tiers.of(&m.id) == Some(tier))
            .map(|m| m.id.clone())
    }
}

impl Harness for Antigravity {
    fn id(&self) -> HarnessId {
        HarnessId::Antigravity
    }

    fn isolation(&self) -> Isolation {
        Isolation::PerDir {
            env: CONFIG_ROOT_ENV,
        }
    }

    fn command(&self, login: &HarnessLogin, cwd: &Path) -> Command {
        let mut args = vec![
            "acp".to_owned(),
            "--process-per-session".to_owned(),
            "--add-dir".to_owned(),
            cwd.to_string_lossy().into_owned(),
        ];
        if self.sandbox {
            args.push("--sandbox".to_owned());
        }
        Command {
            program: self.program.clone(),
            args,
            env: Self::env(&login.root),
            over_ssh: None,
        }
    }

    /// `agy acp --login`: the interactive sign-in by pasted code, which works over a pty and
    /// over ssh. (Per its ACP guide; the owner's first sign-in confirms what it does after.)
    fn sign_in(&self, root: &Path) -> Command {
        Command {
            program: self.program.clone(),
            args: vec!["acp".to_owned(), "--login".to_owned()],
            env: Self::env(root),
            over_ssh: None,
        }
    }

    fn usage(&self, login: &HarnessLogin) -> Result<Vec<Window>, String> {
        let (program, args) = launch_line(&Command {
            program: self.program.clone(),
            args: vec!["usage".to_owned(), "--json".to_owned()],
            env: Self::env(&login.root),
            over_ssh: None,
        });
        let mut process = std::process::Command::new(program);
        process.args(args);
        for (key, value) in Self::env(&login.root) {
            process.env(key, value);
        }
        let ran = crate::model::proc::run(&mut process, None, USAGE_LIMIT)
            .map_err(|e| format!("{} usage: {e}", self.program))?;
        if ran.timed_out {
            return Err("agy usage timed out".to_owned());
        }
        if !ran.ok {
            return Err(format!("agy usage failed: {}", ran.text()));
        }
        parse_usage(&ran.stdout, now_ms())
    }

    fn models(&self, login: &HarnessLogin) -> Result<Vec<ModelEntry>, String> {
        models_over_acp(self, &self.tiers, login)
    }

    fn enabled(&self) -> bool {
        true
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// The windows in `agy usage --json`. The shape is read leniently, because it is unverified:
/// the windows are an array under `windows`, `limits`, `quotas` or `usage` (or the whole
/// output is the array); each has a `name` (or `window`), a percentage used under
/// `used_percent`, `percent_used`, `usage_percent` or `percentage` (0 to 100), a reset as
/// `resets_at` (RFC 3339, or epoch seconds or milliseconds) or `resets_in_seconds`, and
/// optionally a `status`. An entry with no percentage is skipped; an output with no window at all
/// is an error, so a changed format is seen rather than read as an empty account.
///
/// # Errors
///
/// The text is not JSON, or holds no window.
pub fn parse_usage(text: &str, now_ms: f64) -> Result<Vec<Window>, String> {
    use serde_json::Value;
    let value: Value =
        serde_json::from_str(text.trim()).map_err(|e| format!("agy usage is not JSON: {e}"))?;
    let list = if value.is_array() {
        Some(&value)
    } else {
        ["windows", "limits", "quotas", "usage"]
            .iter()
            .find_map(|k| value.get(k).filter(|v| v.is_array()))
    };
    let entries = list
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let windows: Vec<Window> = entries
        .iter()
        .filter_map(|entry| {
            let name = entry
                .get("name")
                .or_else(|| entry.get("window"))
                .and_then(Value::as_str)?;
            let pct = [
                "used_percent",
                "percent_used",
                "usage_percent",
                "percentage",
            ]
            .iter()
            .find_map(|k| entry.get(k).and_then(Value::as_f64))?;
            let resets_at_ms = entry.get("resets_at").and_then(reset_ms).or_else(|| {
                entry
                    .get("resets_in_seconds")
                    .and_then(Value::as_f64)
                    .map(|s| now_ms + s * 1000.0)
            });
            let status = match entry
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("allowed" | "ok") => Some(WindowStatus::Allowed),
                Some("warning") => Some(WindowStatus::Warning),
                Some("rejected" | "exhausted" | "blocked" | "critical") => {
                    Some(WindowStatus::Rejected)
                }
                _ => None,
            };
            Some(Window {
                name: window_name(name),
                pct,
                resets_at_ms,
                critical: status == Some(WindowStatus::Rejected),
                status,
                binds: Vec::new(),
                source: WindowSource::Poll,
            })
        })
        .collect();
    if windows.is_empty() {
        return Err("agy usage lists no window".to_owned());
    }
    Ok(windows)
}

#[allow(clippy::cast_precision_loss)] // epoch milliseconds are far below 2^52
fn reset_ms(value: &serde_json::Value) -> Option<f64> {
    if let Some(text) = value.as_str() {
        return chrono::DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|t| t.timestamp_millis() as f64);
    }
    let n = value.as_f64()?;
    Some(if n > 1e11 { n } else { n * 1000.0 })
}

/// The window names the ranking reads: `fiveHour`, `weekly`, `daily`, else the lowercased name.
fn window_name(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains('5') && lower.contains("hour") || lower.contains("five") {
        "fiveHour".to_owned()
    } else if lower.contains("week") {
        "weekly".to_owned()
    } else if lower.contains("day") || lower.contains("daily") {
        "daily".to_owned()
    } else {
        lower
    }
}

#[cfg(test)]
#[path = "antigravity_tests.rs"]
mod tests;
