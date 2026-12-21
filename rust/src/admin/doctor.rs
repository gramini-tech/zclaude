//! `self doctor`: is this installation sound. Each check is `{name, status, detail, hint?}`
//! with a status of `ok`, `warn` or `fail`; the answer is `{ok, checks}`.

use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use crate::model::env::Env;
use crate::model::keychain::{self, Health};
use crate::model::paths::Home;
use crate::model::router_state::{RouterState, pid_alive};
use serde_json::{Value, json};

use crate::admin::layout::{self, Kind};
use crate::admin::release::{compare_versions, find_on_path, this_asset};
use crate::admin::{editor, update};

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
                "A source build; `self update` does not replace it. `zclaude self install` puts it in ~/.zclaude/bin.",
            ),
        ),
        Kind::Other => check(
            "binary",
            "warn",
            detail,
            Some("Not in ~/.zclaude/bin; `zclaude self install` moves it there."),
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
            Some("Run any zclaude command, or `zclaude setup services`."),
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
    let found = find_on_path(layout::binary_name(), env.get("PATH").unwrap_or_default());
    let same = |a: &Path, b: &Path| std::fs::canonicalize(a).ok() == std::fs::canonicalize(b).ok();
    match found {
        Some(first) if same(&first, exe) => check(
            "path",
            "ok",
            format!("`zclaude` resolves to {}", first.display()),
            None,
        ),
        Some(first) => check(
            "path",
            "warn",
            format!("`zclaude` resolves to {}, not this binary", first.display()),
            Some("Another install comes first on PATH; remove it or reorder PATH."),
        ),
        None => check(
            "path",
            "warn",
            "`zclaude` is not on PATH in this shell",
            Some("`zclaude self install` adds it; open a new terminal after."),
        ),
    }
}

fn daemon(home: &Home) -> Value {
    let Some(state) = RouterState::read(home).filter(|s| pid_alive(s.pid)) else {
        return check(
            "daemon",
            "warn",
            "not running",
            Some(
                "`zclaude setup services` installs it; `zclaude router serve` runs it in a terminal.",
            ),
        );
    };
    let address = SocketAddr::from(([127, 0, 0, 1], state.port));
    if TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_ok() {
        check(
            "daemon",
            "ok",
            format!("pid {} on port {}", state.pid, state.port),
            None,
        )
    } else {
        check(
            "daemon",
            "fail",
            format!(
                "pid {} is alive but port {} does not answer",
                state.pid, state.port
            ),
            Some("`zclaude router off` then `zclaude router on` restarts it."),
        )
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
            Some("Install it: curl -fsSL https://claude.ai/install.sh | bash"),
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

fn editors(env: &Env) -> Value {
    let found = editor::find_editors(env, std::env::consts::OS);
    if found.is_empty() {
        return check("editors", "ok", "no VS Code-shaped editor found", None);
    }
    let names: Vec<&str> = found.iter().map(|e| e.label).collect();
    check(
        "editors",
        "ok",
        format!(
            "{} (`zclaude setup editor` for the status bar item)",
            names.join(", ")
        ),
        None,
    )
}

/// Where zclaude's own secrets are kept (Z.ai keys, sync's vault and device keys) and whether
/// that store can be used from here (`model::keychain`).
fn secrets(env: &Env, home: &Home) -> Value {
    match keychain::health(env) {
        Health::Ready(store) => check(
            "secrets",
            "ok",
            format!("zclaude's own secrets are in the {}", store.name()),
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
                "{why}: zclaude's own secrets are 0600 files under {}",
                home.root().display()
            ),
            Some(
                "Fine on a single-user machine. For a keyring, install and unlock GNOME Keyring or KWallet, or clear ZCLAUDE_NO_KEYCHAIN.",
            ),
        ),
    }
}

fn newer_release(home: &Home, env: &Env, current: &str) -> Value {
    let latest = update::latest_version(home, env, false);
    match latest {
        Some(l) if compare_versions(&l, current).is_gt() => check(
            "release",
            "warn",
            format!("{l} is available (this is {current})"),
            Some("`zclaude self update`"),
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
    let app = home.root().join("app");
    app.is_dir().then(|| {
        check(
            "node-install",
            "warn",
            format!("the old Node install is still at {}", app.display()),
            Some("Remove it once this install is verified."),
        )
    })
}

/// Every check, in the order a person would look.
#[must_use]
pub fn run(home: &Home, env: &Env, exe: &Path, version: &str) -> Value {
    let mut checks = vec![
        binary(exe, home),
        platform(),
        home_dir(home),
        on_path(exe, env),
        daemon(home),
        claude_code(env, home),
        secrets(env, home),
        logs(env),
        editors(env),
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
    use super::*;

    #[test]
    fn a_bare_scratch_home_gets_warnings_and_a_failed_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("missing"));
        let exe = dir.path().join("zclaude");
        std::fs::write(&exe, "x").unwrap();
        let env = Env::from_pairs([
            ("HOME", dir.path().to_str().unwrap()),
            ("PATH", "/nonexistent"),
            ("ZCLAUDE_NO_UPDATE_CHECK", "1"),
        ]);
        let report = run(&home, &env, &exe, "0.1.0");
        assert_eq!(report.get("ok"), Some(&Value::Bool(false)));
        let status = |name: &str| {
            report
                .get("checks")
                .and_then(Value::as_array)
                .unwrap()
                .iter()
                .find(|c| c.get("name").and_then(Value::as_str) == Some(name))
                .and_then(|c| c.get("status").and_then(Value::as_str))
                .map(str::to_owned)
        };
        assert_eq!(status("home").as_deref(), Some("fail"));
        assert_eq!(status("daemon").as_deref(), Some("warn"));
        assert_eq!(status("path").as_deref(), Some("warn"));
        assert_eq!(status("binary").as_deref(), Some("warn"));
        assert_eq!(status("claude").as_deref(), Some("warn"));
    }

    #[test]
    fn the_managed_binary_on_path_in_a_private_home_is_clean() {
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
        let path = layout::bin_dir(&home);
        let env = Env::from_pairs([
            ("HOME", dir.path().to_str().unwrap()),
            ("PATH", path.to_str().unwrap()),
            ("ZCLAUDE_NO_UPDATE_CHECK", "1"),
        ]);
        let report = run(&home, &env, &exe, "0.1.0");
        assert_eq!(report.get("ok"), Some(&Value::Bool(true)));
        let checks = report.get("checks").and_then(Value::as_array).unwrap();
        let by = |n: &str| {
            checks
                .iter()
                .find(|c| c.get("name").and_then(Value::as_str) == Some(n))
                .unwrap()
        };
        assert_eq!(by("binary").get("status").unwrap(), "ok");
        assert_eq!(by("path").get("status").unwrap(), "ok");
        assert_eq!(by("home").get("status").unwrap(), "ok");
    }
}
