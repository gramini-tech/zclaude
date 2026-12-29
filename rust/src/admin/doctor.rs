//! `self doctor`: is this installation sound. Each check is `{name, status, detail, hint?}`
//! with a status of `ok`, `warn` or `fail`; the answer is `{ok, checks}`.
//!
//! It reads what the installer puts on a machine: the binary and PATH, the
//! daemon and its version, the services and the renewal schedule (a unit that names a missing
//! binary makes launchd restart it in a loop), the claude shims and the editors' wrapper
//! setting, the editor extension, and the kill switch (everything else reads green while no
//! claude goes through cdeck).

use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use crate::model::api::{Api, ErrorKind};
use crate::model::env::Env;
use crate::model::keychain::{self, Health};
use crate::model::kill_switch;
use crate::model::paths::Home;
use crate::model::router_state::RouterState;
use serde_json::{Value, json};

use crate::admin::editor::{self, Editors};
use crate::admin::layout::{self, Kind};
use crate::admin::release::{compare_versions, this_asset};
use crate::admin::update;
use crate::launch::envs::vars_of;
use crate::launch::profiles::state_flag;
use crate::service::manager::Run;
use crate::service::setup;
use crate::service::system::Parts;

/// What the checks ask of the machine, so a test never reaches launchd, an editor or a daemon.
pub struct Probe<'a> {
    /// The service manager's commands.
    pub run: &'a dyn Run,
    /// The editors' command-line tools.
    pub editors: &'a dyn Editors,
    /// The daemon as a client sees it; `None` inside the daemon itself, which cannot ask itself.
    pub daemon: Option<&'a dyn Api>,
}

fn check(name: &str, status: &str, detail: impl Into<String>, hint: Option<&str>) -> Value {
    let mut entry = json!({ "name": name, "status": status, "detail": detail.into() });
    if let (Some(hint), Some(map)) = (hint, entry.as_object_mut()) {
        map.insert("hint".into(), json!(hint));
    }
    entry
}

fn binary(exe: &Path, home: &Home) -> Value {
    let kind = layout::kind_of(exe, home);
    let detail = format!("{} ({})", exe.display(), kind.name());
    match kind {
        Kind::Managed => check("binary", "ok", detail, None),
        Kind::Checkout => check(
            "binary",
            "warn",
            detail,
            Some(
                "A source build; `self update` does not replace it. `cdeck self install` puts it in ~/.cdeck/bin.",
            ),
        ),
        Kind::Other => check(
            "binary",
            "warn",
            detail,
            Some("Not in ~/.cdeck/bin; `cdeck self install` moves it there."),
        ),
    }
}

fn platform() -> Value {
    match this_asset() {
        Ok(asset) => check(
            "platform",
            "ok",
            format!("releases carry {asset} for this machine"),
            None,
        ),
        Err(error) => check(
            "platform",
            "warn",
            error.to_string(),
            Some("`self update` cannot work here; update by building from source."),
        ),
    }
}

fn home_dir(home: &Home) -> Value {
    let root = home.root();
    let Ok(meta) = std::fs::metadata(root) else {
        return check(
            "home",
            "fail",
            format!("{} does not exist", root.display()),
            Some("Run any cdeck command, or `cdeck setup services`."),
        );
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return check(
                "home",
                "warn",
                format!("{} is readable by other users", root.display()),
                Some("chmod 700 it: it holds profiles and logins."),
            );
        }
    }
    let _ = meta;
    check("home", "ok", root.display().to_string(), None)
}

fn on_path(exe: &Path, env: &Env) -> Value {
    let found = env.program(layout::binary_name());
    let same = |a: &Path, b: &Path| {
        crate::model::spelling::real(a).ok() == crate::model::spelling::real(b).ok()
    };
    match found {
        Some(first) if same(&first, exe) => check(
            "path",
            "ok",
            format!("`cdeck` resolves to {}", first.display()),
            None,
        ),
        Some(first) => check(
            "path",
            "warn",
            format!("`cdeck` resolves to {}, not this binary", first.display()),
            Some("Another install comes first on PATH; remove it or reorder PATH."),
        ),
        None => check(
            "path",
            "warn",
            "`cdeck` is not on PATH in this shell",
            Some("`cdeck self install` adds it; open a new terminal after."),
        ),
    }
}

