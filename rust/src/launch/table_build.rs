//! Gathering the launch table's answers and writing it (launch-build.js).
//!
//! Runs after claude has started (`zclaude exec`), so it never delays the
//! launch that took the slow path. It reads what a launch would: the active
//! account and the pins, the profiles with the `--settings` file each is
//! started with (`prepare_launch`, which also brings its shared settings up to
//! date), the router when routing is on, and the passthrough lines of the
//! user's own settings file.

use std::path::Path;
use std::time::SystemTime;

use crate::model::active::{AUTO_ACCOUNT, Accounts};
use crate::model::launch::invalidate_launch_table;
use crate::model::paths::Home;
use crate::model::registry::{Kind, Provider, Registry};
use crate::model::router_state::{RouterState, router_token};

use crate::launch::auto;
use crate::launch::claude_bin::find_claude;
use crate::launch::envs::Vars;
use crate::launch::layered;
use crate::launch::prepare::{self, LoginRecord, prepare_launch};
use crate::launch::route::{own_custom_headers, router_url, routing_inject, routing_on};
use crate::launch::share::Share;
use crate::launch::table::{NO_ROUTER, RouterFacts, Table, TableProfile, table_stale, write_table};

/// The router's answers for the table, or `None` with routing off.
fn router_facts(home: &Home) -> Option<RouterFacts> {
    if !routing_on(home) {
        return None;
    }
    let none = RouterFacts {
        url: String::new(),
        port: String::new(),
        token: String::new(),
        pid: NO_ROUTER,
    };
    let Some(state) = RouterState::read(home) else {
        return Some(none);
    };
    Some(RouterFacts {
        url: router_url(&state),
        port: state.port.to_string(),
        token: router_token(home).unwrap_or(state.token),
        pid: state.pid,
    })
}

/// The files the table is built from, by when each last changed.
fn input_stamps(home: &Home) -> Vec<Option<SystemTime>> {
    [
        home.root().join("accounts.json"),
        home.registry(),
        home.route_table(),
        home.router_dir().join("router.json"),
    ]
    .iter()
    .map(|path| std::fs::metadata(path).and_then(|m| m.modified()).ok())
    .collect()
}

fn anthropic_logins(home: &Home, cwd: &Path) -> Vec<LoginRecord> {
    let (registry, _) = Registry::read(&home.registry(), cwd);
    registry
        .profiles
        .iter()
        .filter_map(|profile| match &profile.kind {
            Kind::Login {
                provider: Provider::Anthropic,
                dir,
                share_config,
                share_history,
                ..
            } => Some(LoginRecord {
                name: profile.name.clone(),
                provider: prepare::Provider::Anthropic,
                dir: dir.clone(),
                share: Share {
                    config: *share_config,
                    history: *share_history,
                },
                bound: None,
            }),
            _ => None,
        })
        .collect()
}

/// Write the table again when it needs it, and only then: `exec` calls this
/// after every start that took the slow path, and most of those find the table current.
pub fn refresh_launch_table(
    home: &Home,
    vars: &Vars,
    cwd: &Path,
    now_ms: u64,
) -> std::io::Result<bool> {
    if !table_stale(home, now_ms) {
        return Ok(false);
    }
    rebuild(home, vars, cwd, now_ms)
}

