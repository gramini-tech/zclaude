//! The `cdeck` commands this area owns: help, version, `self ...` and `setup editor`.
//!
//! Local by design (they must work while the daemon is down): help, version, `self log`,
//! `self update`, `self install`, `self uninstall`'s file and service half, and `setup editor`.
//! Everything that reads or changes the daemon's state goes through its API.

use std::path::{Path, PathBuf};

use crate::model::api::{Api, ApiError, Client};
use crate::model::cli::{
    CliError, Outcome, Parsed, Stream, Style, error, exit, info, interactive, out, paint,
    print_json, success, warn,
};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

use crate::admin::editor::{Editors, Installed as LiveEditors};
use crate::admin::update::Outcome as Updated;
use crate::admin::{doctor, editor, help, install, layout, logger_view, ops};
use crate::former::adopt;
use crate::launch::envs::vars_of;
use crate::model::keychain::SystemKeychain;
use crate::service::manager::{Run, SystemRun};
use crate::service::system::Restart;

/// `self renew` is the renewal schedule's own entry (the binary routes it before this area).
const SELF_SUBCOMMANDS: [&str; 7] = [
    "info",
    "log",
    "doctor",
    "update",
    "uninstall",
    "install",
    "restore-home",
];
use crate::providers::zai::KEYS_PAGE as CONSOLE_KEYS_URL;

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
            "`cdeck {other}` is not a command of this area."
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
    out(&format!("cdeck {}\nclaude {claude}", ops::VERSION));
    Ok(exit::OK)
}

fn self_group(parsed: &Parsed, env: &Env) -> Outcome {
    let Some(sub) = parsed.arg(0) else {
        return Err(CliError::usage("`cdeck self` needs a subcommand.")
            .with_hint(format!("One of: {}.", SELF_SUBCOMMANDS.join(", "))));
    };
    let home = home_of(env)?;
    match sub {
        "info" => Ok(self_info(parsed, env, &home)),
        "log" => self_log(parsed, env),
        "doctor" => self_doctor(parsed, env, &home),
        "update" => self_update(parsed, env, &home),
        "uninstall" => self_uninstall(parsed, env, &home),
        "install" => self_install(env, &home),
        "restore-home" => self_restore_home(parsed, env, &home),
        other => Err(
            CliError::usage(format!("`cdeck self {other}` is not a command."))
                .with_hint(format!("One of: {}.", SELF_SUBCOMMANDS.join(", "))),
        ),
    }
}

fn label(text: &str) -> String {
    paint(&format!("{text:<12}"), Style::Grey, Stream::Stdout)
}

fn grey(text: &str) -> String {
    paint(text, Style::Grey, Stream::Stdout)
}