fn daemon(home: &Home, probe: &Probe<'_>, version: &str) -> Value {
    let Some(state) = RouterState::read(home) else {
        return check(
            "daemon",
            "warn",
            "not running",
            Some("`cdeck setup services` installs it; `cdeck router serve` runs it in a terminal."),
        );
    };
    let address = SocketAddr::from(([127, 0, 0, 1], state.port));
    if TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err() {
        return check(
            "daemon",
            "fail",
            format!(
                "pid {} is alive but port {} does not answer",
                state.pid, state.port
            ),
            Some("`cdeck router off` then `cdeck router on` restarts it."),
        );
    }
    let at = format!("pid {} on port {}", state.pid, state.port);
    let Some(api) = probe.daemon else {
        return check("daemon", "ok", at, None);
    };
    // A daemon left from another version (one that a failed update left running answers the same
    // port) serves this command line's calls with another set of answers.
    match api.get("self") {
        Ok(reply) => match reply.get("version").and_then(Value::as_str) {
            Some(running) if running == version => {
                check("daemon", "ok", format!("{at}, {running}"), None)
            }
            Some(running) => check(
                "daemon",
                "warn",
                format!("{at} runs {running}; this binary is {version}"),
                Some("`cdeck setup services` restarts it onto this binary."),
            ),
            None => check(
                "daemon",
                "warn",
                format!("{at} does not say which version it is"),
                Some("`cdeck setup services` restarts it onto this binary."),
            ),
        },
        Err(e) if matches!(e.kind, ErrorKind::NotFound | ErrorKind::Invalid) => check(
            "daemon",
            "warn",
            format!("{at} is an older daemon: it does not know `self`"),
            Some("`cdeck setup services` restarts it onto this binary."),
        ),
        Err(e) => check(
            "daemon",
            "fail",
            format!("{at} did not answer `self`: {}", e.message),
            Some("`cdeck router off` then `cdeck router on` restarts it."),
        ),
    }
}

fn claude_code(env: &Env, home: &Home) -> Value {
    match crate::admin::ops::claude_code(env, home) {
        (Some(bin), version) => check(
            "claude",
            "ok",
            format!(
                "{} ({})",
                bin.display(),
                version.unwrap_or_else(|| "version unknown".into())
            ),
            None,
        ),
        (None, _) => check(
            "claude",
            "warn",
            "Claude Code was not found",
            Some(if cfg!(windows) {
                "Install it: irm https://claude.ai/install.ps1 | iex"
            } else {
                "Install it: curl -fsSL https://claude.ai/install.sh | bash"
            }),
        ),
    }
}

fn logs(env: &Env) -> Value {
    match crate::model::logger::logs_dir(env) {
        Some(dir) if dir.is_dir() => check("logs", "ok", dir.display().to_string(), None),
        Some(dir) => check(
            "logs",
            "warn",
            format!("{} does not exist yet", dir.display()),
            None,
        ),
        None => check("logs", "warn", "no home directory to keep logs in", None),
    }
}

/// What the histories of sessions take on the disk.
fn sessions(env: &Env) -> Value {
    const GB: u64 = 1_000_000_000;
    /// Three months of heavy use are under half of this.
    const MANY: u64 = 10 * GB;
    let Ok(home) = Home::from_env(env) else {
        return check(
            "sessions",
            "warn",
            "no home directory to keep them in",
            None,
        );
    };
    let size = crate::session::retain::size(&home);
    let took = if size < GB {
        format!("{} MB", size / 1_000_000)
    } else {
        format!("{}.{} GB", size / GB, size % GB / (GB / 10))
    };
    let text = format!("{took} in {}", home.sessions().display());
    if size > MANY {
        let hint =
            "`cdeck sessions rm <id>` removes one; the rest goes 90 days after its last event";
        check("sessions", "warn", text, Some(hint))
    } else {
        check("sessions", "ok", text, None)
    }
}

