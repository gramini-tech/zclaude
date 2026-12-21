//! The service manager against a scripted launchd, systemd and crontab: what
//! each install, refresh, restart and removal runs and writes. A fake stands in
//! for every command, so nothing is ever loaded; the file texts are Node's.

use std::path::PathBuf;
use std::time::Duration;

use crate::service::defs::{self, KEYS, ROUTER};
use crate::service::manager::fake::Fake;
use crate::service::manager::{Manager, Platform, Refresh};
use crate::service::names::Place;

const GOLDEN_SCOPE: &str = "9da23ec5";

struct Bed {
    dir: tempfile::TempDir,
    fake: Fake,
    place: Place,
}

impl Bed {
    /// A scratch zclaude home (so scoped names), whose HOME is a temp directory.
    fn scratch() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::new(
            "/tmp/zc-golden/home",
            "/Users/node-account",
            dir.path(),
            Some(dir.path().join("xdg")),
        );
        Self {
            dir,
            fake: Fake::default(),
            place,
        }
    }

    /// The account's own home: bare names, as the live services have.
    fn own() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::new(
            dir.path().join(".zclaude"),
            dir.path(),
            dir.path(),
            Some(dir.path().join("xdg")),
        );
        Self {
            dir,
            fake: Fake::default(),
            place,
        }
    }

    fn manager(&self, platform: Platform) -> Manager<'_> {
        Manager {
            place: &self.place,
            run: &self.fake,
            platform,
            uid: 501,
            log_dir: self.logs(),
            binary: PathBuf::from("/Users/u/.zclaude/bin/zclaude"),
            retry: Duration::ZERO,
        }
    }

    /// A real directory, so an install can make it; plists are compared with it said as Node's goldens say it.
    fn logs(&self) -> PathBuf {
        self.dir.path().join(".zclaude/logs")
    }

    fn as_node(&self, text: &str) -> String {
        text.replace(
            self.logs().to_string_lossy().as_ref(),
            "/Users/u/.zclaude/logs",
        )
    }

    fn agent(&self, base: &str) -> PathBuf {
        self.place.agent_path(base)
    }
}

#[test]
fn a_launchd_install_writes_nodes_plist_then_reloads_under_the_scoped_label() {
    let bed = Bed::scratch();
    let result = bed.manager(Platform::Darwin).install(&ROUTER);
    assert!(result.installed && !result.unchanged);
    let path = bed.agent("com.zclaude.router");
    assert_eq!(
        bed.as_node(&std::fs::read_to_string(&path).unwrap()),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/router.scratch.plist"
        ))
    );
    assert!(path.to_string_lossy().ends_with(&format!(
        "Library/LaunchAgents/com.zclaude.router.{GOLDEN_SCOPE}.plist"
    )));
    let label = format!("com.zclaude.router.{GOLDEN_SCOPE}");
    assert_eq!(
        bed.fake.log(),
        [
            format!("launchctl print gui/501/{label}"),
            format!("launchctl bootout gui/501/{label}"),
            format!("launchctl bootstrap gui/501 {}", path.display()),
        ]
    );
}

#[test]
fn a_scratch_home_can_never_name_the_live_services() {
    // 19 Dec 2026: a scratch-home test booted out the live router through the bare label.
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    for def in defs::SERVICES {
        manager.install(def);
        manager.restart(def);
        manager.start(def);
        manager.uninstall(def);
    }
    manager.install_renewal();
    manager.remove_renewal();
    for call in bed.fake.log() {
        for bare in [
            "com.zclaude.router",
            "com.zclaude.sync",
            "com.zclaude.keys",
            "com.zclaude.renew",
        ] {
            for at in call.match_indices(bare).map(|(i, _)| i) {
                let rest = &call[at + bare.len()..];
                assert!(rest.starts_with(&format!(".{GOLDEN_SCOPE}")), "{call}");
            }
        }
    }
    let own = Bed::own();
    own.manager(Platform::Darwin).install(&ROUTER);
    assert!(
        own.fake
            .log()
            .iter()
            .any(|c| c.ends_with("gui/501/com.zclaude.router")),
        "the account's own home keeps the bare label"
    );
}