/// `cdeck self info`: versions, paths and every account.
fn self_info(parsed: &Parsed, env: &Env, home: &Home) -> i32 {
    let (claude_bin, claude_version) = ops::claude_code(env, home);
    let described = ops::describe(home, env, false);
    let profiles = Client::connect(home).and_then(|c| c.get("profiles"));
    let log = crate::model::logger::log_file_path();
    let inherited = env.pick("CLAUDE_CONFIG_DIR");
    if parsed.flag("json") {
        print_json(&json!({
            "cdeck": ops::VERSION,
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
        label("cdeck"),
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
            "{}{latest} is available: `cdeck self update`",
            label("update")
        ));
    }
    exit::OK
}

/// One line per profile: its name, then whichever of provider and account the daemon gave.
fn print_profiles(value: &Value) {
    let rows = value.as_array().map_or(&[][..], Vec::as_slice);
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

/// `cdeck self log`: the last run's log.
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

/// `cdeck self update [--force]`.
fn self_update(parsed: &Parsed, env: &Env, home: &Home) -> Outcome {
    let force = parsed.flag("force");
    let report = ops::perform_update(home, env, force)?;
    match report.outcome {
        Updated::UpToDate => {
            success(&format!(
                "cdeck {} is already the newest version.",
                report.from
            ));
            info("`cdeck self update --force` installs the latest release anyway.");
        }
        Updated::Updated => {
            success(&format!(
                "Updated cdeck {} -> {} ({}).",
                report.from,
                report.to,
                report.path.display()
            ));
            for path in &report.shims.relinked {
                info(&format!("Linked {} to the new binary.", path.display()));
            }
            for path in &report.shims.copies {
                warn(&format!(
                    "{} is a copy, not a link: its directory is on another volume than the binary.",
                    path.display()
                ));
            }
            if let Some(failed) = &report.shims.failed {
                warn(&format!(
                    "A shim still starts the old binary ({failed}); `cdeck setup shims` relinks it."
                ));
            }
            let after = crate::service::system::restart_after_update(home, env);
            for name in &after.services {
                info(&format!("The {name} service restarted on the new version."));
            }
            match after.daemon {
                Restart::NotRunning => {}
                Restart::Restarted => info("The daemon restarted on the new version."),
                Restart::NotAService => info(&format!(
                    "The daemon was started by hand and still runs {}: stop it, then run `cdeck router serve` again (or `cdeck setup services`, which runs it for you).",
                    report.from
                )),
            }
            mention_stale_extension(env);
        }
    }
    Ok(exit::OK)
}

/// An update does not touch the copy inside the editor; saying so costs one line.
fn mention_stale_extension(env: &Env) {
    let status = LiveEditors { env }.status();
    if let Some(packaged) = editor::outdated(&status) {
        info(&format!(
            "The VS Code status bar item is older than {packaged}. Update it with `cdeck setup editor`."
        ));
    }
}

fn self_install(env: &Env, home: &Home) -> Outcome {
    let exe = ops::current_exe()?;
    let moved = adopt_former(env, home)?;
    let done = install::install_self(&exe, home, env, std::env::consts::OS)?;
    success(&format!("cdeck is installed at {}.", done.binary.display()));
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
    if done.user_path {
        info(&format!(
            "Added {} to your PATH (open a new terminal).",
            layout::bin_dir(home).display()
        ));
    }
    if let Some(note) = &done.note {
        warn(note);
    }
    if moved.services.is_empty() {
        info("`cdeck setup services` starts the daemon.");
    }
    put_back(env, home, &done.binary, &moved);
    crate::former::node::remove_program(home);
    Ok(exit::OK)
}

/// Move what the version before the rename left on this machine, when there is any.
fn adopt_former(env: &Env, home: &Home) -> Result<adopt::Moved, CliError> {
    if !adopt::pending(home) {
        return Ok(adopt::Moved::default());
    }
    let moved = adopt::adopt(home, &live_machine(env, &LiveEditors { env }))?;
    if let Some(line) = adopt::moved_line(&moved) {
        success(&line);
    }
    for what in &moved.left {
        warn(what);
    }
    Ok(moved)
}

fn live_machine<'a>(
    env: &'a Env,
    editors: &'a LiveEditors<'a>,
) -> adopt::Machine<'a, SystemKeychain> {
    adopt::Machine {
        env,
        run: &SystemRun,
        keychain: &SystemKeychain,
        editors,
    }
}

/// Set up under this name what the machine had under the old one.
fn put_back(env: &Env, home: &Home, binary: &Path, moved: &adopt::Moved) {
    for def in crate::service::defs::SERVICES {
        if moved.services.contains(&def.name) {
            let done = crate::service::system::install(home, env, def);
            match done.detail.filter(|_| !done.installed) {
                Some(detail) => warn(&format!("The {} service did not start: {detail}", def.name)),
                None => info(&format!(
                    "The {} service runs under its new name.",
                    def.name
                )),
            }
        }
    }
    if moved.renewal {
        let done = crate::service::system::install_renewal(home, env);
        if let Some(detail) = done.detail.filter(|_| !done.installed) {
            warn(&format!("The renewal schedule is not in place: {detail}"));
        }
    }
    if moved.shims
        && let Err(error) = crate::launch::shims::install_shims(home, &vars_of(env), binary)
    {
        warn(&format!(
            "The claude shims were not written: {error}; run `cdeck setup shims`."
        ));
    }
    if moved.mcp > 0
        && let Err(error) = crate::mcp::register::install_everywhere(home, env, binary)
    {
        warn(&format!(
            "The MCP server was not registered: {error}; run `cdeck setup mcp`."
        ));
    }
    if moved.extension {
        match (LiveEditors { env }).install_all(home) {
            Ok(report) => {
                render_editor(&report, EditorOp::Install, false);
            }
            Err(error) => warn(&format!(
                "The status bar item was not installed: {error}; run `cdeck setup editor`."
            )),
        }
    }
}