fn editors(env: &Env) -> Value {
    let found = crate::model::editors::find_editors(env, std::env::consts::OS);
    if found.is_empty() {
        return check("editors", "ok", "no VS Code-shaped editor found", None);
    }
    let names: Vec<&str> = found.iter().map(|e| e.label).collect();
    check("editors", "ok", names.join(", "), None)
}

/// The status bar item in each editor against the packaged one.
fn extension(probe: &Probe<'_>) -> Value {
    let status = probe.editors.status();
    let packaged = status.get("packaged").and_then(Value::as_str);
    let rows = status
        .get("editors")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    if rows.is_empty() {
        return check("extension", "ok", "no editor to put it in", None);
    }
    let field = |row: &Value, key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let mut problems = Vec::new();
    let mut fine = Vec::new();
    for row in rows {
        let label = field(row, "label");
        match field(row, "state").as_str() {
            "installed" if packaged.is_some_and(|p| editor::is_outdated(p, row)) => {
                problems.push(format!(
                    "{label} has {} (packaged {})",
                    field(row, "version"),
                    packaged.unwrap_or_default()
                ));
            }
            "installed" => fine.push(format!("{label} {}", field(row, "version"))),
            "absent" => problems.push(format!("{label} does not have it")),
            _ => problems.push(format!(
                "{label} could not be asked: {}",
                field(row, "detail")
            )),
        }
    }
    if problems.is_empty() {
        check("extension", "ok", fine.join(", "), None)
    } else {
        check(
            "extension",
            "warn",
            problems.join("; "),
            Some("`cdeck setup editor` installs the packaged one; reload the editor window after."),
        )
    }
}

/// The services and the renewal schedule against what this installation would write. A unit
/// that names a binary which is not there makes launchd or systemd restart it in a loop.
fn services(home: &Home, env: &Env, probe: &Probe<'_>) -> Value {
    let parts = Parts::new(home, env);
    let status = setup::status_value(
        &parts.manager(probe.run),
        home,
        crate::model::time::now_js(),
    );
    let missing = !parts.binary().is_file();
    let mut worst = "ok";
    let mut notes: Vec<String> = Vec::new();
    for service in status
        .get("services")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let flag = |k: &str| service.get(k) == Some(&Value::Bool(true));
        let name = service
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !flag("installed") {
            // The router is what every command talks to; the others are chosen.
            if name == "router" {
                worst = worst_of(worst, "warn");
                notes.push("router is not installed".to_owned());
            }
            continue;
        }
        if missing {
            worst = "fail";
            notes.push(format!(
                "{name} is installed but {} is missing",
                parts.binary().display()
            ));
        } else if !flag("current") {
            worst = worst_of(worst, "warn");
            notes.push(format!("{name} is not what this installation writes"));
        } else if !flag("running") && name == "router" {
            worst = worst_of(worst, "warn");
            notes.push("router is installed but not running".to_owned());
        } else {
            notes.push(format!(
                "{name} {}",
                if flag("running") {
                    "running"
                } else {
                    "installed"
                }
            ));
        }
    }
    let schedule = status.pointer("/renewal/schedule");
    let on = |k: &str| schedule.and_then(|s| s.get(k)) == Some(&Value::Bool(true));
    if on("installed") {
        if missing {
            worst = "fail";
            notes.push(format!(
                "renewal is scheduled but {} is missing",
                parts.binary().display()
            ));
        } else if !on("current") {
            worst = worst_of(worst, "warn");
            notes.push("renewal runs another command than this installation's".to_owned());
        } else {
            notes.push("renewal scheduled".to_owned());
        }
    }
    check(
        "services",
        worst,
        if notes.is_empty() { "none installed".to_owned() } else { notes.join(", ") },
        (worst != "ok").then_some("`cdeck setup services all` and `cdeck setup renewal` rewrite them; `cdeck self install` first if the binary is missing."),
    )
}