#[test]
fn a_loaded_service_with_this_very_file_is_left_running_and_a_clean_exit_is_started_again() {
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    manager.install(&ROUTER);
    bed.fake.answer(&["print"], Fake::ok("state = running\n"));
    let log_before = bed.fake.log().len();
    let again = manager.install(&ROUTER);
    assert!(again.unchanged && again.installed);
    assert!(
        bed.fake.log()[log_before..]
            .iter()
            .all(|c| c.contains(" print ")),
        "no reload: a reload would cut every streamed reply"
    );
    let exited = Bed::scratch();
    exited.manager(Platform::Darwin).install(&ROUTER);
    exited
        .fake
        .answer(&["print"], Fake::ok("state = not running\n"));
    exited.manager(Platform::Darwin).install(&ROUTER);
    assert!(
        exited
            .fake
            .log()
            .last()
            .unwrap()
            .contains("kickstart gui/501/com.zclaude.router"),
        "{:?}",
        exited.fake.log()
    );
}

#[test]
fn a_bootstrap_refused_while_the_old_job_is_going_is_retried_and_any_other_refusal_is_final() {
    let bed = Bed::scratch();
    bed.fake.script(
        &["bootstrap"],
        vec![
            Fake::failed(5, "Bootstrap failed: 5: Input/output error"),
            Fake::failed(5, ""),
            Fake::ok(""),
        ],
    );
    let result = bed.manager(Platform::Darwin).install(&ROUTER);
    assert!(result.installed);
    assert_eq!(
        bed.fake
            .log()
            .iter()
            .filter(|c| c.contains("bootstrap"))
            .count(),
        3
    );
    let refused = Bed::scratch();
    refused.fake.answer(
        &["bootstrap"],
        Fake::failed(113, "Could not find specified service"),
    );
    let result = refused.manager(Platform::Darwin).install(&ROUTER);
    assert!(!result.installed);
    assert_eq!(
        result.detail.as_deref(),
        Some("Could not find specified service")
    );
    assert_eq!(
        refused
            .fake
            .log()
            .iter()
            .filter(|c| c.contains("bootstrap"))
            .count(),
        1
    );
    let stuck = Bed::scratch();
    stuck
        .fake
        .answer(&["bootstrap"], Fake::failed(5, "5: Input/output error"));
    assert!(!stuck.manager(Platform::Darwin).install(&ROUTER).installed);
    assert_eq!(
        stuck
            .fake
            .log()
            .iter()
            .filter(|c| c.contains("bootstrap"))
            .count(),
        20,
        "a bounded wait"
    );
}

#[test]
fn a_systemd_install_writes_the_unit_reloads_enables_and_restarts() {
    let bed = Bed::own();
    bed.fake.answer(&["is-active"], Fake::failed(3, ""));
    let result = bed.manager(Platform::Linux).install(&ROUTER);
    assert!(result.installed);
    assert_eq!(
        std::fs::read_to_string(result.path.unwrap()).unwrap(),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/router.own.service"
        ))
    );
    assert_eq!(
        bed.fake.log(),
        [
            "systemctl --user --version",
            "systemctl --user is-active zclaude-router.service",
            "systemctl --user daemon-reload",
            "systemctl --user enable --now zclaude-router.service",
            "systemctl --user restart zclaude-router.service",
        ]
    );
    let held = Bed::own();
    let manager = held.manager(Platform::Linux);
    held.fake.answer(&["is-active"], Fake::failed(3, ""));
    manager.install(&ROUTER);
    held.fake.answer(&["is-active"], Fake::ok("active"));
    let before = held.fake.log().len();
    let again = manager.install(&ROUTER);
    assert!(again.unchanged);
    assert!(
        held.fake.log()[before..]
            .iter()
            .all(|c| !c.contains("restart") && !c.contains("enable"))
    );
}

