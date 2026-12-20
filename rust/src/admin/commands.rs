//! The `zclaude` commands this area owns: help, version, `self ...` and `setup editor`.
//!
//! Local by design (they must work while the daemon is down): help, version, `self log`,
//! `self update`, `self install`, `self uninstall`'s file half, and `setup editor` when the
//! daemon is not running. Everything that reads or changes the daemon's state goes through its API.

use std::io::Write as _;

use crate::model::api::{Client, ErrorKind};
use crate::model::cli::{
    CliError, Outcome, Parsed, Stream, Style, error, exit, info, interactive, out, paint,
    print_json, success, warn,
};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

use crate::admin::update::Outcome as Updated;
use crate::admin::{doctor, editor, help, install, layout, logger_view, ops};
use crate::service::system::Restart;

const SELF_SUBCOMMANDS: [&str; 8] = [
    "info",
    "log",
    "doctor",
    "update",
    "uninstall",
    "install",
    "services",
    "renew",
];
const CONSOLE_KEYS_URL: &str = "https://z.ai/manage-apikey/apikey-list";

pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    match parsed.command.as_str() {
        "help" => {
            out_raw(&help::help_text(parsed.arg(0), ops::VERSION));
            Ok(exit::OK)
        }
        "version" => version(env),
        "self" => self_group(parsed, env),
        "setup" if parsed.arg(0) == Some("editor") => editor_command(parsed, env),
        other => Err(CliError::usage(format!(
            "`zclaude {other}` is not a command of this area."
        ))),
    }
}

/// Text that already ends in a newline, on stdout.
fn out_raw(text: &str) {
    out(text.trim_end_matches('\n'));
}

fn home_of(env: &Env) -> Result<Home, CliError> {
    Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))
}

fn version(env: &Env) -> Outcome {
    let home = home_of(env)?;
    let (bin, found) = ops::claude_code(env, &home);
    let claude = bin.map_or_else(
        || "not found".to_owned(),
        |bin| found.unwrap_or_else(|| bin.display().to_string()),
    );
    out(&format!("zclaude {}\nclaude {claude}", ops::VERSION));
    Ok(exit::OK)
}

fn self_group(parsed: &Parsed, env: &Env) -> Outcome {
    let Some(sub) = parsed.arg(0) else {
        return Err(CliError::usage("`zclaude self` needs a subcommand.")
            .with_hint(format!("One of: {}.", SELF_SUBCOMMANDS[..6].join(", "))));
    };
    let home = home_of(env)?;
    match sub {
        "info" => Ok(self_info(parsed, env, &home)),
        "log" => self_log(parsed, env),
        "doctor" => self_doctor(parsed, env, &home),
        "update" => self_update(parsed, env, &home),
        "uninstall" => self_uninstall(parsed, env, &home),
        "install" => self_install(env, &home),
        "services" => self_services(parsed, &home),
        "renew" => {
            let value = Client::connect(&home)?.post("renew", &json!({}))?;
            print_json(&value);
            Ok(exit::OK)
        }
        other => Err(
            CliError::usage(format!("`zclaude self {other}` is not a command."))
                .with_hint(format!("One of: {}.", SELF_SUBCOMMANDS[..6].join(", "))),
        ),
    }
}

fn label(text: &str) -> String {
    paint(&format!("{text:<12}"), Style::Grey, Stream::Stdout)
}

fn grey(text: &str) -> String {
    paint(text, Style::Grey, Stream::Stdout)
}

/// `zclaude self info`: versions, paths and every account.
fn self_info(parsed: &Parsed, env: &Env, home: &Home) -> i32 {
    let (claude_bin, claude_version) = ops::claude_code(env, home);
    let described = ops::describe(home, env, false);
    let profiles = Client::connect(home).and_then(|c| c.get("profiles"));
    let log = crate::model::logger::log_file_path();
    let inherited = env.pick("CLAUDE_CONFIG_DIR");
    if parsed.flag("json") {
        print_json(&json!({
            "zclaude": ops::VERSION,
            "claude": { "path": claude_bin, "version": claude_version },
            "home": home.root(),
            "install": described.get("install"),
            "latest": described.get("latest"),
            "profiles": profiles.as_ref().ok(),
            "inheritedConfigDir": inherited,
            "log": log,
        }));
        return exit::OK;
    }
    out(&format!(
        "{}{} {}",
        label("zclaude"),
        ops::VERSION,
        grey(&home.root().display().to_string())
    ));
    let install = described
        .pointer("/install/path")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let kind = described
        .pointer("/install/kind")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    out(&format!(
        "{}{install} {}",
        label("binary"),
        grey(&format!("({kind})"))
    ));
    out(&format!(
        "{}{}",
        label("claude"),
        claude_bin.as_ref().map_or_else(
            || "not found".to_owned(),
            |p| format!(
                "{}{}",
                p.display(),
                claude_version.map_or_else(String::new, |v| format!(" ({v})"))
            )
        )
    ));
    match &profiles {
        Ok(value) => print_profiles(value),
        Err(e) => out(&format!(
            "{}{}",
            label("profiles"),
            grey(&format!("unknown: {}", e.message))
        )),
    }
    out(&format!(
        "{}{}",
        label("log"),
        log.map_or_else(|| "disabled".to_owned(), |p| p.display().to_string())
    ));
    if let Some(dir) = inherited {
        out(&format!(
            "{}{dir} {}",
            label("config dir"),
            grey("(inherited from this shell: your default Claude Code login is not visible here)")
        ));
    }
    if described.get("updateAvailable") == Some(&Value::Bool(true)) {
        let latest = described
            .get("latest")
            .and_then(Value::as_str)
            .unwrap_or_default();
        out(&format!(
            "{}{latest} is available: `zclaude self update`",
            label("update")
        ));
    }
    exit::OK
}