/// Where cdeck's own secrets are kept (Z.ai keys, sync's vault and device keys) and whether
/// that store can be used from here (`model::keychain`).
fn secrets(env: &Env, home: &Home) -> Value {
    match keychain::health(env) {
        Health::Ready(store) => check(
            "secrets",
            "ok",
            format!("cdeck's own secrets are in the {}", store.name()),
            None,
        ),
        Health::Locked => check(
            "secrets",
            "warn",
            "the Secret Service is running but its default collection is locked",
            Some(
                "Unlock the keyring in your desktop session; until then no secret can be read or written.",
            ),
        ),
        Health::Files(why) => check(
            "secrets",
            "ok",
            format!(
                "{why}: cdeck's own secrets are 0600 files under {}",
                home.root().display()
            ),
            Some(
                "Fine on a single-user machine. For a keyring, install and unlock GNOME Keyring or KWallet, or clear CDECK_NO_KEYCHAIN.",
            ),
        ),
    }
}

fn worst_of<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a == "fail" || b == "fail" {
        "fail"
    } else if a == "warn" || b == "warn" {
        "warn"
    } else {
        "ok"
    }
}

/// The claude shims, whether this shell finds them first, and each editor's wrapper setting.
fn shims(home: &Home, env: &Env) -> Value {
    let vars = vars_of(env);
    let status = crate::launch::shims::shim_status(home, &vars);
    let settings = crate::launch::editors::wrapper_settings(&vars);
    let mut worst = "ok";
    let mut notes: Vec<String> = Vec::new();
    if status.installed {
        notes.push(format!("installed in {}", status.dir.display()));
        if !status.on_path {
            worst = "warn";
            notes.push("this shell finds another claude first".to_owned());
        }
        if !status.stale.is_empty() {
            worst = "fail";
            notes.push(format!(
                "{} {} not this cdeck's binary (left by an update), so {} start the old one",
                names(&status.stale),
                if status.stale.len() == 1 { "is" } else { "are" },
                if status.stale.len() == 1 {
                    "it starts"
                } else {
                    "they"
                }
            ));
        }
        if !status.copies.is_empty() {
            notes.push(format!(
                "{} {} a cop{}: the shim directory is on another volume than the binary",
                names(&status.copies),
                if status.copies.len() == 1 {
                    "is"
                } else {
                    "are"
                },
                if status.copies.len() == 1 { "y" } else { "ies" }
            ));
        }
    } else if state_flag(home, "shimsDeclined") {
        notes.push("removed by choice (`cdeck setup shims` puts them back)".to_owned());
    } else {
        worst = "warn";
        notes.push("not installed".to_owned());
    }
    for setting in &settings {
        match setting.value.as_deref() {
            Some(value) if setting.ours && !Path::new(value).is_file() => {
                worst = "fail";
                notes.push(format!("{}'s wrapper setting names {value}, which is missing: its Claude Code panel cannot start", setting.label));
            }
            Some(_) if !setting.ours => notes.push(format!(
                "{} uses another wrapper (left alone)",
                setting.label
            )),
            None if status.installed => {
                worst = worst_of(worst, "warn");
                notes.push(format!("{} does not follow cdeck", setting.label));
            }
            // Cdeck's own and present, or unset with no shims to follow: nothing to say.
            Some(_) | None => {}
        }
    }
    check(
        "shims",
        worst,
        notes.join(", "),
        (worst != "ok")
            .then_some("`cdeck setup shims` writes them and points the editors at them."),
    )
}