#[test]
fn without_a_service_manager_nothing_is_written_and_the_way_by_hand_is_said() {
    let bed = Bed::own();
    bed.fake
        .answer(&["--version"], Fake::failed(127, "not found"));
    let result = bed.manager(Platform::Linux).install(&ROUTER);
    assert!(!result.installed);
    assert_eq!(result.mechanism, "none");
    assert!(
        result
            .detail
            .unwrap()
            .contains("run `zclaude router serve` yourself")
    );
    assert!(!bed.place.unit_path("zclaude-router.service").exists());
    let windows = Bed::own();
    assert!(!windows.manager(Platform::Other).install(&ROUTER).installed);
    assert!(
        windows.fake.log().is_empty(),
        "nothing is run where there is no manager"
    );
}

#[test]
fn removal_unloads_before_deleting_and_says_whether_there_was_one() {
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    assert!(!manager.uninstall(&KEYS), "nothing installed");
    manager.install(&KEYS);
    assert!(manager.uninstall(&KEYS));
    assert!(!bed.agent("com.zclaude.keys").exists());
    let calls = bed.fake.log();
    let bootout = calls.iter().rposition(|c| c.contains("bootout")).unwrap();
    assert!(bootout + 1 == calls.len(), "{calls:?}");
    let linux = Bed::own();
    let manager = linux.manager(Platform::Linux);
    manager.install(&KEYS);
    assert!(manager.uninstall(&KEYS));
    assert!(
        linux
            .fake
            .log()
            .iter()
            .any(|c| c.ends_with("disable --now zclaude-keys.service"))
    );
    assert!(linux.fake.log().last().unwrap().ends_with("daemon-reload"));
}

#[test]
fn a_refresh_rewrites_a_stale_file_leaves_a_current_one_and_never_installs() {
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    assert_eq!(manager.refresh(&ROUTER), (Refresh::Absent, None));
    assert!(
        bed.fake.log().is_empty(),
        "an absent service costs no command"
    );
    manager.install(&ROUTER);
    assert_eq!(manager.refresh(&ROUTER).0, Refresh::Current);
    std::fs::write(bed.agent("com.zclaude.router"), "an older node's plist").unwrap();
    assert_eq!(manager.refresh(&ROUTER).0, Refresh::Rewritten);
    assert_eq!(
        bed.as_node(&std::fs::read_to_string(bed.agent("com.zclaude.router")).unwrap()),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/router.scratch.plist"
        ))
    );
    manager.install(&KEYS);
    bed.fake.answer(&["print"], Fake::ok("state = running\n"));
    assert_eq!(
        manager.refresh(&KEYS).0,
        Refresh::Restarted,
        "keys restarts onto the new binary"
    );
    assert!(bed.fake.log().iter().any(|c| c.contains("kickstart -k")));
    std::fs::write(bed.agent("com.zclaude.sync"), "old").unwrap();
    bed.fake.answer(&["bootstrap"], Fake::failed(1, "denied"));
    assert_eq!(
        manager.refresh(&defs::SYNC),
        (Refresh::Failed, Some("denied".into()))
    );
}

#[test]
fn status_reports_loaded_running_and_whether_the_file_is_current() {
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    bed.fake.answer(&["print"], Fake::failed(113, ""));
    let absent = manager.status(&ROUTER);
    assert!(!absent.installed && !absent.loaded && !absent.running && absent.path.is_none());
    manager.install(&ROUTER);
    bed.fake.answer(&["print"], Fake::ok("state = running\n"));
    let live = manager.status(&ROUTER);
    assert!(live.installed && live.loaded && live.running && live.current);
    assert_eq!(live.label, format!("com.zclaude.router.{GOLDEN_SCOPE}"));
    std::fs::write(bed.agent("com.zclaude.router"), "x").unwrap();
    assert!(!manager.status(&ROUTER).current);
}