/// One line per profile: its name, then whichever of provider and account the daemon gave.
fn print_profiles(value: &Value) {
    let rows = value
        .as_array()
        .or_else(|| value.get("profiles").and_then(Value::as_array))
        .map_or(&[][..], Vec::as_slice);
    if rows.is_empty() {
        out(&format!(
            "{}none yet; `zclaude account add` makes one",
            label("profiles")
        ));
    }
    for (index, row) in rows.iter().enumerate() {
        let text = |key: &str| row.get(key).and_then(Value::as_str);
        let detail = [text("provider"), text("account")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        out(&format!(
            "{}{} {}",
            label(if index == 0 { "profiles" } else { "" }),
            text("name").unwrap_or("?"),
            grey(&detail)
        ));
    }
}

/// `zclaude self log`: the last run's log.
fn self_log(parsed: &Parsed, env: &Env) -> Outcome {
    let logs = crate::model::logger::list_logs(env);
    let Some(latest) = logs.first() else {
        let dir = crate::model::logger::logs_dir(env)
            .map_or_else(String::new, |d| d.display().to_string());
        return Err(CliError::usage(format!(
            "No run logs yet (looked in {dir})."
        )));
    };
    if parsed.flag("pathOnly") {
        out(&latest.display().to_string());
        return Ok(exit::OK);
    }
    let entries = logger_view::read(latest)?;
    if parsed.flag("json") {
        print_json(&Value::Array(entries));
        return Ok(exit::OK);
    }
    out(&paint(
        &latest.display().to_string(),
        Style::Grey,
        Stream::Stdout,
    ));
    for entry in &entries {
        out(&crate::model::logger::format_entry(entry));
    }
    Ok(exit::OK)
}

fn self_doctor(parsed: &Parsed, env: &Env, home: &Home) -> Outcome {
    let exe = ops::current_exe()?;
    let report = doctor::run(home, env, &exe, ops::VERSION);
    if parsed.flag("json") {
        print_json(&report);
    } else {
        for check in report
            .get("checks")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let text = |key: &str| check.get(key).and_then(Value::as_str).unwrap_or_default();
            let line = format!("{:<12} {}", text("name"), text("detail"));
            match text("status") {
                "ok" => success(&line),
                "warn" => warn(&line),
                _ => error(&line),
            }
            if !text("hint").is_empty() && text("status") != "ok" {
                info(text("hint"));
            }
        }
    }
    Ok(if report.get("ok") == Some(&Value::Bool(true)) {
        exit::OK
    } else {
        exit::INTERNAL
    })
}

/// `zclaude self update [--force]`.
fn self_update(parsed: &Parsed, env: &Env, home: &Home) -> Outcome {
    let force = parsed.flag("force");
    let report = ops::perform_update(home, env, force)?;
    match report.outcome {
        Updated::UpToDate => {
            success(&format!(
                "zclaude {} is already the newest version.",
                report.from
            ));
            info("`zclaude self update --force` installs the latest release anyway.");
        }
        Updated::Updated => {
            success(&format!(
                "Updated zclaude {} -> {} ({}).",
                report.from,
                report.to,
                report.path.display()
            ));
            match crate::service::system::restart_daemon(home, env) {
                Restart::NotRunning => {}
                Restart::Restarted => info("The daemon restarted on the new version."),
                Restart::NotAService => info(
                    "The daemon was started by hand and still runs the old version: stop it and run `zclaude router serve` again, or `zclaude setup services`.",
                ),
            }
            mention_stale_extension(env);
        }
    }
    Ok(exit::OK)
}