/// Build the table from this machine's state and write it. A state change that
/// lands while this runs would make the table stale the moment it is written,
/// so the inputs are compared before and after and the table is dropped when one moved.
fn rebuild(home: &Home, vars: &Vars, cwd: &Path, now_ms: u64) -> std::io::Result<bool> {
    let Some(claude) = find_claude(vars, home) else {
        return Ok(false);
    };
    let before = input_stamps(home);
    let accounts = Accounts::read(home, cwd);
    let router = router_facts(home);
    let user = layered::load(cwd, home).user;
    let own = router
        .as_ref()
        .filter(|r| !r.url.is_empty())
        .map_or_else(Vec::new, |_| own_custom_headers(vars, cwd));
    let mut profiles = Vec::new();
    for record in anthropic_logins(home, cwd) {
        let inject = router
            .as_ref()
            .filter(|r| !r.url.is_empty())
            .map(|r| routing_inject(&r.url, &r.token, &record.name, &own));
        let prepared = prepare_launch(&record, vars, home, inject.as_ref())?;
        let settings = prepared
            .claude_args
            .iter()
            .position(|a| a == "--settings")
            .and_then(|at| prepared.claude_args.get(at + 1))
            .cloned();
        profiles.push(TableProfile {
            name: record.name,
            dir: prepared.config_dir,
            settings,
        });
    }
    let wants_auto = accounts.active == AUTO_ACCOUNT
        || accounts
            .pins
            .iter()
            .any(|(_, account)| account == AUTO_ACCOUNT);
    let auto_pick = wants_auto
        .then(|| auto::pick(home).ok())
        .flatten()
        .map(|(name, _)| (name, now_ms));
    let table = Table {
        claude: claude.to_string_lossy().into_owned(),
        active: accounts.active,
        auto_pick,
        pins: accounts.pins,
        profiles,
        router,
        extra: layered::extra_env(&layered::Layered {
            user,
            ..layered::Layered::default()
        }),
    };
    write_table(home, &table)?;
    if input_stamps(home) != before {
        invalidate_launch_table(home)?;
        tracing::info!("launch table dropped: its inputs changed while it was built");
        return Ok(false);
    }
    tracing::info!(
        profiles = table.profiles.len(),
        pins = table.pins.len(),
        routed = table.router.is_some(),
        "launch table written"
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn world() -> (tempfile::TempDir, Home, Vars) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".zclaude"));
        std::fs::create_dir_all(home.root()).unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let claude = bin.join("claude");
        std::fs::write(&claude, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        let vars: Vars = [
            ("PATH".to_owned(), bin.to_string_lossy().into_owned()),
            ("HOME".to_owned(), dir.path().to_string_lossy().into_owned()),
        ]
        .into_iter()
        .collect();
        (dir, home, vars)
    }

    #[test]
    fn builds_the_table_from_the_registry_and_accounts_then_leaves_a_current_one_alone() {
        let (dir, home, vars) = world();
        let profile_dir = home.root().join("profiles/work/home");
        std::fs::write(home.registry(), format!("{{\"version\":1,\"profiles\":{{\"work\":{{\"name\":\"work\",\"provider\":\"anthropic\",\"dir\":\"{}\",\"share\":{{\"config\":false,\"history\":false}},\"account\":null}},\"glm\":{{\"name\":\"glm\",\"provider\":\"zai\",\"dir\":\"{}\",\"share\":{{\"config\":false,\"history\":false}},\"account\":null}}}}}}", profile_dir.display(), home.root().join("profiles/glm/home").display())).unwrap();
        std::fs::write(
            home.root().join("accounts.json"),
            r#"{"active":"work","pins":{}}"#,
        )
        .unwrap();
        std::fs::write(
            home.root().join("settings"),
            "ZCLAUDE_NO_BANNER=1\nZCLAUDE_MODEL=m\n",
        )
        .unwrap();
        assert!(refresh_launch_table(&home, &vars, dir.path(), 1_000).unwrap());
        let text = std::fs::read_to_string(home.root().join("launch.env")).unwrap();
        assert!(text.contains("ZC_ACTIVE='work'") && text.contains("ZC_ROUTED=0"));
        assert!(text.contains(&format!(
            "'work') dir='{}'; settings='' ;;",
            profile_dir.display()
        )));
        assert!(
            !text.contains("'glm')"),
            "a Z.ai profile's key is not the table's to hold"
        );
        assert!(text.contains("export ZCLAUDE_NO_BANNER='1'") && !text.contains("ZCLAUDE_MODEL"));
        assert!(
            !refresh_launch_table(&home, &vars, dir.path(), 2_000).unwrap(),
            "current"
        );
    }

    #[test]
    fn no_claude_means_no_table() {
        let (dir, home, mut vars) = world();
        vars.insert("PATH".into(), "/nonexistent".into());
        vars.insert("HOME".into(), "/nonexistent".into());
        if find_claude(&vars, &home).is_none() {
            assert!(!refresh_launch_table(&home, &vars, dir.path(), 1).unwrap());
            assert!(!home.root().join("launch.env").exists());
        }
    }
}