/// The shims' file names, for a line that names them.
fn names(paths: &[std::path::PathBuf]) -> String {
    paths
        .iter()
        .map(|p| {
            p.file_name().map_or_else(
                || p.to_string_lossy().into_owned(),
                |n| n.to_string_lossy().into_owned(),
            )
        })
        .collect::<Vec<_>>()
        .join(" and ")
}

/// Everything reads green while no claude goes through cdeck, if the kill switch is set.
fn kill_switch_check(home: &Home) -> Value {
    if kill_switch::is_off(home) {
        check(
            "kill-switch",
            "warn",
            "cdeck is off: every claude starts on your default login",
            Some("`cdeck on` puts back what `cdeck off` turned off."),
        )
    } else {
        check("kill-switch", "ok", "on", None)
    }
}

fn newer_release(home: &Home, env: &Env, current: &str) -> Value {
    let latest = update::latest_version(home, env, false);
    match latest {
        Some(l) if compare_versions(&l, current).is_gt() => check(
            "release",
            "warn",
            format!("{l} is available (this is {current})"),
            Some("`cdeck self update`"),
        ),
        Some(l) => check(
            "release",
            "ok",
            format!("{current} is the newest ({l})"),
            None,
        ),
        None => check(
            "release",
            "ok",
            "the latest release is not known (offline, or none published yet)",
            None,
        ),
    }
}

fn old_node_install(home: &Home) -> Option<Value> {
    crate::former::node::program(home).map(|app| {
        check(
            "node-install",
            "warn",
            format!("the old Node version is still at {}", app.display()),
            Some("An open session runs on it. It goes when the daemon next starts without one: `cdeck setup services --restart`."),
        )
    })
}

/// Every check, in the order a person would look, against the real machine.
#[must_use]
pub fn run(home: &Home, env: &Env, exe: &Path, version: &str) -> Value {
    let client = crate::model::api::Client::connect(home).ok();
    run_with(
        home,
        env,
        exe,
        version,
        &Probe {
            run: &crate::service::manager::SystemRun,
            editors: &crate::admin::editor::Installed { env },
            daemon: client.as_ref().map(|c| c as &dyn Api),
        },
    )
}