/// `cdeck self restore-home [--yes]`: give this machine back to zclaude 0.7.0.
fn self_restore_home(parsed: &Parsed, env: &Env, home: &Home) -> Outcome {
    if !parsed.flag("yes")
        && (!interactive() || !confirmed("Give this machine back to zclaude 0.7.0?")?)
    {
        return Err(CliError::usage("Nothing was changed.")
            .with_hint("Pass --yes to go back without being asked."));
    }
    let moved = adopt::restore(home, &live_machine(env, &LiveEditors { env }))?;
    for what in &moved.left {
        warn(what);
    }
    success(adopt::RESTORED);
    info(adopt::AFTER_RESTORE);
    Ok(exit::OK)
}

fn confirmed(question: &str) -> Result<bool, CliError> {
    let answer = crate::ui::wizard::choose(
        question,
        &[("No, keep it", "no"), ("Yes, remove it", "yes")],
        "no",
    )?;
    Ok(answer == "yes")
}

/// The registered profiles' names in a `GET profiles` answer: the default login is
/// listed first as a built-in row, which is no profile and has no registry entry to remove.
pub(crate) fn profile_names(value: &Value) -> Vec<String> {
    value.as_array().map_or_else(Vec::new, |rows| {
        rows.iter()
            .filter(|r| r.get("builtin") != Some(&Value::Bool(true)))
            .filter_map(|r| r.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect()
    })
}

/// What an uninstall reaches outside this process, so a test never touches the real launchd,
/// an editor or the terminal.
struct Effects<'a> {
    /// The service manager's commands.
    run: &'a dyn Run,
    /// The editors' command-line tools.
    editors: &'a dyn Editors,
    /// Whether a person can be asked.
    interactive: bool,
}

/// How the daemon stood when the uninstall began.
enum Found<'a> {
    Running(&'a dyn Api),
    Down(ApiError),
}

/// `cdeck self uninstall [--keep-config] [--yes] [--force]`.
fn self_uninstall(parsed: &Parsed, env: &Env, home: &Home) -> Outcome {
    let client = Client::connect(home);
    let found = match &client {
        Ok(client) => Found::Running(client),
        Err(e) => Found::Down(e.clone()),
    };
    let editors = LiveEditors { env };
    let effects = Effects {
        run: &SystemRun,
        editors: &editors,
        interactive: interactive(),
    };
    uninstall(parsed, env, home, found, &effects)
}

/// The folder an uninstall may delete: the default `~/.cdeck`, or one that holds a file only
/// cdeck writes. `CDECK_HOME=$HOME`, `.` or a shared folder is refused before anything goes.
fn guard_home(home: &Home, env: &Env) -> Result<(), CliError> {
    let root = crate::model::spelling::resolved(home.root());
    let user = env
        .pick("HOME")
        .or_else(|| env.pick("USERPROFILE"))
        .map(|u| crate::model::spelling::resolved(Path::new(u)));
    let refuse = |why: &str| {
        CliError::usage(format!(
            "{} is not a folder cdeck made ({why}); nothing was removed.",
            home.root().display()
        ))
        .with_hint("Point CDECK_HOME at cdeck's own folder, or remove what you want by hand.")
    };
    if !home.root().is_absolute() {
        return Err(refuse("it is not an absolute path"));
    }
    if root.parent().is_none() {
        return Err(refuse("it is the root of the disk"));
    }
    if user.as_deref().is_some_and(|u| u.starts_with(&root)) {
        return Err(refuse("it is your home folder or one above it"));
    }
    let default = user.map(|u| u.join(".cdeck"));
    if default.as_deref() == Some(root.as_path()) || home.is_ours() {
        Ok(())
    } else {
        Err(refuse("it holds none of cdeck's own files"))
    }
}