/// An update does not touch the copy inside the editor; saying so costs one line.
fn mention_stale_extension(env: &Env) {
    let status = editor::status(env, std::env::consts::OS);
    let Some(packaged) = status.get("packaged").and_then(Value::as_str) else {
        return;
    };
    let stale = status
        .get("editors")
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|r| {
                r.get("state").and_then(Value::as_str) == Some("installed")
                    && r.get("version").and_then(Value::as_str) != Some(packaged)
            })
        });
    if stale {
        info(&format!(
            "The VS Code status bar item is older than {packaged}. Update it with `zclaude setup editor`."
        ));
    }
}

fn self_install(env: &Env, home: &Home) -> Outcome {
    let exe = ops::current_exe()?;
    let done = install::install_self(&exe, home, env, std::env::consts::OS)?;
    success(&format!(
        "zclaude is installed at {}.",
        done.binary.display()
    ));
    if let Some(link) = &done.link {
        info(&format!("Linked {}.", link.display()));
    }
    if let Some(profile) = &done.profile {
        info(&format!(
            "Added {} to PATH in {} (open a new terminal).",
            layout::bin_dir(home).display(),
            profile.display()
        ));
    }
    if let Some(note) = &done.note {
        warn(note);
    }
    info("`zclaude setup services` starts the daemon.");
    Ok(exit::OK)
}

/// `self services`: have the daemon rewrite its services and shims to run this binary.
fn self_services(parsed: &Parsed, home: &Home) -> Outcome {
    let client = Client::connect(home)?;
    let services = client.post("setup/services", &json!({}))?;
    let shims = client.post("setup/shims", &json!({}))?;
    if parsed.flag("json") {
        print_json(&json!({ "services": services, "shims": shims }));
    } else {
        success("Services and shims now run this installation.");
    }
    Ok(exit::OK)
}