#[test]
fn the_renewal_schedule_is_nodes_plist_units_or_crontab_line() {
    let bed = Bed::scratch();
    let scheduled = bed.manager(Platform::Darwin).install_renewal();
    assert!(scheduled.installed);
    assert_eq!(
        bed.as_node(&std::fs::read_to_string(scheduled.path.unwrap()).unwrap()),
        crate::service::text::from_node_renewal(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/renew.scratch.plist"
        )))
    );
    let status = bed.manager(Platform::Darwin).renewal_status();
    assert!(status.installed && status.current && status.since.is_some());

    let linux = Bed::own();
    let scheduled = linux.manager(Platform::Linux).install_renewal();
    assert!(scheduled.installed);
    assert_eq!(
        std::fs::read_to_string(linux.place.unit_path("zclaude-renew.service")).unwrap(),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/renew.own.service"
        ))
    );
    assert_eq!(
        std::fs::read_to_string(scheduled.path.unwrap()).unwrap(),
        crate::service::text::from_node_renewal(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/renew.own.timer"
        )))
    );
    assert!(
        linux
            .fake
            .log()
            .last()
            .unwrap()
            .ends_with("enable --now zclaude-renew.timer")
    );
    assert!(linux.manager(Platform::Linux).renewal_status().current);

    let cron = Bed::own();
    cron.fake
        .answer(&["--version"], Fake::failed(1, "no systemd"));
    cron.fake.answer(
        &["crontab -l"],
        Fake::ok("MAILTO=me\n0 */1 * * * old >/dev/null 2>&1 # zclaude renew\n"),
    );
    let scheduled = cron.manager(Platform::Linux).install_renewal();
    assert_eq!((scheduled.installed, scheduled.mechanism), (true, "cron"));
    let written = cron
        .fake
        .log()
        .into_iter()
        .find(|c| c.starts_with("crontab - "))
        .unwrap();
    let body = written.strip_prefix("crontab - <<").unwrap();
    assert_eq!(
        body,
        format!(
            "MAILTO=me\n{}",
            crate::service::text::from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.own.cron"
            )))
        ),
        "ours replaced, the user's kept"
    );
}

#[test]
fn removing_the_schedule_takes_only_our_crontab_line_and_files() {
    let cron = Bed::scratch();
    cron.fake.answer(
        &["crontab -l"],
        Fake::ok(&format!(
            "MAILTO=me\n{}{}",
            crate::service::text::from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.scratch.cron"
            ))),
            "0 1 * * * other # zclaude renew ffffffff\n"
        )),
    );
    let removed = cron.manager(Platform::Linux).remove_renewal();
    assert_eq!(removed, ["crontab line"]);
    let body = cron
        .fake
        .log()
        .into_iter()
        .find(|c| c.starts_with("crontab - "))
        .unwrap();
    assert_eq!(
        body, "crontab - <<MAILTO=me\n0 1 * * * other # zclaude renew ffffffff\n",
        "another scope's line is not ours"
    );
    let nothing = Bed::own();
    assert_eq!(nothing.manager(Platform::Darwin).remove_renewal().len(), 0);
    assert_eq!(nothing.manager(Platform::Other).remove_renewal().len(), 0);
    let windows = Bed::own().manager(Platform::Other).install_renewal();
    assert!(!windows.installed);
    assert!(
        windows
            .manual
            .unwrap()
            .starts_with("schtasks /create /tn \"zclaude renew\" /tr \"")
    );
}

#[test]
fn a_stale_schedule_is_rewritten_by_a_refresh() {
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    assert_eq!(manager.refresh_renewal().0, Refresh::Absent);
    manager.install_renewal();
    assert_eq!(manager.refresh_renewal().0, Refresh::Current);
    std::fs::write(bed.agent("com.zclaude.renew"), "node's").unwrap();
    assert!(!manager.renewal_status().current);
    assert_eq!(manager.refresh_renewal().0, Refresh::Rewritten);
    assert!(manager.renewal_status().current);
    let _ = &bed.dir;
}

#[test]
fn a_launchd_install_makes_the_log_directory_its_plist_names() {
    let bed = Bed::scratch();
    assert!(!bed.logs().exists());
    assert!(bed.manager(Platform::Darwin).install(&ROUTER).installed);
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(bed.logs()).unwrap().permissions(),
    );
    assert_eq!(
        mode & 0o777,
        0o700,
        "launchd opens the log before the job runs; owner only"
    );
    std::fs::remove_dir(bed.logs()).unwrap();
    assert!(bed.manager(Platform::Darwin).install_renewal().installed);
    assert!(bed.logs().is_dir(), "the renewal schedule's log too");
}