/// The registered profiles to remove, once none of them has a session running.
fn profiles_to_remove(parsed: &Parsed, api: &dyn Api) -> Result<Vec<String>, CliError> {
    let names = profile_names(&api.get("profiles")?);
    if names.is_empty() || parsed.flag("force") {
        return Ok(names);
    }
    let sessions = api.get("sessions")?;
    let running: Vec<String> = sessions
        .get("sessions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("profile").and_then(Value::as_str))
        .filter(|p| names.iter().any(|n| n == p))
        .map(str::to_owned)
        .collect();
    if running.is_empty() {
        return Ok(names);
    }
    let mut distinct = running.clone();
    distinct.sort();
    distinct.dedup();
    Err(CliError::usage(format!(
        "{} session(s) still run on {}; nothing was removed.",
        running.len(),
        distinct.join(", ")
    ))
    .with_hint("Quit them first, or pass --force to remove the profiles anyway."))
}

/// What an uninstall is for: take off the machine everything cdeck put on it, in the order
/// that never leaves something pointing at a binary that is gone.
///
/// 1. the profiles and their logins, through the daemon that owns them (`--keep-config` keeps them);
/// 2. the shims, the PATH line and the editors' wrapper setting, which `exec` this binary;
/// 3. the services and the renewal schedule, which run it; then the daemon itself;
/// 4. the editor extension, the `cdeck` link and PATH line;
/// 5. only then the binary (and, without `--keep-config`, the home).
///
/// A step that fails stops the run before the binary goes, so it can be run again.
fn uninstall(
    parsed: &Parsed,
    env: &Env,
    home: &Home,
    found: Found<'_>,
    effects: &Effects<'_>,
) -> Outcome {
    let keep = parsed.flag("keepConfig");
    guard_home(home, env)?;
    if !parsed.flag("yes") {
        if !effects.interactive {
            return Err(CliError::usage(
                "Nothing was removed: uninstalling needs a terminal to ask on.",
            )
            .with_hint("Pass --yes to remove cdeck without being asked."));
        }
        if !confirmed("Remove cdeck, its profiles and their logins from this machine?")? {
            return Err(CliError::usage("Nothing was removed."));
        }
    }
    let mut blocked: Vec<String> = Vec::new();
    if !keep {
        match found {
            Found::Running(api) => {
                let names = profiles_to_remove(parsed, api)?;
                let body = json!({ "force": parsed.flag("force") });
                for name in &names {
                    api.call("DELETE", &format!("profiles/{name}"), Some(&body))?;
                }
                if !names.is_empty() {
                    info(&format!(
                        "Removed {} profile(s) and signed out: {}.",
                        names.len(),
                        names.join(", ")
                    ));
                }
            }
            Found::Down(e) if parsed.flag("force") => warn(&format!(
                "{} Profiles and logins were not signed out.",
                e.message
            )),
            Found::Down(e) => {
                return Err(CliError::from(e).with_hint(
                    "Start the daemon so profiles and logins are removed properly (`cdeck router serve`), or pass --force to leave them, or --keep-config.",
                ));
            }
        }
    }
    remove_shims(env, home, &mut blocked);
    remove_services(env, home, effects, &mut blocked);
    remove_extension(effects);
    let traces = install::remove_traces(home, env);
    for path in &traces.links {
        info(&format!("Removed {}.", path.display()));
    }
    for path in &traces.profiles {
        info(&format!("Took the PATH line out of {}.", path.display()));
    }
    if !blocked.is_empty() {
        warn("Not everything was removed:");
        for what in &blocked {
            warn(&format!("  {what}"));
        }
        return Err(CliError::internal(
            "cdeck is only partly removed; its binary and settings were kept.",
        )
        .with_hint(
            "Fix what is listed (or remove it by hand), then run `cdeck self uninstall` again.",
        ));
    }
    let exe = ops::current_exe()?;
    if layout::kind_of(&exe, home) == layout::Kind::Checkout {
        info("This is a source build: delete the build and any link you made to it.");
    }
    if keep {
        remove_binary(home);
        info(&format!("Kept {} (settings, logs).", home.root().display()));
    } else if let Err(e) = adopt::remove_folder(home) {
        warn(&format!("Could not remove {}: {e}", home.root().display()));
    } else {
        info(&format!("Removed {}.", home.root().display()));
    }
    success("cdeck is gone from this machine.");
    info(&format!(
        "The API key still exists on your Z.ai account. Revoke it at {CONSOLE_KEYS_URL} if you no longer need it."
    ));
    Ok(exit::OK)
}

/// The two shims, the PATH line that puts them first, and the editors' wrapper setting.
fn remove_shims(env: &Env, home: &Home, blocked: &mut Vec<String>) {
    match crate::launch::shims::uninstall_shims(home, &vars_of(env)) {
        Ok(done) => {
            for path in &done.rc {
                info(&format!("Took the PATH line out of {}.", path.display()));
            }
            for editor in &done.editors {
                if editor.outcome == crate::launch::editors::Outcome::Removed {
                    info(&format!(
                        "Removed Claude Code's process wrapper setting from {}.",
                        editor.label
                    ));
                }
            }
        }
        Err(e) => blocked.push(format!("the claude shims or their PATH line: {e}")),
    }
    let dir = layout::bin_dir(home);
    match crate::launch::shims::set_user_path(&dir, false) {
        Ok(true) => info(&format!("Took {} off your PATH.", dir.display())),
        Ok(false) => {}
        Err(e) => blocked.push(format!("{} on your PATH: {e}", dir.display())),
    }
}

/// The services and the renewal schedule, then the daemon they started (one run by hand too).
fn remove_services(env: &Env, home: &Home, effects: &Effects<'_>, blocked: &mut Vec<String>) {
    let done = crate::service::system::remove_all(home, env, effects.run);
    for name in &done.removed {
        info(&format!("Removed the {name} service."));
    }
    for name in &done.remaining {
        blocked.push(format!("the {name} service is still on the machine"));
    }
    if crate::service::system::stop_daemon(home) {
        info("Stopped the daemon.");
    }
}

/// The status bar item, out of every editor that has it.
fn remove_extension(effects: &Effects<'_>) {
    for result in effects
        .editors
        .uninstall(editor::EXTENSION_ID)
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

/// `--keep-config` still takes the binary: nothing is left that runs it.
fn remove_binary(home: &Home) {
    let binary: PathBuf = layout::managed_binary(home);
    let _ = std::fs::remove_file(&binary);
    // The folder goes too when nothing else is in it (the shims are already gone).
    let _ = std::fs::remove_dir(layout::bin_dir(home));
}

/// What `setup editor` was asked to do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EditorOp {
    Status,
    Install,
    Remove,
}

impl EditorOp {
    /// The work, done in this process: the editors' tools are found on this shell's PATH, which
    /// a daemon started by launchd or systemd does not have.
    fn run(self, home: &Home, editors: &dyn Editors) -> Result<Value, CliError> {
        Ok(match self {
            Self::Status => editors.status(),
            Self::Install => editors.install_all(home)?,
            Self::Remove => editors.uninstall(editor::EXTENSION_ID),
        })
    }
}

/// `cdeck setup editor [--remove] [--json]` and `setup editor status`.
fn editor_command(parsed: &Parsed, env: &Env) -> Outcome {
    editor_command_with(parsed, &home_of(env)?, &LiveEditors { env })
}

fn editor_command_with(parsed: &Parsed, home: &Home, editors: &dyn Editors) -> Outcome {
    let op = match parsed.arg(1) {
        None if parsed.flag("remove") => EditorOp::Remove,
        None => EditorOp::Install,
        Some("status") => EditorOp::Status,
        Some(_) => return Err(CliError::usage("`cdeck setup` takes one part at a time.")),
    };
    let report = op.run(home, editors)?;
    Ok(render_editor(&report, op, parsed.flag("json")))
}

fn render_editor(report: &Value, op: EditorOp, json: bool) -> i32 {
    let rows = report
        .get("editors")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    // One editor that would not take it is a failed command: the others do not make up for it.
    let any_failed = op != EditorOp::Status
        && rows
            .iter()
            .any(|r| r.get("ok") == Some(&Value::Bool(false)));
    if json {
        print_json(report);
        return if any_failed { exit::INTERNAL } else { exit::OK };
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
                || "the cdeck extension".to_owned(),
                |v| format!("cdeck {v}"),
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
            if any_failed {
                return exit::INTERNAL;
            }
            info(
                "An open window shows it at once. An older item stays beside it until that window is next reloaded; a reload ends the Claude Code sessions running in the window, so wait until they are done.",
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
            if any_failed {
                return exit::INTERNAL;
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

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use super::*;
    use crate::accounts::test_support::{Scratch, add, call};
    use crate::admin::editor::fake::FakeEditors;
    use crate::model::api::ErrorKind;
    use crate::model::cli::parse;
    use crate::model::paths::Home;
    use crate::model::sessions::{self, SessionRecord};
    use crate::model::testkit::in_process_daemon;
    use crate::service::manager::fake::Fake;
    use crate::service::names::Place;

    fn argv(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    fn down() -> Found<'static> {
        Found::Down(ApiError::new(
            ErrorKind::Upstream,
            "the cdeck daemon is not running",
        ))
    }

    /// A scratch machine with what the installer puts on it: the router's and
    /// the renewal's launchd files, the shims with their PATH line, an editor's wrapper
    /// setting, the binary, and a default login that must never be touched.
    struct Machine {
        scratch: Scratch,
        agents: Vec<PathBuf>,
        settings: PathBuf,
        seen: Mutex<Vec<String>>,
        service_runner: Fake,
        editors: FakeEditors,
    }

    impl Machine {
        fn installed() -> Self {
            let scratch = Scratch::new();
            add(&scratch, "work", "anthropic", &json!({}));
            let vars = vars_of(&scratch.env);
            let place = Place::from_env(&scratch.home, &scratch.env);
            let agents: Vec<PathBuf> = ["dev.cdeck.router", "dev.cdeck.renew"]
                .iter()
                .map(|base| place.agent_path(base))
                .collect();
            for plist in &agents {
                std::fs::create_dir_all(plist.parent().unwrap()).unwrap();
                std::fs::write(plist, "a plist").unwrap();
            }
            std::fs::write(scratch.path("home/.zshrc"), "alias a=b\n").unwrap();
            crate::launch::shims::install_shims(&scratch.home, &vars, Path::new("/z/cdeck"))
                .unwrap();
            let settings = crate::launch::editors::settings_path(&vars, "Code");
            std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
            let _ = crate::launch::editors::point_editors_at(
                Some(&crate::launch::shims::wrapper_path(&scratch.home)),
                &vars,
            );
            std::fs::create_dir_all(layout::bin_dir(&scratch.home)).unwrap();
            std::fs::write(layout::managed_binary(&scratch.home), "binary").unwrap();
            std::fs::create_dir_all(scratch.default_dir()).unwrap();
            std::fs::write(
                PathBuf::from(scratch.default_dir()).join(".credentials.json"),
                "the default login",
            )
            .unwrap();
            Self {
                scratch,
                agents,
                settings,
                seen: Mutex::new(Vec::new()),
                service_runner: Fake::default(),
                editors: FakeEditors::with(
                    &[("VS Code", "installed", "2.0.0")],
                    &[("VS Code", true)],
                ),
            }
        }

        /// Run `cdeck self uninstall <line>` against this machine with its daemon answering
        /// in this process; nothing reaches launchd, an editor or the terminal.
        fn uninstall(&self, line: &str) -> Outcome {
            let parsed = parse(&argv(&format!("self uninstall {line}"))).unwrap();
            let daemon = in_process_daemon(&self.scratch.home, &self.scratch.env, &self.seen);
            let effects = Effects {
                run: &self.service_runner,
                editors: &self.editors,
                interactive: false,
            };
            uninstall(
                &parsed,
                &self.scratch.env,
                &self.scratch.home,
                Found::Running(&daemon),
                &effects,
            )
        }

        fn asked(&self, needle: &str) -> bool {
            self.seen.lock().unwrap().iter().any(|c| c.contains(needle))
        }

        /// What is left on the machine that names the binary or follows `cdeck use`.
        fn left(&self) -> Vec<String> {
            let home = &self.scratch.home;
            let mut left = Vec::new();
            for plist in self.agents.iter().filter(|p| p.exists()) {
                left.push(format!("service file {}", plist.display()));
            }
            for shim in ["claude", "claude-vscode-wrapper"] {
                let at = crate::launch::claude_bin::shim_dir(home).join(shim);
                if at.exists() {
                    left.push(format!("shim {}", at.display()));
                }
            }
            let rc = std::fs::read_to_string(self.scratch.path("home/.zshrc")).unwrap();
            if rc.contains("cdeck: claude follows") {
                left.push("the shims' PATH line".to_owned());
            }
            if std::fs::read_to_string(&self.settings)
                .unwrap()
                .contains("claudeProcessWrapper")
            {
                left.push("the editor wrapper setting".to_owned());
            }
            if layout::managed_binary(home).exists() {
                left.push("the binary".to_owned());
            }
            left
        }
    }

    #[test]
    fn the_default_login_row_is_not_a_profile_to_delete() {
        let s = Scratch::new();
        add(&s, "work", "anthropic", &json!({}));
        let (list, _) = call(&s, "GET", "profiles", json!({}));
        let list = list.unwrap();
        assert_eq!(
            list.as_array().unwrap().first().unwrap().get("builtin"),
            Some(&Value::Bool(true)),
            "the default login is listed first, as a built-in row"
        );
        assert_eq!(profile_names(&list), vec!["work".to_owned()]);
        let (reply, _) = call(&s, "DELETE", "profiles/claude", Value::Null);
        assert_eq!(reply.unwrap_err().kind, ErrorKind::Invalid);
    }

    #[test]
    fn the_daemon_cannot_remove_its_own_service() {
        let s = Scratch::new();
        let events = Mutex::new(Vec::new());
        let emit = |e: Value| events.lock().unwrap().push(e);
        let ctx = crate::model::api::Ctx {
            home: &s.home,
            env: &s.env,
            emit: &emit,
        };
        let call = crate::model::api::Call::new("DELETE", "setup/services", Value::Null);
        let reply = crate::service::api(&ctx, &call).unwrap();
        assert_eq!(reply.unwrap_err().kind, ErrorKind::Conflict);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn uninstall_takes_off_everything_it_put_on_and_asks_the_daemon_only_about_profiles() {
        let m = Machine::installed();
        assert_eq!(m.uninstall("--yes").unwrap(), exit::OK);
        assert!(m.asked("DELETE profiles/work"));
        assert!(
            !m.asked("setup/"),
            "services, shims and the schedule are removed here, not through the daemon: {:?}",
            m.seen.lock().unwrap()
        );
        assert!(m.left().is_empty(), "{:?}", m.left());
        assert!(
            !m.scratch.home.root().exists(),
            "the home goes with the profiles"
        );
        assert!(
            m.service_runner.log().iter().any(|c| c.contains("bootout")),
            "the router's job was unloaded, not only its file deleted: {:?}",
            m.service_runner.log()
        );
        assert!(m.editors.calls().contains(&"uninstall"));
        assert_eq!(
            std::fs::read_to_string(
                PathBuf::from(m.scratch.default_dir()).join(".credentials.json")
            )
            .unwrap(),
            "the default login",
            "the default login is never touched"
        );
        assert_eq!(
            std::fs::read_to_string(m.scratch.path("home/.zshrc")).unwrap(),
            "alias a=b\n",
            "the shell profile is as it was"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keep_config_still_takes_off_the_services_the_shims_and_the_binary() {
        let m = Machine::installed();
        assert_eq!(m.uninstall("--yes --keep-config").unwrap(), exit::OK);
        assert!(!m.asked("DELETE profiles/"), "the profiles stay signed in");
        let registry =
            crate::model::registry::Registry::read(&m.scratch.home.registry(), Path::new("/")).0;
        assert_eq!(registry.profiles.len(), 1);
        assert!(m.left().is_empty(), "{:?}", m.left());
        assert!(m.scratch.home.root().exists(), "the settings stay");
    }

    #[test]
    fn uninstall_without_a_terminal_needs_yes() {
        let m = Machine::installed();
        let error = m.uninstall("").unwrap_err();
        assert!(error.message.contains("terminal"), "{error:?}");
        assert!(error.hint.unwrap().contains("--yes"));
        assert!(m.scratch.home.root().exists());
        assert!(!m.asked("DELETE"), "nothing was asked of the daemon");
        assert_eq!(m.left().len(), 7, "nothing was removed: {:?}", m.left());
    }

    #[test]
    fn uninstall_refuses_a_home_cdeck_did_not_create() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("elsewhere/notes.txt");
        std::fs::create_dir_all(notes.parent().unwrap()).unwrap();
        std::fs::write(&notes, "not cdeck's").unwrap();
        for root in [dir.path().join("elsewhere"), dir.path().to_path_buf()] {
            let env = Env::from_pairs([
                ("HOME", dir.path().to_str().unwrap()),
                ("CDECK_HOME", root.to_str().unwrap()),
            ]);
            let parsed = parse(&argv("self uninstall --yes --force")).unwrap();
            let effects = Effects {
                run: &Fake::default(),
                editors: &FakeEditors::none(),
                interactive: false,
            };
            let outcome = uninstall(&parsed, &env, &Home::at(&root), down(), &effects);
            let error = outcome.unwrap_err();
            assert!(
                error.message.contains("not a folder cdeck made"),
                "{}: {error:?}",
                root.display()
            );
            assert!(notes.exists(), "{}: the folder was removed", root.display());
        }
    }

    #[test]
    fn the_default_folder_is_cdecks_even_before_it_holds_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([("HOME", dir.path().to_str().unwrap())]);
        let root = dir.path().join(".cdeck");
        std::fs::create_dir_all(&root).unwrap();
        assert!(guard_home(&Home::at(&root), &env).is_ok());
        assert!(guard_home(&Home::at("relative/.cdeck"), &env).is_err());
        assert!(guard_home(&Home::at("/"), &env).is_err());
    }

    #[test]
    fn a_session_on_a_profile_stops_the_uninstall_before_anything_goes() {
        let m = Machine::installed();
        let me = std::process::id();
        SessionRecord {
            id: "s1".into(),
            host: "h".into(),
            started_at_ms: 1_000,
            profile: "work".into(),
            account: None,
            account_key: None,
            config_dir: m
                .scratch
                .dir
                .path()
                .join("work-dir")
                .to_string_lossy()
                .into_owned(),
            cwd: "/w".into(),
            routed: false,
            pid: me,
            start_token: sessions::start_token(me),
        }
        .write(&m.scratch.home)
        .unwrap();
        let error = m.uninstall("--yes").unwrap_err();
        assert!(error.message.contains("work"), "{error:?}");
        assert!(!m.asked("DELETE"), "{:?}", m.seen.lock().unwrap());
        assert!(layout::managed_binary(&m.scratch.home).exists());
        assert_eq!(m.uninstall("--yes --force").unwrap(), exit::OK);
    }

    #[test]
    fn a_step_that_fails_keeps_the_binary_so_it_can_be_run_again() {
        use std::os::unix::fs::PermissionsExt;
        let m = Machine::installed();
        let rc = m.scratch.path("home/.zshrc");
        std::fs::set_permissions(&rc, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_to_string(&rc).is_ok() {
            return; // running as root: the file cannot be made unreadable
        }
        let error = m.uninstall("--yes").unwrap_err();
        std::fs::set_permissions(&rc, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(error.message.contains("partly removed"), "{error:?}");
        assert!(
            layout::managed_binary(&m.scratch.home).exists(),
            "the binary is kept"
        );
        assert!(m.scratch.home.root().exists());
    }

    #[test]
    fn one_failed_editor_is_a_failed_command() {
        let report = json!({"editors": [
            {"label": "VS Code", "ok": true},
            {"label": "Cursor", "ok": false, "detail": "no"}
        ]});
        for op in [EditorOp::Install, EditorOp::Remove] {
            assert_eq!(render_editor(&report, op, false), exit::INTERNAL);
            assert_eq!(render_editor(&report, op, true), exit::INTERNAL);
        }
        assert_eq!(render_editor(&report, EditorOp::Status, true), exit::OK);
    }

    #[test]
    fn setup_editor_runs_in_this_process_whatever_a_daemon_says() {
        let s = Scratch::new();
        // A record naming this live process and a port nobody answers on: a daemon that is not there.
        crate::model::router_state::RouterState {
            pid: std::process::id(),
            port: std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port(),
            token: "zcr_x".to_owned(),
            host: crate::model::router_state::hostname(),
            started_at_ms: 0,
        }
        .write(&s.home)
        .unwrap();
        let editors = FakeEditors::with(&[("VS Code", "absent", "")], &[("VS Code", true)]);
        let outcome =
            editor_command_with(&parse(&argv("setup editor")).unwrap(), &s.home, &editors);
        assert_eq!(outcome.unwrap(), exit::OK);
        assert_eq!(editors.calls(), vec!["install"]);
        let outcome = editor_command_with(
            &parse(&argv("setup editor status")).unwrap(),
            &s.home,
            &editors,
        );
        assert_eq!(outcome.unwrap(), exit::OK);
        assert_eq!(editors.calls(), vec!["install", "status"]);
    }

    #[test]
    fn self_services_and_self_renew_are_not_commands_of_this_area() {
        let s = Scratch::new();
        for sub in ["services", "renew"] {
            let error =
                self_group(&parse(&argv(&format!("self {sub}"))).unwrap(), &s.env).unwrap_err();
            assert!(
                error.message.contains("is not a command"),
                "{sub}: {error:?}"
            );
            assert!(!error.hint.unwrap().contains(sub));
        }
    }
}