fn confirmed(question: &str) -> bool {
    let _ = write!(std::io::stderr(), "{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).is_ok() && answer.trim().to_lowercase().starts_with('y')
}

/// The profile names in a `GET profiles` answer.
fn profile_names(value: &Value) -> Vec<String> {
    value
        .as_array()
        .or_else(|| value.get("profiles").and_then(Value::as_array))
        .map_or_else(Vec::new, |rows| {
            rows.iter()
                .filter_map(|r| r.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
}

/// `zclaude self uninstall [--keep-config] [--yes] [--force]`.
fn self_uninstall(parsed: &Parsed, env: &Env, home: &Home) -> Outcome {
    let keep = parsed.flag("keepConfig");
    if interactive()
        && !parsed.flag("yes")
        && !confirmed("Remove zclaude, its profiles and their logins from this machine?")
    {
        return Err(CliError::usage("Nothing was removed."));
    }
    if !keep {
        remove_through_daemon(parsed, home)?;
        for result in editor::uninstall_all(env, std::env::consts::OS)
            .get("editors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if result.get("removed") == Some(&Value::Bool(true)) {
                info(&format!(
                    "Removed the status bar item from {}.",
                    result
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or("an editor")
                ));
            }
        }
    }
    let exe = ops::current_exe()?;
    if layout::kind_of(&exe, home) == layout::Kind::Checkout {
        info("This is a source build: delete the build and any link you made to it.");
    }
    for path in install::remove_traces(home, env) {
        info(&format!("Removed {}.", path.display()));
    }
    if keep {
        let _ = std::fs::remove_file(layout::managed_binary(home));
        info(&format!("Kept {} (settings, logs).", home.root().display()));
    } else if let Err(e) = std::fs::remove_dir_all(home.root()) {
        warn(&format!("Could not remove {}: {e}", home.root().display()));
    } else {
        info(&format!("Removed {}.", home.root().display()));
    }
    success("zclaude is gone from this machine.");
    info(&format!(
        "The API key still exists on your Z.ai account. Revoke it at {CONSOLE_KEYS_URL} if you no longer need it."
    ));
    Ok(exit::OK)
}

/// Sign out and remove every profile, then the renewal, the shims and the services, through the
/// daemon that owns them. Without a daemon only `--force` goes on (files and the editor item only).
fn remove_through_daemon(parsed: &Parsed, home: &Home) -> Result<(), CliError> {
    let client = match Client::connect(home) {
        Ok(client) => client,
        Err(e) if parsed.flag("force") => {
            warn(&format!(
                "{} Profiles, logins, services and shims were not removed through it.",
                e.message
            ));
            return Ok(());
        }
        Err(e) => {
            return Err(CliError::from(e).with_hint(
                "Start the daemon so profiles, logins, shims and services are removed properly (`zclaude router serve`), or pass --force to remove only files, or --keep-config.",
            ));
        }
    };
    let names = profile_names(&client.get("profiles")?);
    for name in &names {
        client.delete(&format!("profiles/{name}"))?;
    }
    if !names.is_empty() {
        info(&format!(
            "Removed {} profile(s) and signed out: {}.",
            names.len(),
            names.join(", ")
        ));
    }
    for part in ["setup/renewal", "setup/shims", "setup/services"] {
        match client.delete(part) {
            Ok(_) => info(&format!("Removed {part}.")),
            // The service removal stops the daemon, which may drop the reply.
            Err(e) if part == "setup/services" && e.kind == ErrorKind::Upstream => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// What `setup editor` was asked to do, and the API call that does it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EditorOp {
    Status,
    Install,
    Remove,
}

impl EditorOp {
    const fn method(self) -> &'static str {
        match self {
            Self::Status => "GET",
            Self::Install => "POST",
            Self::Remove => "DELETE",
        }
    }

    /// The same work done in this process, for when no daemon runs.
    fn local(self, home: &Home, env: &Env) -> Result<Value, CliError> {
        let os = std::env::consts::OS;
        Ok(match self {
            Self::Status => editor::status(env, os),
            Self::Install => editor::install_all(home, env, os)?,
            Self::Remove => editor::uninstall_all(env, os),
        })
    }
}

/// `zclaude setup editor [--remove] [--json]` and `setup editor status`.
fn editor_command(parsed: &Parsed, env: &Env) -> Outcome {
    let home = home_of(env)?;
    let op = match parsed.arg(1) {
        None if parsed.flag("remove") => EditorOp::Remove,
        None => EditorOp::Install,
        Some("status") => EditorOp::Status,
        Some(_) => return Err(CliError::usage("`zclaude setup` takes one part at a time.")),
    };
    let report =
        match Client::connect(&home).and_then(|c| c.call(op.method(), "setup/editor", None)) {
            Ok(value) => value,
            Err(e) if e.kind == ErrorKind::Upstream => op.local(&home, env)?,
            Err(e) => return Err(e.into()),
        };
    Ok(render_editor(&report, op, parsed.flag("json")))
}

fn render_editor(report: &Value, op: EditorOp, json: bool) -> i32 {
    let rows = report
        .get("editors")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let all_failed = !rows.is_empty()
        && rows
            .iter()
            .all(|r| r.get("ok") == Some(&Value::Bool(false)));
    if json {
        print_json(report);
        return if op == EditorOp::Install && all_failed {
            exit::INTERNAL
        } else {
            exit::OK
        };
    }
    if rows.is_empty() {
        warn("No VS Code-shaped editor was found on this machine.");
        info(
            "Looked for code, code-insiders, cursor, windsurf and codium on PATH and in the usual install locations.",
        );
        return exit::OK;
    }
    let text = |row: &Value, key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    match op {
        EditorOp::Install => {
            let version = report.get("version").and_then(Value::as_str).map_or_else(
                || "the zclaude extension".to_owned(),
                |v| format!("zclaude {v}"),
            );
            for row in rows {
                if row.get("ok") == Some(&Value::Bool(true)) {
                    success(&format!("Installed {version} into {}.", text(row, "label")));
                } else {
                    warn(&format!(
                        "Could not install into {}: {}",
                        text(row, "label"),
                        text(row, "detail")
                    ));
                }
            }
            if all_failed {
                return exit::INTERNAL;
            }
            info(
                "Reload the editor window to pick it up (Command Palette: Developer: Reload Window).",
            );
        }
        EditorOp::Remove => {
            for row in rows {
                let label = text(row, "label");
                if row.get("removed") == Some(&Value::Bool(true)) {
                    success(&format!("Removed {} from {label}.", editor::EXTENSION_ID));
                } else if row.get("ok") == Some(&Value::Bool(true)) {
                    info(&format!("{label} did not have it."));
                } else {
                    warn(&format!(
                        "Could not remove it from {label}: {}",
                        text(row, "detail")
                    ));
                }
            }
        }
        EditorOp::Status => render_status(report, rows),
    }
    exit::OK
}

fn render_status(report: &Value, rows: &[Value]) {
    let packaged = report.get("packaged").and_then(Value::as_str);
    info(&format!(
        "Packaged extension: {} {}",
        editor::EXTENSION_ID,
        packaged.unwrap_or("unknown")
    ));
    for row in rows {
        let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
        let label = format!("  {:<18}", text("label"));
        match text("state") {
            "installed" => {
                let older = if packaged.is_some_and(|p| p != text("version")) {
                    "  (older than the packaged one)"
                } else {
                    ""
                };
                info(&format!("{label} {}{older}", text("version")));
            }
            "absent" => info(&format!("{label} not installed")),
            _ => warn(&format!("{label} could not be asked: {}", text("detail"))),
        }
    }
}