/// The same, against `probe`.
#[must_use]
pub fn run_with(home: &Home, env: &Env, exe: &Path, version: &str, probe: &Probe<'_>) -> Value {
    let mut checks = vec![
        binary(exe, home),
        platform(),
        home_dir(home),
        on_path(exe, env),
        kill_switch_check(home),
        daemon(home, probe, version),
        services(home, env, probe),
        shims(home, env),
        claude_code(env, home),
        secrets(env, home),
        logs(env),
        sessions(env),
        editors(env),
        extension(probe),
        newer_release(home, env, version),
    ];
    checks.extend(old_node_install(home));
    let ok = checks
        .iter()
        .all(|c| c.get("status").and_then(Value::as_str) != Some("fail"));
    json!({ "ok": ok, "version": version, "checks": checks })
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::admin::editor::fake::FakeEditors;
    use crate::model::api::ApiError;
    use crate::service::ROUTER;
    use crate::service::manager::fake::Fake;

    /// A scratch machine and the probes that keep a check off the real launchd, editors and daemon.
    struct Bed {
        dir: tempfile::TempDir,
        home: Home,
        env: Env,
        exe: PathBuf,
        runner: Fake,
        editors: FakeEditors,
    }

    impl Bed {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = Home::at(dir.path().join("z"));
            std::fs::create_dir_all(layout::bin_dir(&home)).unwrap();
            std::fs::set_permissions(
                home.root(),
                std::os::unix::fs::PermissionsExt::from_mode(0o700),
            )
            .unwrap();
            let exe = layout::managed_binary(&home);
            std::fs::write(&exe, "x").unwrap();
            let env = Env::from_pairs([
                ("HOME", dir.path().to_str().unwrap()),
                ("PATH", layout::bin_dir(&home).to_str().unwrap()),
                ("CDECK_NO_UPDATE_CHECK", "1"),
            ]);
            Self {
                dir,
                home,
                env,
                exe,
                runner: Fake::default(),
                editors: FakeEditors::none(),
            }
        }

        fn run(&self) -> Value {
            self.run_with_daemon(None)
        }

        fn run_with_daemon(&self, daemon: Option<&dyn Api>) -> Value {
            run_with(
                &self.home,
                &self.env,
                &self.exe,
                "2.0.0",
                &Probe {
                    run: &self.runner,
                    editors: &self.editors,
                    daemon,
                },
            )
        }

        fn status(&self, name: &str) -> String {
            status_in(&self.run(), name)
        }

        /// The router's service installed through the fake manager, as `setup services` does it.
        fn install_router(&self) {
            let parts = Parts::new(&self.home, &self.env);
            let installed = parts.manager(&self.runner).install(&ROUTER);
            assert!(installed.installed, "{installed:?}");
            self.runner
                .answer(&["print"], Fake::ok("state = running\n"));
            self.runner.answer(&["is-active"], Fake::ok(""));
        }

        fn router_file(&self) -> PathBuf {
            let place = crate::service::names::Place::from_env(&self.home, &self.env);
            if cfg!(target_os = "macos") {
                place.agent_path(ROUTER.label)
            } else {
                place.unit_path(ROUTER.unit)
            }
        }
    }

    fn status_in(report: &Value, name: &str) -> String {
        let checks = report.get("checks").and_then(Value::as_array).unwrap();
        let check = checks
            .iter()
            .find(|c| c.get("name").and_then(Value::as_str) == Some(name))
            .unwrap_or_else(|| panic!("doctor has no {name} check"));
        check
            .get("status")
            .and_then(Value::as_str)
            .unwrap()
            .to_owned()
    }

    #[test]
    fn a_bare_scratch_home_gets_warnings_and_a_failed_home() {
        let bed = Bed::new();
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("missing"));
        let exe = dir.path().join("cdeck");
        std::fs::write(&exe, "x").unwrap();
        let env = Env::from_pairs([
            ("HOME", dir.path().to_str().unwrap()),
            ("PATH", "/nonexistent"),
            ("CDECK_NO_UPDATE_CHECK", "1"),
        ]);
        let report = run_with(
            &home,
            &env,
            &exe,
            "0.1.0",
            &Probe {
                run: &bed.runner,
                editors: &bed.editors,
                daemon: None,
            },
        );
        assert_eq!(report.get("ok"), Some(&Value::Bool(false)));
        assert_eq!(status_in(&report, "home"), "fail");
        assert_eq!(status_in(&report, "daemon"), "warn");
        assert_eq!(status_in(&report, "path"), "warn");
        assert_eq!(status_in(&report, "binary"), "warn");
        assert_eq!(status_in(&report, "claude"), "warn");
    }

    #[test]
    fn the_managed_binary_on_path_in_a_private_home_is_clean() {
        let bed = Bed::new();
        let report = bed.run();
        assert_eq!(report.get("ok"), Some(&Value::Bool(true)));
        assert_eq!(status_in(&report, "binary"), "ok");
        assert_eq!(status_in(&report, "path"), "ok");
        assert_eq!(status_in(&report, "home"), "ok");
        assert_eq!(status_in(&report, "kill-switch"), "ok");
    }

    #[test]
    fn the_kill_switch_is_a_warning_because_everything_else_reads_green_while_it_is_set() {
        let bed = Bed::new();
        std::fs::write(bed.home.off_marker(), "").unwrap();
        assert_eq!(bed.status("kill-switch"), "warn");
    }

    #[test]
    fn a_service_is_checked_against_what_this_installation_writes_and_the_binary_it_names() {
        let bed = Bed::new();
        assert_eq!(
            bed.status("services"),
            "warn",
            "the router is not installed"
        );
        bed.install_router();
        assert_eq!(bed.status("services"), "ok");
        std::fs::write(bed.router_file(), "an older install's unit").unwrap();
        assert_eq!(
            bed.status("services"),
            "warn",
            "its file is not what this writes"
        );
        std::fs::remove_file(&bed.exe).unwrap();
        let report = bed.run();
        assert_eq!(
            status_in(&report, "services"),
            "fail",
            "it names a binary that is gone"
        );
        assert_eq!(report.get("ok"), Some(&Value::Bool(false)));
    }

    #[test]
    fn the_shims_and_the_editors_wrapper_setting_are_checked() {
        let bed = Bed::new();
        assert_eq!(
            bed.status("shims"),
            "warn",
            "not installed and not declined"
        );
        let vars = vars_of(&bed.env);
        crate::launch::shims::install_shims(&bed.home, &vars, Path::new("/z/cdeck")).unwrap();
        assert_eq!(bed.status("shims"), "ok");
        let code = bed.dir.path().join(if cfg!(target_os = "macos") {
            "Library/Application Support/Code/User"
        } else {
            ".config/Code/User"
        });
        std::fs::create_dir_all(&code).unwrap();
        let _ = crate::launch::editors::point_editors_at(
            Some(&crate::launch::shims::wrapper_path(&bed.home)),
            &vars,
        );
        assert_eq!(bed.status("shims"), "ok");
        std::fs::remove_file(crate::launch::shims::wrapper_path(&bed.home)).unwrap();
        assert_eq!(
            bed.status("shims"),
            "fail",
            "the editor's panel cannot start"
        );
    }

    #[test]
    fn shims_removed_by_choice_are_not_a_warning() {
        let bed = Bed::new();
        crate::launch::profiles::write_state(&bed.home, "shimsDeclined", Value::Bool(true))
            .unwrap();
        assert_eq!(bed.status("shims"), "ok");
    }

    #[test]
    fn the_extension_is_checked_against_the_packaged_one() {
        let mut bed = Bed::new();
        assert_eq!(bed.status("extension"), "ok", "no editor to put it in");
        bed.editors = FakeEditors::with(&[("VS Code", "installed", "2.0.0")], &[]);
        assert_eq!(bed.status("extension"), "ok");
        bed.editors = FakeEditors::with(&[("VS Code", "installed", "1.9.0")], &[]);
        assert_eq!(
            bed.status("extension"),
            "warn",
            "older than the packaged one"
        );
        bed.editors = FakeEditors::with(
            &[("VS Code", "absent", ""), ("Cursor", "installed", "2.0.0")],
            &[],
        );
        assert_eq!(bed.status("extension"), "warn", "an editor without it");
    }

    #[test]
    fn a_daemon_of_another_version_or_an_older_one_is_warned_about() {
        let bed = Bed::new();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        crate::model::router_state::RouterState {
            pid: std::process::id(),
            port: listener.local_addr().unwrap().port(),
            token: "zcr_x".to_owned(),
            host: crate::model::router_state::hostname(),
            started_at_ms: 0,
        }
        .write(&bed.home)
        .unwrap();
        let same = |_: &str, _: &str, _: Option<&Value>| Ok(json!({"version": "2.0.0"}));
        assert_eq!(status_in(&bed.run_with_daemon(Some(&same)), "daemon"), "ok");
        let other = |_: &str, _: &str, _: Option<&Value>| Ok(json!({"version": "0.6.0"}));
        assert_eq!(
            status_in(&bed.run_with_daemon(Some(&other)), "daemon"),
            "warn"
        );
        let node =
            |_: &str, _: &str, _: Option<&Value>| Err(ApiError::not_found("no such endpoint"));
        assert_eq!(
            status_in(&bed.run_with_daemon(Some(&node)), "daemon"),
            "warn"
        );
        assert_eq!(
            status_in(&bed.run_with_daemon(None), "daemon"),
            "ok",
            "inside the daemon itself"
        );
    }
}
